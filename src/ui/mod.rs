//! The application window.

mod canvas;
mod dialogs;
mod panels;
mod session;
mod store;
pub mod theme;

use canvas::{Canvas, CanvasContext, CanvasEvent, Tool, ToolSettings, Zoom};
use dialogs::{Answer, Dialog, Next, SplitMode};
use eframe::egui::{self, Align, Color32, CornerRadius, FontId, Key, KeyboardShortcut, Layout, Margin, Modifiers, Rect,
    RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, UiBuilder, vec2};
use egui_phosphor::regular as icon;
use folio::compress::{self, Level};
use folio::document::{Document, OpenError, parse_ranges, write_atomic};
use folio::images::{self, PaperSize, Picture};
use folio::{content, convert, share};
use panels::{Organizer, PageAction};
use session::Session;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    View,
    Edit,
    Pages,
    Sign,
    Convert,
}

/// The outcome of work done on a background thread.
enum Done {
    Message(String),
    Open { bytes: Vec<u8>, name: String, message: String },
    Failed(String),
}

struct Job {
    label: String,
    receiver: Receiver<Done>,
}

struct Toast {
    text: String,
    error: bool,
    born: Instant,
}

#[derive(Default)]
struct FindBar {
    query: String,
    searched: String,
    focus: bool,
}

struct Signature {
    path: PathBuf,
    image: image::RgbaImage,
    texture: Option<TextureHandle>,
}

#[derive(Clone, Copy)]
enum FileCommand {
    Open,
    Save,
    SaveAs,
    Close,
    Undo,
    Redo,
    Find,
}

#[derive(Clone, Copy)]
enum ShareTo {
    WindowsShare,
    WhatsApp,
    Email,
    Gmail,
    CopyFile,
    Folder,
}

#[derive(Clone, Copy)]
enum Feature {
    Merge,
    ImagesToPdf,
    WordToPdf,
    PdfToWord,
    Compress,
    Split,
}

