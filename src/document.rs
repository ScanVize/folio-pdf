//! An open PDF document and page level operations.

use crate::pdfium::*;
use anyhow::{Result, anyhow, bail};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CString, c_int, c_ulong, c_void};
use std::path::Path;

/// Rectangle in "view" coordinates: points, origin at the top left of the page
/// exactly as it is shown on screen (after rotation and cropping).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn from_points(a: (f32, f32), b: (f32, f32)) -> Self {
        Rect {
            x0: a.0.min(b.0),
            y0: a.1.min(b.1),
            x1: a.0.max(b.0),
            y1: a.1.max(b.1),
        }
    }
    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }
    pub fn area(&self) -> f32 {
        self.width().max(0.0) * self.height().max(0.0)
    }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
    pub fn union(&self, o: &Rect) -> Rect {
        Rect {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
    pub fn translate(&self, dx: f32, dy: f32) -> Rect {
        Rect {
            x0: self.x0 + dx,
            y0: self.y0 + dy,
            x1: self.x1 + dx,
            y1: self.y1 + dy,
        }
    }
}

/// Maps between PDF page space (origin bottom left, unrotated) and view space.
#[derive(Clone, Copy, Debug)]
pub struct PageGeom {
    pub left: f32,
    pub bottom: f32,
    pub right: f32,
    pub top: f32,
    /// 0..4 quarter turns clockwise.
    pub rotation: i32,
}

impl PageGeom {
    pub fn view_size(&self) -> (f32, f32) {
        let (w, h) = (self.right - self.left, self.top - self.bottom);
        if self.rotation % 2 == 1 { (h, w) } else { (w, h) }
    }

    pub fn to_view(&self, x: f32, y: f32) -> (f32, f32) {
        match self.rotation {
            1 => (y - self.bottom, x - self.left),
            2 => (self.right - x, y - self.bottom),
            3 => (self.top - y, self.right - x),
            _ => (x - self.left, self.top - y),
        }
    }

    pub fn to_pdf(&self, x: f32, y: f32) -> (f32, f32) {
        match self.rotation {
            1 => (self.left + y, self.bottom + x),
            2 => (self.right - x, self.bottom + y),
            3 => (self.right - y, self.top - x),
            _ => (self.left + x, self.top - y),
        }
    }

    pub fn rect_to_view(&self, l: f32, b: f32, r: f32, t: f32) -> Rect {
        Rect::from_points(self.to_view(l, b), self.to_view(r, t))
    }

    /// (left, bottom, right, top) in PDF space.
    pub fn rect_to_pdf(&self, r: Rect) -> (f32, f32, f32, f32) {
        let a = self.to_pdf(r.x0, r.y0);
        let b = self.to_pdf(r.x1, r.y1);
        (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
    }

    /// A view-space movement expressed in PDF space.
    pub fn delta_to_pdf(&self, dx: f32, dy: f32) -> (f32, f32) {
        let a = self.to_pdf(0.0, 0.0);
        let b = self.to_pdf(dx, dy);
        (b.0 - a.0, b.1 - a.1)
    }
}

#[derive(Debug)]
pub enum OpenError {
    Password,
    Invalid,
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Password => write!(f, "this PDF needs a password"),
            OpenError::Invalid => write!(f, "this file is not a readable PDF"),
        }
    }
}

impl std::error::Error for OpenError {}

pub struct Document {
    pub(crate) raw: FPDF_DOCUMENT,
    pub(crate) fonts: RefCell<HashMap<String, FPDF_FONT>>,
    password: Option<String>,
    /// PDFium reads from this buffer for as long as the document is open.
    _data: Vec<u8>,
}

impl Drop for Document {
    fn drop(&mut self) {
        for (_, font) in self.fonts.borrow_mut().drain() {
            unsafe { (api().FPDFFont_Close)(font) };
        }
        unsafe { (api().FPDF_CloseDocument)(self.raw) };
    }
}

pub struct Page<'d> {
    pub(crate) raw: FPDF_PAGE,
    _doc: std::marker::PhantomData<&'d Document>,
}

impl Drop for Page<'_> {
    fn drop(&mut self) {
        unsafe { (api().FPDF_ClosePage)(self.raw) };
    }
}

