//! One open document: undo history, cached page content and page textures.

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use folio::content::{self, PageContent};
use folio::document::Document;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

const HISTORY_STEPS: usize = 40;
const HISTORY_BYTES: usize = 600 * 1024 * 1024;
/// Time per frame that may be spent drawing pages before the UI gets a turn.
const RENDER_BUDGET: Duration = Duration::from_millis(24);

struct Cached {
    handle: TextureHandle,
    scale: f32,
    revision: u64,
}

pub struct Session {
    pub doc: Document,
    pub path: Option<PathBuf>,
    pub name: String,
    pub dirty: bool,
    pub revision: u64,
    undo: Vec<Vec<u8>>,
    redo: Vec<Vec<u8>>,
    sizes: Vec<(f32, f32)>,
    content: HashMap<usize, Rc<PageContent>>,
    pages: HashMap<usize, Cached>,
    thumbs: HashMap<usize, Cached>,
    frame_started: Instant,
    rendered_this_frame: bool,
}

impl Session {
    pub fn new(doc: Document, path: Option<PathBuf>, name: String) -> Self {
        let mut s = Session {
            doc,
            path,
            name,
            dirty: false,
            revision: 0,
            undo: Vec::new(),
            redo: Vec::new(),
            sizes: Vec::new(),
            content: HashMap::new(),
            pages: HashMap::new(),
            thumbs: HashMap::new(),
            frame_started: Instant::now(),
            rendered_this_frame: false,
        };
        s.refresh();
        s
    }

    fn refresh(&mut self) {
        self.revision += 1;
        self.content.clear();
        let n = self.doc.page_count();
        self.sizes = (0..n).map(|i| self.doc.page_size(i)).collect();
        self.pages.retain(|&i, _| i < n);
        self.thumbs.retain(|&i, _| i < n);
    }

    pub fn page_count(&self) -> usize {
        self.sizes.len()
    }

    pub fn page_size(&self, i: usize) -> (f32, f32) {
        self.sizes.get(i).copied().unwrap_or((612.0, 792.0))
    }

    pub fn max_page_width(&self) -> f32 {
        self.sizes.iter().map(|s| s.0).fold(1.0, f32::max)
    }

    pub fn content(&mut self, page: usize) -> Rc<PageContent> {
        if let Some(c) = self.content.get(&page) {
            return c.clone();
        }
        let c = Rc::new(content::page_content(&self.doc, page).unwrap_or_default());
        self.content.insert(page, c.clone());
        c
    }

    fn restore(&mut self, bytes: Vec<u8>) -> anyhow::Result<()> {
        let password = self.doc.password().map(str::to_owned);
        self.doc = Document::open(bytes, password.as_deref())?;
        Ok(())
    }

    /// Runs a change as one undoable step. A failed change leaves no trace.
    pub fn change<R>(&mut self, f: impl FnOnce(&mut Document) -> anyhow::Result<R>) -> anyhow::Result<R> {
        let before = self.doc.to_bytes()?;
        match f(&mut self.doc) {
            Ok(value) => {
                self.undo.push(before);
                let mut total: usize = self.undo.iter().map(Vec::len).sum();
                while self.undo.len() > 1 && (self.undo.len() > HISTORY_STEPS || total > HISTORY_BYTES) {
                    total -= self.undo.remove(0).len();
                }
                self.redo.clear();
                self.dirty = true;
                self.refresh();
                Ok(value)
            }
            Err(e) => {
                self.restore(before)?;
                self.refresh();
                Err(e)
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> anyhow::Result<()> {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(self.doc.to_bytes()?);
            self.restore(prev)?;
            self.dirty = true;
            self.refresh();
        }
        Ok(())
    }

    pub fn redo(&mut self) -> anyhow::Result<()> {
        if let Some(next) = self.redo.pop() {
            self.undo.push(self.doc.to_bytes()?);
            self.restore(next)?;
            self.dirty = true;
            self.refresh();
        }
        Ok(())
    }

    pub fn begin_frame(&mut self) {
        self.frame_started = Instant::now();
        self.rendered_this_frame = false;
    }

    /// The page drawn at `scale` pixels per point. While a sharper version is
    /// still pending, the previous one is returned so nothing flickers.
    pub fn texture(&mut self, ctx: &egui::Context, page: usize, scale: f32, thumb: bool) -> Option<egui::TextureId> {
        let max_side = ctx.input(|i| i.max_texture_side) as f32;
        let (w, h) = self.page_size(page);
        // At most ~16 megapixels per page.
        let scale = scale.min(max_side / w.max(h)).min((16.0e6 / (w * h)).sqrt());
        let cache = if thumb { &mut self.thumbs } else { &mut self.pages };
        let fresh = cache
            .get(&page)
            .is_some_and(|c| c.revision == self.revision && (c.scale / scale - 1.0).abs() < 0.02);
        if !fresh {
            if !self.rendered_this_frame || self.frame_started.elapsed() < RENDER_BUDGET {
                self.rendered_this_frame = true;
                if let Ok(img) = self.doc.render(page, scale) {
                    let color = ColorImage::from_rgba_unmultiplied([img.width, img.height], &img.rgba);
                    let name = format!("{}-{page}", if thumb { "thumb" } else { "page" });
                    let handle = ctx.load_texture(name, color, TextureOptions::LINEAR);
                    cache.insert(page, Cached { handle, scale, revision: self.revision });
                }
            } else {
                ctx.request_repaint();
            }
        }
        cache.get(&page).map(|c| c.handle.id())
    }

    /// Frees full size pages that are far from the visible range.
    pub fn trim_cache(&mut self, visible: std::ops::Range<usize>) {
        let keep = visible.start.saturating_sub(3)..visible.end + 3;
        self.pages.retain(|i, _| keep.contains(i));
    }
}