pub struct App {
    session: Option<Session>,
    canvas: Canvas,
    mode: Mode,
    tool: Tool,
    settings: ToolSettings,
    organizer: Organizer,
    dialog: Option<Dialog>,
    job: Option<Job>,
    toasts: Vec<Toast>,
    find: Option<FindBar>,
    signatures: Vec<Signature>,
    signature: usize,
    recent: Vec<PathBuf>,
    show_sidebar: bool,
    dark: bool,
    allow_close: bool,
    title: String,
    hwnd: isize,
    followed_page: usize,
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn extension(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

fn with_suffix(name: &str, suffix: &str, ext: &str) -> String {
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "document".into());
    format!("{stem}{suffix}.{ext}")
}

fn human_size(bytes: usize) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

fn save_dialog(title: &str, name: &str, kind: &str, ext: &str, near: Option<&Path>) -> Option<PathBuf> {
    let mut d = rfd::FileDialog::new().set_title(title).set_file_name(name).add_filter(kind, &[ext]);
    if let Some(dir) = near.and_then(Path::parent) {
        d = d.set_directory(dir);
    }
    d.save_file().map(|mut p| {
        if extension(&p) != ext {
            let mut s = p.into_os_string();
            s.push(format!(".{ext}"));
            p = s.into();
        }
        p
    })
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, open: Option<PathBuf>) -> Self {
        let dark = store::dark_mode();
        theme::install_fonts(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx, dark);
        let signatures = store::load_signatures()
            .into_iter()
            .map(|(path, image)| Signature { path, image, texture: None })
            .collect();
        let mut hwnd = 0;
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = cc.window_handle()
                && let RawWindowHandle::Win32(w) = h.as_raw()
            {
                hwnd = w.hwnd.get();
            }
        }
        let mut app = App {
            session: None,
            canvas: Canvas::default(),
            mode: Mode::View,
            tool: Tool::Read,
            settings: ToolSettings::default(),
            organizer: Organizer::default(),
            dialog: None,
            job: None,
            toasts: Vec::new(),
            find: None,
            signatures,
            signature: 0,
            recent: store::recent_files(),
            show_sidebar: true,
            dark,
            allow_close: false,
            title: String::new(),
            hwnd,
            followed_page: usize::MAX,
        };
        if let Some(path) = open {
            app.open_path(&cc.egui_ctx, path, None);
        }
        app
    }

    // ----- Messages --------------------------------------------------------

    fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast { text: text.into(), error: false, born: Instant::now() });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.toasts.push(Toast { text: text.into(), error: true, born: Instant::now() });
    }

    fn report<T>(&mut self, result: anyhow::Result<T>) -> Option<T> {
        match result {
            Ok(v) => Some(v),
            Err(e) => {
                self.error(format!("{e:#}"));
                None
            }
        }
    }

    // ----- Background work -------------------------------------------------

    /// Runs `work` off the UI thread. The window shows a progress card and does
    /// not touch PDFium until it finishes (PDFium is single threaded).
    fn start_job(&mut self, ctx: &egui::Context, label: &str, work: impl FnOnce() -> anyhow::Result<Done> + Send + 'static) {
        let (sender, receiver) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let done = work().unwrap_or_else(|e| Done::Failed(format!("{e:#}")));
            let _ = sender.send(done);
            ctx.request_repaint();
        });
        self.job = Some(Job { label: label.to_string(), receiver });
    }

    fn poll_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else { return };
        let done = match job.receiver.try_recv() {
            Ok(done) => done,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Done::Failed("Something went wrong while doing that.".into()),
        };
        self.job = None;
        match done {
            Done::Message(m) => self.toast(m),
            Done::Failed(m) => self.dialog = Some(Dialog::Message { title: "That didn't work".into(), text: m }),
            Done::Open { bytes, name, message } => {
                self.toast(message);
                self.request(ctx, Next::Adopt(bytes, name));
            }
        }
    }

    // ----- Documents -------------------------------------------------------

    fn set_session(&mut self, doc: Document, path: Option<PathBuf>, name: String) {
        self.session = Some(Session::new(doc, path, name));
        self.canvas.reset();
        self.organizer = Organizer::default();
        self.find = None;
        self.followed_page = usize::MAX;
        if self.mode == Mode::Convert {
            self.set_mode(Mode::View);
        }
    }

    /// Does `next` now, or after asking about unsaved changes.
    fn request(&mut self, ctx: &egui::Context, next: Next) {
        self.commit_editing();
        if self.session.as_ref().is_some_and(|s| s.dirty) {
            self.dialog = Some(Dialog::Unsaved(next));
        } else {
            self.proceed(ctx, next);
        }
    }

    fn proceed(&mut self, ctx: &egui::Context, next: Next) {
        match next {
            Next::Open(path) => self.load_pdf(path, None),
            Next::Adopt(bytes, name) => match Document::open(bytes, None) {
                Ok(doc) => {
                    self.set_session(doc, None, name);
                    if let Some(s) = &mut self.session {
                        s.dirty = true;
                    }
                }
                Err(e) => self.error(e.to_string()),
            },
            Next::Home => {
                self.session = None;
                self.canvas.reset();
                self.mode = Mode::View;
            }
            Next::Quit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn load_pdf(&mut self, path: PathBuf, password: Option<String>) {
        let data = match std::fs::read(&path) {
            Ok(d) => d,
            Err(e) => return self.error(format!("Could not open {}: {e}", file_name(&path))),
        };
        match Document::open(data, password.as_deref()) {
            Ok(doc) => {
                let name = file_name(&path);
                self.recent = store::remember_file(&path);
                self.set_session(doc, Some(path), name);
            }
            Err(OpenError::Password) => {
                self.dialog = Some(Dialog::Password { path, input: String::new(), wrong: password.is_some() });
            }
            Err(e) => self.error(format!("{}: {e}", file_name(&path))),
        }
    }

    /// Opens whatever kind of file was given.
    fn open_path(&mut self, ctx: &egui::Context, path: PathBuf, extra: Option<Vec<PathBuf>>) {
        match extension(&path).as_str() {
            "docx" | "doc" | "rtf" | "odt" => self.word_to_pdf(ctx, path),
            "png" | "jpg" | "jpeg" | "bmp" => {
                let mut files = vec![path];
                files.extend(extra.into_iter().flatten());
                self.dialog = Some(Dialog::Combine { files, paper: PaperSize::A4, margin: true, images_only: true });
            }
            _ => self.request(ctx, Next::Open(path)),
        }
    }

    fn pick_and_open(&mut self, ctx: &egui::Context) {
        let picked = rfd::FileDialog::new()
            .set_title("Open")
            .add_filter("Documents and pictures", &["pdf", "docx", "doc", "png", "jpg", "jpeg", "bmp"])
            .add_filter("PDF", &["pdf"])
            .pick_file();
        if let Some(path) = picked {
            self.open_path(ctx, path, None);
        }
    }

    fn commit_editing(&mut self) {
        let mut events = Vec::new();
        if let Some(s) = &mut self.session {
            self.canvas.commit_editing(s, &mut events);
        }
        self.handle_events(events);
    }

    /// Returns true when the document is safely on disk.
    fn save(&mut self, choose_name: bool) -> bool {
        self.commit_editing();
        let Some(s) = &mut self.session else { return false };
        let path = match (&s.path, choose_name) {
            (Some(p), false) => p.clone(),
            _ => match save_dialog("Save PDF", &with_suffix(&s.name, "", "pdf"), "PDF", "pdf", s.path.as_deref()) {
                Some(p) => p,
                None => return false,
            },
        };
        let result = s.doc.to_bytes().and_then(|b| write_atomic(&path, &b));
        match result {
            Ok(()) => {
                s.name = file_name(&path);
                s.path = Some(path.clone());
                s.dirty = false;
                self.recent = store::remember_file(&path);
                self.toast("Saved");
                true
            }
            Err(e) => {
                self.error(format!("Could not save: {e:#}"));
                false
            }
        }
    }

    fn undo_redo(&mut self, redo: bool) {
        self.commit_editing();
        if let Some(s) = &mut self.session {
            self.canvas.clear_transient();
            let r = if redo { s.redo() } else { s.undo() };
            self.report(r);
        }
    }

    fn command(&mut self, ctx: &egui::Context, command: FileCommand) {
        match command {
            FileCommand::Open => self.pick_and_open(ctx),
            FileCommand::Save => {
                self.save(false);
            }
            FileCommand::SaveAs => {
                self.save(true);
            }
            FileCommand::Close => self.request(ctx, Next::Home),
            FileCommand::Undo => self.undo_redo(false),
            FileCommand::Redo => self.undo_redo(true),
            FileCommand::Find => {
                if self.session.is_some() {
                    if matches!(self.mode, Mode::Pages | Mode::Convert) {
                        self.set_mode(Mode::View);
                    }
                    self.find.get_or_insert_default().focus = true;
                }
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let ctrl = Modifiers::COMMAND;
        let shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let table = [
            (KeyboardShortcut::new(shift, Key::S), FileCommand::SaveAs),
            (KeyboardShortcut::new(ctrl, Key::S), FileCommand::Save),
            (KeyboardShortcut::new(ctrl, Key::O), FileCommand::Open),
            (KeyboardShortcut::new(ctrl, Key::W), FileCommand::Close),
            (KeyboardShortcut::new(ctrl, Key::F), FileCommand::Find),
        ];
        for (keys, command) in table {
            if ctx.input_mut(|i| i.consume_shortcut(&keys)) {
                self.command(ctx, command);
            }
        }
        // While typing, Ctrl+Z belongs to the text box.
        if !ctx.egui_wants_keyboard_input() {
            if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(shift, Key::Z)))
                || ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(ctrl, Key::Y)))
            {
                self.command(ctx, FileCommand::Redo);
            } else if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(ctrl, Key::Z))) {
                self.command(ctx, FileCommand::Undo);
            }
        }
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(ctrl, Key::Num0))) {
            self.canvas.zoom = Some(Zoom::FitWidth);
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        self.commit_editing();
        self.canvas.selection = None;
        self.canvas.text_selection = None;
        self.canvas.pending_picture = None;
        self.canvas.crop = None;
        if self.mode == Mode::Pages {
            self.canvas.scroll_to = Some(self.canvas.current_page);
        }
        if mode == Mode::Pages {
            self.organizer.selected = [self.canvas.current_page].into();
        }
        self.mode = mode;
        self.tool = match mode {
            Mode::Edit => Tool::EditText,
            Mode::Sign => {
                if self.signatures.is_empty() {
                    self.dialog = Some(Dialog::Signature(Box::default()));
                }
                Tool::Sign
            }
            _ => Tool::Read,
        };
    }

    fn set_tool(&mut self, tool: Tool) {
        self.commit_editing();
        self.canvas.selection = None;
        self.canvas.text_selection = None;
        self.canvas.pending_picture = None;
        self.canvas.crop = None;
        self.tool = tool;
        if tool == Tool::Image {
            let picked = rfd::FileDialog::new().set_title("Insert picture").add_filter("Pictures", &["png", "jpg", "jpeg", "bmp"]).pick_file();
            match picked.map(|p| Picture::from_path(&p)) {
                Some(Ok(p)) => {
                    self.canvas.pending_picture = Some(p);
                    self.toast("Click on the page to place the picture");
                }
                Some(Err(e)) => {
                    self.error(e.to_string());
                    self.tool = Tool::Select;
                }
                None => self.tool = Tool::Select,
            }
        }
    }

    fn handle_events(&mut self, events: Vec<CanvasEvent>) {
        for e in events {
            match e {
                CanvasEvent::Error(m) => self.error(m),
                CanvasEvent::Info(m) => self.toast(m),
                CanvasEvent::ToolChanged(t) => self.tool = t,
            }
        }
    }

    // ----- Pages -----------------------------------------------------------

    fn page_action(&mut self, action: PageAction, pages: Vec<usize>) {
        let Some(s) = &mut self.session else { return };
        if pages.is_empty() {
            return self.toast("Select one or more pages first");
        }
        self.canvas.clear_transient();
        let result = match action {
            PageAction::RotateLeft => s.change(|d| d.rotate_pages(&pages, -1)),
            PageAction::RotateRight => s.change(|d| d.rotate_pages(&pages, 1)),
            PageAction::Delete => {
                let r = s.change(|d| d.delete_pages(&pages));
                if r.is_ok() {
                    self.organizer.selected.clear();
                }
                r
            }
            PageAction::Duplicate => s.change(|d| d.duplicate_pages(&pages)),
            PageAction::BlankAfter => {
                let at = pages.iter().max().map_or(0, |p| p + 1);
                let (w, h) = s.page_size(at.saturating_sub(1));
                s.change(|d| d.insert_blank_page(at, w, h))
            }
            PageAction::Extract => {
                let name = with_suffix(&s.name, " (pages)", "pdf");
                let Some(path) = save_dialog("Save selected pages", &name, "PDF", "pdf", s.path.as_deref()) else { return };
                let r = s.doc.extract_pages(&pages).and_then(|d| d.to_bytes()).and_then(|b| write_atomic(&path, &b));
                if r.is_ok() {
                    self.toast(format!("Saved {} page(s) to {}", pages.len(), file_name(&path)));
                }
                r
            }
        };
        self.report(result);
    }

    fn insert_files(&mut self) {
        let files = dialogs::pick_combine_files(false);
        let Some(s) = &mut self.session else { return };
        if files.is_empty() {
            return;
        }
        let at = self.organizer.selected.iter().next_back().map_or(s.page_count(), |p| p + 1);
        let result = s.change(|d| {
            let source = images::merge_files(&files, PaperSize::A4, 36.0)?;
            d.insert_document(&source, at)
        });
        if let Some(n) = self.report(result) {
            self.organizer.selected = (at..at + n).collect();
            self.toast(format!("Inserted {n} page(s)"));
        }
    }

    fn crop(&mut self, pages: Vec<usize>) {
        let Some((page, area)) = self.canvas.crop else {
            return self.toast("Drag on a page first to choose the area to keep");
        };
        if area.width() < 10.0 || area.height() < 10.0 {
            return self.toast("The crop area is too small");
        }
        let Some(s) = &mut self.session else { return };
        let (w, h) = s.page_size(page);
        let pages = if pages.is_empty() { vec![page] } else { pages };
        let result = s.change(|d| d.crop_pages(&pages, area.x0, area.y0, w - area.x1, h - area.y1));
        self.canvas.crop = None;
        if self.report(result).is_some() {
            self.toast("Cropped. Ctrl+Z undoes it.");
        }
    }

    // ----- Convert, merge, compress ----------------------------------------

    fn word_to_pdf(&mut self, ctx: &egui::Context, input: PathBuf) {
        let name = with_suffix(&file_name(&input), "", "pdf");
        self.start_job(ctx, "Converting to PDF…", move || {
            let dir = convert::temp_dir("open")?;
            let out = dir.join(&name);
            let used = convert::word_to_pdf(&input, &out)?;
            let bytes = std::fs::read(&out)?;
            let _ = std::fs::remove_dir_all(&dir);
            Ok(Done::Open { bytes, name, message: format!("Converted with {used}. Press Ctrl+S to keep it.") })
        });
    }

    fn pdf_to_word(&mut self, ctx: &egui::Context) {
        self.commit_editing();
        let Some(s) = &self.session else { return };
        let name = with_suffix(&s.name, "", "docx");
        let Some(out) = save_dialog("Save as Word document", &name, "Word document", "docx", s.path.as_deref()) else {
            return;
        };
        let bytes = s.doc.to_bytes_unprotected();
        let Some(bytes) = self.report(bytes) else { return };
        self.start_job(ctx, "Converting to Word…", move || {
            let dir = convert::temp_dir("p2w")?;
            let input = dir.join("input.pdf");
            std::fs::write(&input, &bytes)?;
            let with_word = convert::pdf_to_word_with_word(&input, &out);
            let _ = std::fs::remove_dir_all(&dir);
            let used = if with_word.is_ok() {
                "Microsoft Word"
            } else {
                let doc = Document::open(bytes, None)?;
                convert::pdf_to_word_builtin(&doc, &out)?;
                "Folio's converter"
            };
            share::show_in_folder(&out).ok();
            Ok(Done::Message(format!("Saved {} using {used}", file_name(&out))))
        });
    }

    fn compress(&mut self, ctx: &egui::Context, level: Level) {
        let Some(s) = &self.session else { return };
        let name = with_suffix(&s.name, " (compressed)", "pdf");
        let original = s.path.as_ref().filter(|_| !s.dirty).and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len() as usize);
        let Some(out) = save_dialog("Save compressed PDF", &name, "PDF", "pdf", s.path.as_deref()) else { return };
        let bytes = s.doc.to_bytes_unprotected();
        let Some(bytes) = self.report(bytes) else { return };
        self.start_job(ctx, "Compressing…", move || {
            let before = original.unwrap_or(bytes.len());
            let small = compress::compress(&bytes, level)?;
            if small.len() >= before {
                return Ok(Done::Message("This PDF is already compact, so nothing was saved.".into()));
            }
            write_atomic(&out, &small)?;
            let saved = 100 - small.len() * 100 / before.max(1);
            Ok(Done::Message(format!(
                "Reduced from {} to {} ({saved}% smaller). Saved as {}",
                human_size(before),
                human_size(small.len()),
                file_name(&out)
            )))
        });
    }

    fn split(&mut self, ctx: &egui::Context, mode: SplitMode, every: usize, ranges: String) {
        self.commit_editing();
        let Some(s) = &self.session else { return };
        let count = s.page_count();
        let groups = match mode {
            SplitMode::EveryPage => Ok((0..count).map(|i| vec![i]).collect()),
            SplitMode::EveryN => Ok((0..count).collect::<Vec<_>>().chunks(every.max(1)).map(<[usize]>::to_vec).collect()),
            SplitMode::Ranges => parse_ranges(&ranges, count),
        };
        let groups: Vec<Vec<usize>> = match groups {
            Ok(g) => g,
            Err(e) => {
                self.error(e.to_string());
                self.dialog = Some(Dialog::Split { mode, every, ranges });
                return;
            }
        };
        let Some(folder) = rfd::FileDialog::new().set_title("Choose where to save the parts").pick_folder() else { return };
        let base = with_suffix(&s.name, "", "pdf");
        let bytes = s.doc.to_bytes();
        let password = s.doc.password().map(str::to_owned);
        let Some(bytes) = self.report(bytes) else { return };
        self.start_job(ctx, "Splitting…", move || {
            let doc = Document::open(bytes, password.as_deref())?;
            let mut n = 0;
            for group in &groups {
                // Never overwrite a file that is already there.
                let path = loop {
                    n += 1;
                    let p = folder.join(with_suffix(&base, &format!(" - part {n}"), "pdf"));
                    if !p.exists() {
                        break p;
                    }
                };
                write_atomic(&path, &doc.extract_pages(group)?.to_bytes()?)?;
            }
            share::open_url(&folder.to_string_lossy()).ok();
            Ok(Done::Message(format!("Created {} files", groups.len())))
        });
    }

    fn feature(&mut self, ctx: &egui::Context, feature: Feature) {
        match feature {
            Feature::Merge => {
                let mut files = Vec::new();
                if let Some(p) = self.session.as_ref().and_then(|s| s.path.clone()) {
                    files.push(p);
                }
                self.dialog = Some(Dialog::Combine { files, paper: PaperSize::A4, margin: true, images_only: false });
            }
            Feature::ImagesToPdf => {
                let files = dialogs::pick_combine_files(true);
                if !files.is_empty() {
                    self.dialog = Some(Dialog::Combine { files, paper: PaperSize::A4, margin: true, images_only: true });
                }
            }
            Feature::WordToPdf => {
                if let Some(p) = rfd::FileDialog::new()
                    .set_title("Choose a Word document")
                    .add_filter("Word documents", &["docx", "doc", "rtf", "odt"])
                    .pick_file()
                {
                    self.word_to_pdf(ctx, p);
                }
            }
            Feature::PdfToWord | Feature::Compress | Feature::Split => {
                if self.session.is_none() {
                    let picked = rfd::FileDialog::new().set_title("Choose a PDF").add_filter("PDF", &["pdf"]).pick_file();
                    if let Some(p) = picked {
                        self.load_pdf(p, None);
                    }
                }
                if self.session.is_none() {
                    return;
                }
                match feature {
                    Feature::PdfToWord => self.pdf_to_word(ctx),
                    Feature::Compress => self.dialog = Some(Dialog::Compress { level: Level::Balanced }),
                    _ => {
                        self.dialog = Some(Dialog::Split { mode: SplitMode::EveryPage, every: 2, ranges: String::new() })
                    }
                }
            }
        }
    }

    // ----- Sharing ---------------------------------------------------------

    /// A file on disk with the current content, for handing to other apps.
    fn file_to_share(&mut self) -> anyhow::Result<PathBuf> {
        self.commit_editing();
        let s = self.session.as_ref().ok_or_else(|| anyhow::anyhow!("open a document first"))?;
        if let Some(p) = &s.path
            && !s.dirty
        {
            return Ok(p.clone());
        }
        let path = convert::temp_dir("share")?.join(with_suffix(&s.name, "", "pdf"));
        write_atomic(&path, &s.doc.to_bytes()?)?;
        Ok(path)
    }

    fn share(&mut self, ctx: &egui::Context, to: ShareTo) {
        let path = self.file_to_share();
        let Some(path) = self.report(path) else { return };
        let result: anyhow::Result<Option<String>> = match to {
            ShareTo::WindowsShare => share::share_sheet(self.hwnd, &path).map(|()| None),
            ShareTo::WhatsApp => share::whatsapp(&path).map(Some),
            ShareTo::Gmail => share::gmail(&path).map(Some),
            ShareTo::CopyFile => share::copy_file(&path).map(|()| Some("File copied. Paste it anywhere with Ctrl+V.".into())),
            ShareTo::Folder => share::show_in_folder(&path).map(|()| None),
            ShareTo::Email => {
                self.start_job(ctx, "Waiting for your email window…", move || share::email(&path).map(Done::Message));
                Ok(None)
            }
        };
        if let Some(Some(message)) = self.report(result) {
            self.toast(message);
        }
    }

    // ----- Dialog results --------------------------------------------------

    fn answer(&mut self, ctx: &egui::Context, answer: Answer) {
        match answer {
            Answer::Unlock(path, password) => self.load_pdf(path, Some(password)),
            Answer::SaveThen(next) => {
                if self.save(false) {
                    self.proceed(ctx, next);
                }
            }
            Answer::DiscardThen(next) => {
                if let Some(s) = &mut self.session {
                    s.dirty = false;
                }
                self.proceed(ctx, next);
            }
            Answer::Combine { files, paper, margin } => {
                let name = files.first().map_or_else(|| "merged.pdf".into(), |f| with_suffix(&file_name(f), " (merged)", "pdf"));
                self.start_job(ctx, "Building your PDF…", move || {
                    let doc = images::merge_files(&files, paper, margin)?;
                    let pages = doc.page_count();
                    Ok(Done::Open {
                        bytes: doc.to_bytes()?,
                        name,
                        message: format!("Created a {pages} page PDF. Press Ctrl+S to keep it."),
                    })
                });
            }
            Answer::Split { mode, every, ranges } => self.split(ctx, mode, every, ranges),
            Answer::Compress(level) => self.compress(ctx, level),
            Answer::Signature(image) => {
                let saved = store::save_signature(&image);
                let path = self.report(saved).unwrap_or_default();
                self.signatures.push(Signature { path, image, texture: None });
                self.signature = self.signatures.len() - 1;
                if self.session.is_some() {
                    self.tool = Tool::Sign;
                    self.toast("Click on the page to place your signature");
                }
            }
        }
    }

    // ----- Layout ----------------------------------------------------------

    fn top_bar(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui);
        let ctx = ui.ctx().clone();
        let full = ui.available_rect_before_wrap();
        let has_doc = self.session.is_some();
        let (can_undo, can_redo) = self.session.as_ref().map_or((false, false), |s| (s.can_undo(), s.can_redo()));
        let mut command = None;
        let mut share_to = None;

        // Left: logo and file commands.
        let left = UiBuilder::new().max_rect(full).layout(Layout::left_to_right(Align::Center));
        ui.scope_builder(left, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let (logo, response) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
            ui.painter().rect_filled(logo, 8.0, theme::ACCENT);
            ui.painter().text(logo.center(), egui::Align2::CENTER_CENTER, "F", theme::bold(17.0), Color32::WHITE);
            if response.on_hover_text("Start screen (Ctrl+W)").clicked() {
                command = Some(FileCommand::Close);
            }
            ui.add_space(8.0);
            if theme::icon_button(ui, icon::FOLDER_OPEN, "Open (Ctrl+O)", true).clicked() {
                command = Some(FileCommand::Open);
            }
            let save = theme::icon_button(ui, icon::FLOPPY_DISK, "Save (Ctrl+S). Right click for Save as", has_doc);
            if save.clicked() {
                command = Some(FileCommand::Save);
            }
            save.context_menu(|ui| {
                if ui.button("Save as…   Ctrl+Shift+S").clicked() {
                    command = Some(FileCommand::SaveAs);
                    ui.close();
                }
            });
            ui.add_space(6.0);
            if theme::icon_button(ui, icon::ARROW_COUNTER_CLOCKWISE, "Undo (Ctrl+Z)", can_undo).clicked() {
                command = Some(FileCommand::Undo);
            }
            if theme::icon_button(ui, icon::ARROW_CLOCKWISE, "Redo (Ctrl+Y)", can_redo).clicked() {
                command = Some(FileCommand::Redo);
            }
        });

        // Centre: modes.
        if has_doc {
            let modes = [
                (Mode::View, icon::EYE, "View"),
                (Mode::Edit, icon::PENCIL_SIMPLE, "Edit"),
                (Mode::Pages, icon::SQUARES_FOUR, "Pages"),
                (Mode::Sign, icon::SIGNATURE, "Sign"),
                (Mode::Convert, icon::ARROWS_CLOCKWISE, "Convert"),
            ];
            let item = 92.0;
            let width = item * modes.len() as f32 + 8.0;
            let track = Rect::from_center_size(full.center(), vec2(width, 36.0));
            ui.painter().rect_filled(track, 11.0, p.subtle);
            let mut chosen = None;
            for (i, (mode, glyph, label)) in modes.into_iter().enumerate() {
                let r = Rect::from_min_size(track.min + vec2(4.0 + i as f32 * item, 4.0), vec2(item, 28.0));
                let response = ui.interact(r, ui.scope_id().with(("mode", i)), Sense::click());
                let selected = self.mode == mode;
                if selected {
                    ui.painter().add(egui::epaint::Shadow { offset: [0, 1], blur: 5, spread: 0, color: Color32::from_black_alpha(30) }.as_shape(r, CornerRadius::same(8)));
                    ui.painter().rect_filled(r, 8.0, p.panel);
                } else if response.hovered() {
                    ui.painter().rect_filled(r, 8.0, p.hover);
                }
                ui.painter().text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("{glyph}  {label}"),
                    if selected { theme::bold(13.5) } else { FontId::proportional(13.5) },
                    if selected { p.accent_text } else { p.muted },
                );
                if response.clicked() {
                    chosen = Some(mode);
                }
            }
            if let Some(m) = chosen {
                self.set_mode(m);
            }
        }

        // Right: share, search and theme.
        let right = UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Center));
        ui.scope_builder(right, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if has_doc {
                let button = theme::primary_button(ui, &format!("{}  Share", icon::SHARE_NETWORK));
                egui::Popup::menu(&button).width(250.0).show(|ui| {
                    ui.spacing_mut().button_padding = vec2(10.0, 8.0);
                    for (to, label) in [
                        (ShareTo::WhatsApp, format!("{}  WhatsApp", icon::WHATSAPP_LOGO)),
                        (ShareTo::Email, format!("{}  Email (desktop app)", icon::ENVELOPE_SIMPLE)),
                        (ShareTo::Gmail, format!("{}  Gmail in browser", icon::GOOGLE_LOGO)),
                        (ShareTo::WindowsShare, format!("{}  More apps (Windows share)…", icon::SHARE_FAT)),
                        (ShareTo::CopyFile, format!("{}  Copy file", icon::CLIPBOARD)),
                        (ShareTo::Folder, format!("{}  Show in folder", icon::FOLDER)),
                    ] {
                        if ui.add(egui::Button::new(label).frame_when_inactive(false).min_size(vec2(230.0, 0.0))).clicked() {
                            share_to = Some(to);
                        }
                    }
                });
                ui.add_space(6.0);
            }
            let (glyph, tip) = if self.dark { (icon::SUN, "Light theme") } else { (icon::MOON, "Dark theme") };
            if theme::icon_button(ui, glyph, tip, true).clicked() {
                self.dark = !self.dark;
                store::set_dark_mode(self.dark);
                theme::apply(&ctx, self.dark);
            }
            if has_doc {
                if theme::icon_button(ui, icon::MAGNIFYING_GLASS, "Find (Ctrl+F)", true).clicked() {
                    command = Some(FileCommand::Find);
                }
                if theme::icon_button(ui, icon::SIDEBAR_SIMPLE, "Show or hide page thumbnails", true).clicked() {
                    self.show_sidebar = !self.show_sidebar;
                }
            }
        });

        if let Some(c) = command {
            self.command(&ctx, c);
        }
        if let Some(t) = share_to {
            self.share(&ctx, t);
        }
    }

    fn edit_tool_bar(&mut self, ui: &mut Ui) {
        let mut chosen = None;
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for (tool, glyph, label, tip) in [
                (Tool::Select, icon::CURSOR, "Select", "Move, resize and delete items"),
                (Tool::EditText, icon::PENCIL_LINE, "Edit text", "Click any text to change it"),
                (Tool::AddText, icon::TEXT_T, "Add text", "Click where the new text should go"),
                (Tool::Image, icon::IMAGE, "Picture", "Insert a picture"),
                (Tool::Highlight, icon::HIGHLIGHTER, "Highlight", "Drag across text"),
                (Tool::Underline, icon::TEXT_UNDERLINE, "Underline", "Drag across text"),
                (Tool::Strikeout, icon::TEXT_STRIKETHROUGH, "Strike", "Drag across text"),
                (Tool::Draw, icon::SCRIBBLE, "Draw", "Draw freehand"),
                (Tool::Whiteout, icon::ERASER, "Whiteout", "Cover an area in white. The content underneath stays in the file."),
            ] {
                if matches!(tool, Tool::Highlight) {
                    ui.separator();
                }
                if theme::tool_button(ui, glyph, label, self.tool == tool, tip).clicked() {
                    chosen = Some(tool);
                }
            }
            ui.separator();
            ui.spacing_mut().item_spacing.x = 6.0;
            let s = &mut self.settings;
            match self.tool {
                Tool::Highlight => {
                    for c in [[255, 224, 51], [120, 230, 120], [110, 200, 255], [255, 150, 200]] {
                        if theme::swatch(ui, c, s.highlight == c).clicked() {
                            s.highlight = c;
                        }
                    }
                }
                Tool::Draw | Tool::Underline => {
                    for c in [[24, 72, 200], [217, 45, 60], [20, 140, 80], [15, 15, 15]] {
                        if theme::swatch(ui, c, s.pen == c).clicked() {
                            s.pen = c;
                        }
                    }
                    if self.tool == Tool::Draw {
                        ui.add(egui::Slider::new(&mut s.pen_width, 0.5..=12.0).show_value(false)).on_hover_text("Pen width");
                    }
                }
                Tool::AddText => {
                    egui::ComboBox::from_id_salt("new-font").selected_text(s.font.family.label()).width(130.0).show_ui(ui, |ui| {
                        for f in folio::fonts::Family::ALL {
                            ui.selectable_value(&mut s.font.family, f, f.label());
                        }
                    });
                    ui.add(egui::DragValue::new(&mut s.text_size).range(4.0..=200.0).speed(0.25).suffix(" pt"));
                    ui.color_edit_button_srgb(&mut s.text_color);
                }
                Tool::EditText => {
                    ui.checkbox(&mut s.paragraph_mode, "Edit whole paragraphs")
                        .on_hover_text("Rewrap all lines of a paragraph together");
                }
                _ => {}
            }
        });
        if let Some(t) = chosen {
            self.set_tool(t);
        }
    }

    fn pages_tool_bar(&mut self, ui: &mut Ui) {
        let mut action = None;
        let mut extra = None;
        let count = self.session.as_ref().map_or(0, Session::page_count);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let all = self.organizer.selected.len() == count;
            if theme::tool_button(ui, icon::SELECTION_ALL, if all { "Clear" } else { "Select all" }, false, "").clicked() {
                self.organizer.selected = if all { Default::default() } else { (0..count).collect() };
            }
            ui.separator();
            for (value, glyph, label) in [
                (PageAction::RotateLeft, icon::ARROW_COUNTER_CLOCKWISE, "Rotate left"),
                (PageAction::RotateRight, icon::ARROW_CLOCKWISE, "Rotate right"),
                (PageAction::Delete, icon::TRASH, "Delete"),
                (PageAction::Duplicate, icon::COPY, "Duplicate"),
                (PageAction::Extract, icon::EXPORT, "Extract"),
            ] {
                if theme::tool_button(ui, glyph, label, false, "").clicked() {
                    action = Some(value);
                }
            }
            ui.separator();
            for (i, (glyph, label, tip)) in [
                (icon::ARROWS_SPLIT, "Split", "Split into several files"),
                (icon::FILE_ARROW_DOWN, "Insert file", "Add pages from a PDF or picture"),
                (icon::FILE_PLUS, "Blank page", "Add an empty page"),
                (icon::CROP, "Crop", "Trim the edges of pages"),
            ]
            .into_iter()
            .enumerate()
            {
                if theme::tool_button(ui, glyph, label, false, tip).clicked() {
                    extra = Some(i);
                }
            }
            ui.add_space(10.0);
            let n = self.organizer.selected.len();
            let p = theme::palette(ui);
            let text = if n == 0 { "Drag pages to reorder".to_string() } else { format!("{n} of {count} selected · drag to reorder") };
            ui.add(egui::Label::new(RichText::new(text).color(p.muted)).truncate());
        });
        let selected: Vec<usize> = self.organizer.selected.iter().copied().collect();
        if let Some(a) = action {
            self.page_action(a, selected.clone());
        }
        match extra {
            Some(0) => self.dialog = Some(Dialog::Split { mode: SplitMode::EveryPage, every: 2, ranges: String::new() }),
            Some(1) => self.insert_files(),
            Some(2) => {
                let at = selected.last().copied().unwrap_or(count.saturating_sub(1));
                self.page_action(PageAction::BlankAfter, vec![at]);
            }
            Some(_) => {
                let page = selected.first().copied().unwrap_or(0);
                self.mode = Mode::View;
                self.tool = Tool::Crop;
                self.canvas.scroll_to = Some(page);
            }
            None => {}
        }
    }

    fn crop_bar(&mut self, ui: &mut Ui) {
        let selected: Vec<usize> = self.organizer.selected.iter().copied().collect();
        let count = self.session.as_ref().map_or(0, Session::page_count);
        let mut pages = None;
        let mut done = false;
        ui.horizontal_centered(|ui| {
            ui.label(theme::heading(format!("{}  Crop", icon::CROP), 14.0));
            ui.label("Drag on a page to choose the area to keep.");
            ui.add_space(10.0);
            ui.add_enabled_ui(self.canvas.crop.is_some(), |ui| {
                if theme::primary_button(ui, "Crop this page").clicked() {
                    pages = Some(Vec::new());
                }
                if selected.len() > 1 && ui.button(format!("Crop {} selected", selected.len())).clicked() {
                    pages = Some(selected.clone());
                }
                if count > 1 && ui.button("Crop all pages").clicked() {
                    pages = Some((0..count).collect());
                }
            });
            if ui.button("Done").clicked() {
                done = true;
            }
        });
        if let Some(p) = pages {
            self.crop(p);
        }
        if done {
            self.tool = Tool::Read;
            self.canvas.crop = None;
        }
    }

    fn status_bar(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui);
        let Some(s) = &self.session else { return };
        let count = s.page_count();
        let name = if s.dirty { format!("{}  •  unsaved", s.name) } else { s.name.clone() };
        let full = ui.available_rect_before_wrap();
        let left = UiBuilder::new()
            .max_rect(Rect::from_min_size(full.min, vec2((full.width() / 2.0 - 130.0).max(60.0), full.height())))
            .layout(Layout::left_to_right(Align::Center));
        ui.scope_builder(left, |ui| {
            ui.add(egui::Label::new(RichText::new(name).color(p.muted).size(12.5)).truncate());
        });
        let middle = UiBuilder::new()
            .max_rect(Rect::from_center_size(full.center(), vec2(200.0, full.height())))
            .layout(Layout::left_to_right(Align::Center));
        ui.scope_builder(middle, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().interact_size.y = 24.0;
            ui.add_space(30.0);
            let current = self.canvas.current_page.min(count.saturating_sub(1));
            if theme::icon_button(ui, icon::CARET_LEFT, "Previous page", current > 0).clicked() {
                self.canvas.scroll_to = Some(current - 1);
            }
            let mut page = current + 1;
            if ui.add(egui::DragValue::new(&mut page).range(1..=count).speed(0.05)).changed() {
                self.canvas.scroll_to = Some(page - 1);
            }
            ui.label(RichText::new(format!("of {count}")).color(p.muted));
            if theme::icon_button(ui, icon::CARET_RIGHT, "Next page", current + 1 < count).clicked() {
                self.canvas.scroll_to = Some(current + 1);
            }
        });
        let right = UiBuilder::new().max_rect(full).layout(Layout::right_to_left(Align::Center));
        ui.scope_builder(right, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let current_page = self.canvas.current_page;
            if theme::icon_button(ui, icon::ARROWS_OUT, "Fit page", true).clicked() {
                self.canvas.zoom = Some(Zoom::FitPage);
                self.canvas.scroll_to = Some(current_page);
            }
            if theme::icon_button(ui, icon::ARROWS_OUT_LINE_HORIZONTAL, "Fit width (Ctrl+0)", true).clicked() {
                self.canvas.zoom = Some(Zoom::FitWidth);
            }
            if theme::icon_button(ui, icon::PLUS, "Zoom in (Ctrl + scroll)", true).clicked() {
                self.canvas.zoom_by(1.2);
            }
            ui.label(RichText::new(format!("{:.0}%", self.canvas.zoom_percent())).color(p.muted));
            if theme::icon_button(ui, icon::MINUS, "Zoom out", true).clicked() {
                self.canvas.zoom_by(1.0 / 1.2);
            }
        });
    }

    fn signature_panel(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui);
        ui.label(theme::heading("Signatures", 16.0));
        ui.label(RichText::new("Pick one, then click on the page.").color(p.muted).size(12.5));
        ui.add_space(4.0);
        let mut remove = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, sig) in self.signatures.iter_mut().enumerate() {
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 82.0), Sense::click());
                let selected = i == self.signature && self.tool == Tool::Sign;
                ui.painter().rect(
                    rect,
                    10.0,
                    Color32::WHITE,
                    Stroke::new(if selected { 2.0 } else { 1.0 }, if selected { theme::ACCENT } else { p.border }),
                    StrokeKind::Inside,
                );
                let texture = sig.texture.get_or_insert_with(|| {
                    let color = egui::ColorImage::from_rgba_unmultiplied(
                        [sig.image.width() as usize, sig.image.height() as usize],
                        sig.image.as_raw(),
                    );
                    ui.ctx().load_texture("signature", color, TextureOptions::LINEAR)
                });
                let size = texture.resolution_vec2();
                let k = ((rect.width() - 30.0) / size.x).min((rect.height() - 18.0) / size.y);
                let at = Rect::from_center_size(rect.center(), size * k);
                let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                ui.painter().image(texture.id(), at, uv, Color32::WHITE);
                if response.clicked() {
                    self.signature = i;
                    self.tool = Tool::Sign;
                    self.canvas.selection = None;
                }
                response.context_menu(|ui| {
                    if ui.button(format!("{}  Delete signature", icon::TRASH)).clicked() {
                        remove = Some(i);
                        ui.close();
                    }
                });
            }
            ui.add_space(4.0);
            if ui.add_sized(vec2(ui.available_width(), 36.0), egui::Button::new(format!("{}  New signature", icon::PLUS))).clicked() {
                self.dialog = Some(Dialog::Signature(Box::default()));
            }
            if !self.signatures.is_empty() {
                ui.label(RichText::new("Right click a signature to delete it.").color(p.muted).size(11.5));
            }
        });
        if let Some(i) = remove {
            let gone = self.signatures.remove(i);
            let _ = std::fs::remove_file(gone.path);
            self.signature = self.signature.min(self.signatures.len().saturating_sub(1));
        }
    }

    fn feature_cards(&mut self, ui: &mut Ui, features: &[Feature]) {
        let ctx = ui.ctx().clone();
        let size = vec2(216.0, 142.0);
        let columns = (((ui.available_width() + 12.0) / (size.x + 12.0)) as usize).clamp(1, 3);
        let width = columns as f32 * size.x + (columns - 1) as f32 * 12.0;
        let mut chosen = None;
        for row in features.chunks(columns) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                for &f in row {
                    let (glyph, tint, title, detail) = match f {
                        Feature::Merge => (icon::ARROWS_MERGE, (0x4F, 0x5D, 0xE8), "Merge files", "Join PDFs and pictures into one"),
                        Feature::Split => (icon::ARROWS_SPLIT, (0x8E, 0x4E, 0xD8), "Split PDF", "Separate pages into new files"),
                        Feature::Compress => (icon::ARROWS_IN_SIMPLE, (0x1E, 0x99, 0x6B), "Compress", "Make a smaller copy to send"),
                        Feature::WordToPdf => (icon::FILE_DOC, (0x23, 0x6F, 0xD0), "Word to PDF", "Turn a .docx into a PDF"),
                        Feature::PdfToWord => (icon::FILE_PDF, (0xD9, 0x3F, 0x4C), "PDF to Word", "Get an editable .docx"),
                        Feature::ImagesToPdf => (icon::FILE_IMAGE, (0xD9, 0x82, 0x1F), "Pictures to PDF", "From PNG or JPG images"),
                    };
                    let tint = Color32::from_rgb(tint.0, tint.1, tint.2);
                    if theme::action_card(ui, size, glyph, tint, title, detail, true).clicked() {
                        chosen = Some(f);
                    }
                }
            });
            ui.add_space(4.0);
        }
        if let Some(f) = chosen {
            self.feature(&ctx, f);
        }
    }

    fn home(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui);
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(30.0);
                ui.label(theme::heading("What would you like to do?", 27.0));
                ui.label(RichText::new("Your files stay on this computer.").color(p.muted));
                ui.add_space(18.0);
                let width = 672.0f32.min(ui.available_width() - 40.0);
                let (drop, response) = ui.allocate_exact_size(vec2(width, 128.0), Sense::click());
                let hovering = ui.input(|i| !i.raw.hovered_files.is_empty()) || response.hovered();
                ui.painter().rect(
                    drop,
                    16.0,
                    if hovering { p.accent_soft } else { p.panel },
                    Stroke::new(1.5, if hovering { theme::ACCENT } else { p.border }),
                    StrokeKind::Inside,
                );
                ui.painter().text(drop.center() - vec2(0.0, 30.0), egui::Align2::CENTER_CENTER, icon::UPLOAD_SIMPLE, FontId::proportional(30.0), theme::ACCENT);
                ui.painter().text(drop.center() + vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "Open a file", theme::bold(17.0), p.text);
                ui.painter().text(drop.center() + vec2(0.0, 32.0), egui::Align2::CENTER_CENTER, "Click to browse, or drop a PDF, Word document or picture here", FontId::proportional(12.5), p.muted);
                if response.clicked() {
                    self.pick_and_open(&ctx);
                }
            });
            ui.add_space(14.0);
            self.feature_cards(
                ui,
                &[Feature::Merge, Feature::Split, Feature::Compress, Feature::WordToPdf, Feature::PdfToWord, Feature::ImagesToPdf],
            );
            if !self.recent.is_empty() {
                ui.add_space(12.0);
                let width = 672.0f32.min(ui.available_width() - 40.0);
                let mut open = None;
                let mut clear = false;
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.horizontal(|ui| {
                            ui.label(theme::heading("Recent", 14.0));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(egui::Button::new(RichText::new("Clear").color(p.muted).size(12.0)).frame(false)).clicked() {
                                    clear = true;
                                }
                            });
                        });
                        for path in &self.recent {
                            let (row, response) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
                            if response.hovered() {
                                ui.painter().rect_filled(row, 8.0, p.hover);
                            }
                            let painter = ui.painter().with_clip_rect(row);
                            painter.text(row.left_center() + vec2(10.0, 0.0), egui::Align2::LEFT_CENTER, format!("{}   {}", icon::FILE_PDF, file_name(path)), FontId::proportional(13.5), p.text);
                            let folder = path.parent().map(|d| d.display().to_string()).unwrap_or_default();
                            painter.with_clip_rect(Rect::from_min_max(row.center_top() + vec2(20.0, 0.0), row.max)).text(row.right_center() - vec2(10.0, 0.0), egui::Align2::RIGHT_CENTER, folder, FontId::proportional(11.5), p.muted);
                            if response.clicked() {
                                open = Some(path.clone());
                            }
                        }
                    });
                });
                if let Some(path) = open {
                    self.open_path(&ctx, path, None);
                }
                if clear {
                    store::clear_recent();
                    self.recent.clear();
                }
            }
            ui.add_space(24.0);
        });
    }

    fn convert_screen(&mut self, ui: &mut Ui) {
        let p = theme::palette(ui);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(36.0);
                ui.label(theme::heading("Convert and combine", 24.0));
                let name = self.session.as_ref().map(|s| s.name.clone()).unwrap_or_default();
                ui.label(RichText::new(format!("Split, compress and PDF to Word use {name}")).color(p.muted));
                ui.add_space(18.0);
            });
            self.feature_cards(
                ui,
                &[Feature::PdfToWord, Feature::WordToPdf, Feature::ImagesToPdf, Feature::Merge, Feature::Split, Feature::Compress],
            );
        });
    }

    fn find_bar(&mut self, ctx: &egui::Context, area: Rect) {
        let (Some(find), Some(s)) = (&mut self.find, &mut self.session) else { return };
        let mut close = false;
        let mut step: i64 = 0;
        egui::Area::new(egui::Id::unique("find"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(area.right() - 396.0, area.top() + 10.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let field = ui.add(egui::TextEdit::singleline(&mut find.query).hint_text("Find in document").desired_width(170.0));
                        if std::mem::take(&mut find.focus) {
                            field.request_focus();
                        }
                        if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            step = if ui.input(|i| i.modifiers.shift) { -1 } else { 1 };
                            field.request_focus();
                        }
                        let count = self.canvas.matches.len();
                        let label = if find.searched.is_empty() {
                            String::new()
                        } else if count == 0 {
                            "none".into()
                        } else {
                            format!("{}/{count}", self.canvas.match_index + 1)
                        };
                        ui.add_sized(vec2(46.0, 20.0), egui::Label::new(label));
                        if theme::icon_button(ui, icon::CARET_LEFT, "Previous", count > 0).clicked() {
                            step = -1;
                        }
                        if theme::icon_button(ui, icon::CARET_RIGHT, "Next", count > 0).clicked() {
                            step = 1;
                        }
                        if theme::icon_button(ui, icon::X, "Close (Esc)", true).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            close = true;
                        }
                    });
                });
            });
        if find.searched != find.query {
            find.searched = find.query.clone();
            self.canvas.matches.clear();
            // One letter would match nearly everything.
            if find.query.chars().count() >= 2 {
                for page in 0..s.page_count() {
                    for rects in content::find_on_page(&s.doc, page, &find.query) {
                        self.canvas.matches.push((page, rects));
                    }
                }
            }
            let current = self.canvas.current_page;
            self.canvas.match_index = self.canvas.matches.iter().position(|m| m.0 >= current).unwrap_or(0);
            self.canvas.scroll_to_match = true;
            step = 0;
        }
        let n = self.canvas.matches.len() as i64;
        if step != 0 && n > 0 {
            self.canvas.match_index = (self.canvas.match_index as i64 + step).rem_euclid(n) as usize;
            self.canvas.scroll_to_match = true;
        }
        if close {
            self.find = None;
            self.canvas.matches.clear();
        }
    }

    fn show_toasts(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|t| t.born.elapsed().as_secs_f32() < if t.error { 8.0 } else { 4.5 });
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_BOTTOM, vec2(0.0, -56.0))
            .interactable(false)
            .show(ctx, |ui| {
                    for t in &self.toasts {
                        let (glyph, fill) = if t.error {
                            (icon::WARNING_CIRCLE, theme::DANGER)
                        } else {
                            (icon::CHECK_CIRCLE, Color32::from_rgb(0x23, 0x27, 0x33))
                        };
                        egui::Frame::NONE
                            .fill(fill)
                            .corner_radius(10.0)
                            .shadow(theme::shadow())
                            .inner_margin(Margin::symmetric(16, 10))
                            .show(ui, |ui| {
                                ui.set_max_width(560.0);
                                ui.label(RichText::new(format!("{glyph}  {}", t.text)).color(Color32::WHITE));
                            });
                    }
            });
    }

    fn handle_window(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_close {
            if self.job.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else {
                self.commit_editing();
                if self.session.as_ref().is_some_and(|s| s.dirty) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.dialog = Some(Dialog::Unsaved(Next::Quit));
                }
            }
        }
        let title = match &self.session {
            Some(s) => format!("{}{} - Folio PDF", if s.dirty { "• " } else { "" }, s.name),
            None => "Folio PDF".to_string(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        let Some(first) = dropped.first().cloned() else { return };
        let pdfs_or_pictures = dropped.iter().all(|p| extension(p) == "pdf" || images::is_picture(p));
        if dropped.len() > 1 && pdfs_or_pictures {
            let images_only = dropped.iter().all(|p| images::is_picture(p));
            self.dialog = Some(Dialog::Combine { files: dropped, paper: PaperSize::A4, margin: true, images_only });
        } else if self.mode == Mode::Pages && self.session.is_some() && (images::is_picture(&first) || extension(&first) == "pdf") {
            // Dropping onto the organiser adds pages.
            let Some(s) = &mut self.session else { return };
            let at = s.page_count();
            let result = s.change(|d| d.insert_document(&images::merge_files(&dropped, PaperSize::A4, 36.0)?, at));
            if let Some(n) = self.report(result) {
                self.toast(format!("Added {n} page(s) at the end"));
            }
        } else {
            self.open_path(ctx, first, None);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let p = theme::palette(ui);
        self.handle_window(&ctx);
        self.poll_job(&ctx);

        // While a job runs nothing else may use PDFium.
        if let Some(job) = &self.job {
            let label = job.label.clone();
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(p.canvas)).show(ui, |ui| {
                let card = Rect::from_center_size(ui.max_rect().center(), vec2(320.0, 130.0));
                ui.painter().add(theme::shadow().as_shape(card, CornerRadius::same(16)));
                ui.painter().rect_filled(card, 16.0, p.panel);
                ui.put(Rect::from_center_size(card.center() - vec2(0.0, 18.0), vec2(34.0, 34.0)), egui::Spinner::new().size(34.0).color(theme::ACCENT));
                ui.painter().text(card.center() + vec2(0.0, 30.0), egui::Align2::CENTER_CENTER, label, theme::bold(14.0), p.text);
            });
            return;
        }

        if self.dialog.is_none() {
            self.dropped_files(&ctx);
            self.shortcuts(&ctx);
        }
        if let Some(s) = &mut self.session {
            s.begin_frame();
        }

        let bar = |height: f32| (egui::Frame::NONE.fill(p.panel).inner_margin(Margin::symmetric(12, 0)), height);
        let (frame, height) = bar(52.0);
        egui::Panel::top("top").exact_size(height).frame(frame).show(ui, |ui| self.top_bar(ui));

        if self.session.is_none() {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(p.canvas))
                .show(ui, |ui| self.home(ui));
        } else {
            let cropping = self.tool == Tool::Crop;
            if cropping || matches!(self.mode, Mode::Edit | Mode::Pages) {
                let (frame, height) = bar(56.0);
                egui::Panel::top("tools").exact_size(height).frame(frame).show(ui, |ui| {
                    if cropping {
                        self.crop_bar(ui);
                    } else if self.mode == Mode::Edit {
                        self.edit_tool_bar(ui);
                    } else {
                        self.pages_tool_bar(ui);
                    }
                });
            }
            let (frame, height) = bar(38.0);
            egui::Panel::bottom("status").exact_size(height).frame(frame).show(ui, |ui| self.status_bar(ui));

            if self.show_sidebar && !matches!(self.mode, Mode::Pages | Mode::Convert) {
                let mut result = None;
                egui::Panel::left("sidebar")
                    .exact_size(148.0)
                    .frame(egui::Frame::NONE.fill(p.panel))
                    .show(ui, |ui| {
                        if let Some(s) = &mut self.session {
                            let current = self.canvas.current_page;
                            let follow = current != self.followed_page;
                            self.followed_page = current;
                            result = Some(panels::thumbnails(ui, s, current, follow));
                        }
                    });
                if let Some(r) = result {
                    if let Some(page) = r.jump {
                        self.commit_editing();
                        self.canvas.scroll_to = Some(page);
                    }
                    if let Some((page, action)) = r.action {
                        self.commit_editing();
                        self.page_action(action, vec![page]);
                    }
                }
            }
            if self.mode == Mode::Sign {
                egui::Panel::right("signatures")
                    .exact_size(250.0)
                    .frame(egui::Frame::NONE.fill(p.panel).inner_margin(Margin::same(14)))
                    .show(ui, |ui| self.signature_panel(ui));
            }

            let mut events = Vec::new();
            let mut canvas_area = Rect::NOTHING;
            egui::CentralPanel::default().frame(egui::Frame::NONE.fill(p.canvas)).show(ui, |ui| {
                canvas_area = ui.max_rect();
                match self.mode {
                    Mode::Convert => self.convert_screen(ui),
                    Mode::Pages => {
                        let mut result = None;
                        if let Some(s) = &mut self.session {
                            result = Some(self.organizer.show(ui, s));
                        }
                        let Some(r) = result else { return };
                        let selected: Vec<usize> = self.organizer.selected.iter().copied().collect();
                        if let Some(before) = r.move_to
                            && let Some(s) = &mut self.session
                        {
                            let dest = before - selected.iter().filter(|&&i| i < before).count();
                            let moved = s.change(|d| d.move_pages(&selected, before));
                            if self.report(moved).is_some() {
                                self.organizer.selected = (dest..dest + selected.len()).collect();
                            }
                        }
                        if let Some(a) = r.action {
                            self.page_action(a, selected);
                        }
                        if ui.input(|i| i.key_pressed(Key::Delete)) && self.dialog.is_none() {
                            let selected = self.organizer.selected.iter().copied().collect();
                            self.page_action(PageAction::Delete, selected);
                        }
                        if let Some(page) = r.open {
                            self.set_mode(Mode::View);
                            self.canvas.scroll_to = Some(page);
                        }
                    }
                    _ => {
                        if let Some(s) = &mut self.session {
                            let signature = self.signatures.get_mut(self.signature).map(|sig| {
                                let texture = sig.texture.get_or_insert_with(|| {
                                    let color = egui::ColorImage::from_rgba_unmultiplied(
                                        [sig.image.width() as usize, sig.image.height() as usize],
                                        sig.image.as_raw(),
                                    );
                                    ui.ctx().load_texture("signature", color, TextureOptions::LINEAR)
                                });
                                (&sig.image, texture.id())
                            });
                            let mut cx = CanvasContext {
                                session: s,
                                tool: self.tool,
                                settings: &mut self.settings,
                                signature,
                                events: Vec::new(),
                            };
                            self.canvas.show(ui, &mut cx);
                            events = cx.events;
                        }
                    }
                }
            });
            self.handle_events(events);
            self.find_bar(&ctx, canvas_area);
        }

        if let Some(dialog) = self.dialog.take() {
            let (still, answer) = dialogs::show(&ctx, dialog);
            self.dialog = still;
            if let Some(a) = answer {
                self.answer(&ctx, a);
            }
        }
        self.show_toasts(&ctx);
    }
}