pub struct RenderedPage {
    pub width: usize,
    pub height: usize,
    /// RGBA8, row major.
    pub rgba: Vec<u8>,
}

#[repr(C)]
struct VecWriter {
    base: FPDF_FILEWRITE,
    out: Vec<u8>,
}

unsafe extern "C" fn write_block(this: *mut FPDF_FILEWRITE, data: *const c_void, size: c_ulong) -> c_int {
    unsafe {
        let writer = this as *mut VecWriter;
        let slice = std::slice::from_raw_parts(data as *const u8, size as usize);
        (*writer).out.extend_from_slice(slice);
    }
    1
}

impl Document {
    pub fn open(data: Vec<u8>, password: Option<&str>) -> Result<Self, OpenError> {
        let pw = password.and_then(|p| CString::new(p).ok());
        let raw = unsafe {
            (api().FPDF_LoadMemDocument64)(
                data.as_ptr() as *const c_void,
                data.len(),
                pw.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
            )
        };
        if raw.is_null() {
            return Err(if unsafe { (api().FPDF_GetLastError)() } == FPDF_ERR_PASSWORD {
                OpenError::Password
            } else {
                OpenError::Invalid
            });
        }
        Ok(Document {
            raw,
            fonts: Default::default(),
            password: password.map(str::to_owned),
            _data: data,
        })
    }

    pub fn open_path(path: &Path) -> Result<Self> {
        Ok(Self::open(std::fs::read(path)?, None)?)
    }

    pub fn new_empty() -> Result<Self> {
        let raw = unsafe { (api().FPDF_CreateNewDocument)() };
        if raw.is_null() {
            bail!("could not create a new PDF");
        }
        Ok(Document { raw, fonts: Default::default(), password: None, _data: Vec::new() })
    }

    pub fn password(&self) -> Option<&str> {
        self.password.as_deref()
    }

    pub fn page_count(&self) -> usize {
        unsafe { (api().FPDF_GetPageCount)(self.raw) }.max(0) as usize
    }

    pub fn page(&self, index: usize) -> Result<Page<'_>> {
        if index >= self.page_count() {
            bail!("page {} does not exist", index + 1);
        }
        let raw = unsafe { (api().FPDF_LoadPage)(self.raw, index as c_int) };
        if raw.is_null() {
            bail!("page {} could not be read", index + 1);
        }
        Ok(Page { raw, _doc: std::marker::PhantomData })
    }

    pub fn page_geom(&self, index: usize) -> Result<PageGeom> {
        Ok(self.page(index)?.geom())
    }

    pub fn page_size(&self, index: usize) -> (f32, f32) {
        self.page_geom(index).map(|g| g.view_size()).unwrap_or((612.0, 792.0))
    }

    fn save_with(&self, flags: c_ulong) -> Result<Vec<u8>> {
        let mut writer = VecWriter {
            base: FPDF_FILEWRITE { version: 1, write_block },
            out: Vec::new(),
        };
        let ok = unsafe {
            (api().FPDF_SaveAsCopy)(self.raw, &mut writer as *mut VecWriter as *mut FPDF_FILEWRITE, flags)
        };
        if ok == 0 || writer.out.is_empty() {
            bail!("the PDF could not be saved");
        }
        Ok(writer.out)
    }

    /// Serialises the document, keeping any password protection.
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        self.save_with(FPDF_NO_INCREMENTAL)
    }

    /// Serialises the document without password protection.
    pub fn to_bytes_unprotected(&self) -> Result<Vec<u8>> {
        self.save_with(FPDF_REMOVE_SECURITY)
    }

    /// Renders a page at `scale` pixels per point.
    pub fn render(&self, index: usize, scale: f32) -> Result<RenderedPage> {
        let page = self.page(index)?;
        let (w, h) = page.geom().view_size();
        // Keep very large pages within GPU texture limits.
        let scale = scale.min(8000.0 / w.max(h).max(1.0));
        let width = (w * scale).round().max(1.0) as usize;
        let height = (h * scale).round().max(1.0) as usize;
        let mut rgba = vec![0u8; width * height * 4];
        unsafe {
            let bitmap = (api().FPDFBitmap_CreateEx)(
                width as c_int,
                height as c_int,
                FPDFBITMAP_BGRA,
                rgba.as_mut_ptr() as *mut c_void,
                (width * 4) as c_int,
            );
            if bitmap.is_null() {
                bail!("not enough memory to draw this page");
            }
            (api().FPDFBitmap_FillRect)(bitmap, 0, 0, width as c_int, height as c_int, 0xFFFF_FFFF);
            (api().FPDF_RenderPageBitmap)(
                bitmap,
                page.raw,
                0,
                0,
                width as c_int,
                height as c_int,
                0,
                FPDF_ANNOT | FPDF_REVERSE_BYTE_ORDER,
            );
            (api().FPDFBitmap_Destroy)(bitmap);
        }
        Ok(RenderedPage { width, height, rgba })
    }

    // ----- Page operations -------------------------------------------------

    /// Rotates pages by `quarter_turns` clockwise (negative = anticlockwise).
    pub fn rotate_pages(&mut self, pages: &[usize], quarter_turns: i32) -> Result<()> {
        for &i in pages {
            let page = self.page(i)?;
            unsafe {
                let now = (api().FPDFPage_GetRotation)(page.raw);
                (api().FPDFPage_SetRotation)(page.raw, (now + quarter_turns).rem_euclid(4));
            }
        }
        Ok(())
    }

    pub fn delete_pages(&mut self, pages: &[usize]) -> Result<()> {
        let mut pages = pages.to_vec();
        pages.sort_unstable();
        pages.dedup();
        pages.retain(|&p| p < self.page_count());
        if pages.len() >= self.page_count() {
            bail!("a PDF must keep at least one page");
        }
        for &i in pages.iter().rev() {
            unsafe { (api().FPDFPage_Delete)(self.raw, i as c_int) };
        }
        Ok(())
    }

    /// Moves `pages` (kept in their current relative order) so that they are
    /// inserted before the page currently at `before` (`page_count` = end).
    pub fn move_pages(&mut self, pages: &[usize], before: usize) -> Result<()> {
        let mut pages: Vec<usize> = pages.to_vec();
        pages.sort_unstable();
        pages.dedup();
        if pages.is_empty() {
            return Ok(());
        }
        if pages.iter().any(|&p| p >= self.page_count()) {
            bail!("page does not exist");
        }
        let dest = before.min(self.page_count()) - pages.iter().filter(|&&p| p < before).count();
        let indices: Vec<c_int> = pages.iter().map(|&p| p as c_int).collect();
        let ok = unsafe {
            (api().FPDF_MovePages)(self.raw, indices.as_ptr(), indices.len() as c_ulong, dest as c_int)
        };
        if ok == 0 {
            bail!("the pages could not be moved");
        }
        Ok(())
    }

    fn import(&mut self, source: &Document, pages: Option<&[usize]>, at: usize) -> Result<()> {
        let indices: Option<Vec<c_int>> = pages.map(|p| p.iter().map(|&i| i as c_int).collect());
        let ok = unsafe {
            (api().FPDF_ImportPagesByIndex)(
                self.raw,
                source.raw,
                indices.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
                indices.as_ref().map_or(0, |v| v.len() as c_ulong),
                at.min(self.page_count()) as c_int,
            )
        };
        if ok == 0 {
            bail!("pages could not be copied");
        }
        Ok(())
    }

    /// Inserts every page of `source` before page `at`.
    pub fn insert_document(&mut self, source: &Document, at: usize) -> Result<usize> {
        self.import(source, None, at)?;
        Ok(source.page_count())
    }

    pub fn append_pages(&mut self, source: &Document, pages: &[usize]) -> Result<()> {
        self.import(source, Some(pages), self.page_count())
    }

    pub fn duplicate_pages(&mut self, pages: &[usize]) -> Result<()> {
        let mut pages = pages.to_vec();
        pages.sort_unstable();
        pages.dedup();
        // Copy through a temporary document; importing from itself is unsafe.
        let copy = self.extract_pages(&pages)?;
        let at = pages.last().map_or(self.page_count(), |p| p + 1);
        self.import(&copy, None, at)
    }

    /// A new document containing just `pages`, in the order given.
    pub fn extract_pages(&self, pages: &[usize]) -> Result<Document> {
        if pages.is_empty() {
            bail!("no pages selected");
        }
        if pages.iter().any(|&p| p >= self.page_count()) {
            bail!("page does not exist");
        }
        let mut out = Document::new_empty()?;
        out.import(self, Some(pages), 0)?;
        unsafe { (api().FPDF_CopyViewerPreferences)(out.raw, self.raw) };
        Ok(out)
    }

    pub fn insert_blank_page(&mut self, at: usize, width: f32, height: f32) -> Result<()> {
        let page = unsafe {
            (api().FPDFPage_New)(self.raw, at.min(self.page_count()) as c_int, width as f64, height as f64)
        };
        if page.is_null() {
            bail!("could not add a page");
        }
        unsafe { (api().FPDF_ClosePage)(page) };
        Ok(())
    }

    /// Trims the given margins (in view points) from each page.
    pub fn crop_pages(&mut self, pages: &[usize], left: f32, top: f32, right: f32, bottom: f32) -> Result<()> {
        for &i in pages {
            let page = self.page(i)?;
            let geom = page.geom();
            let (w, h) = geom.view_size();
            let keep = Rect {
                x0: left.max(0.0),
                y0: top.max(0.0),
                x1: w - right.max(0.0),
                y1: h - bottom.max(0.0),
            };
            if keep.width() < 10.0 || keep.height() < 10.0 {
                bail!("the crop area is too small for page {}", i + 1);
            }
            let (l, b, r, t) = geom.rect_to_pdf(keep);
            unsafe { (api().FPDFPage_SetCropBox)(page.raw, l, b, r, t) };
        }
        Ok(())
    }
}

impl Page<'_> {
    pub fn geom(&self) -> PageGeom {
        let mut r = FS_RECTF { left: 0.0, top: 792.0, right: 612.0, bottom: 0.0 };
        unsafe {
            (api().FPDF_GetPageBoundingBox)(self.raw, &mut r);
            PageGeom {
                left: r.left.min(r.right),
                bottom: r.bottom.min(r.top),
                right: r.left.max(r.right),
                top: r.bottom.max(r.top),
                rotation: (api().FPDFPage_GetRotation)(self.raw).rem_euclid(4),
            }
        }
    }

    pub(crate) fn generate_content(&self) -> Result<()> {
        if unsafe { (api().FPDFPage_GenerateContent)(self.raw) } == 0 {
            bail!("the page could not be updated");
        }
        Ok(())
    }
}

/// Writes a file without ever leaving a half written one behind.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let name = path.file_name().ok_or_else(|| anyhow!("invalid file name"))?;
    let mut tmp_name = name.to_os_string();
    tmp_name.push(".folio-tmp");
    let tmp = path.with_file_name(tmp_name);
    std::fs::write(&tmp, data)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Parses "1-3, 5, 8-" style page ranges into zero based groups.
pub fn parse_ranges(text: &str, page_count: usize) -> Result<Vec<Vec<usize>>> {
    let mut groups = Vec::new();
    for part in text.split([',', ';']).map(str::trim).filter(|p| !p.is_empty()) {
        let parse = |s: &str, default: usize| -> Result<usize> {
            let s = s.trim();
            if s.is_empty() {
                return Ok(default);
            }
            s.parse().map_err(|_| anyhow!("\"{part}\" is not a page range"))
        };
        let (a, b) = match part.split_once('-') {
            Some((a, b)) => (parse(a, 1)?, parse(b, page_count)?),
            None => {
                let n = parse(part, 0)?;
                (n, n)
            }
        };
        if a == 0 || b == 0 || a > page_count || b > page_count {
            bail!("\"{part}\" is outside pages 1-{page_count}");
        }
        groups.push(if a <= b {
            (a - 1..b).collect()
        } else {
            (b - 1..a).rev().collect()
        });
    }
    if groups.is_empty() {
        bail!("enter at least one page, for example 1-3, 5");
    }
    Ok(groups)
}
