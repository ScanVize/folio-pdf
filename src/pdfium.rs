//! Minimal, direct bindings to PDFium (the PDF engine used by Chrome).
//! Only the functions Folio needs are loaded. PDFium is not thread safe:
//! all calls must be serialised by the caller.

#![allow(non_snake_case, non_camel_case_types)]

use anyhow::{Context, Result};
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub type FPDF_DOCUMENT = *mut c_void;
pub type FPDF_PAGE = *mut c_void;
pub type FPDF_PAGEOBJECT = *mut c_void;
pub type FPDF_TEXTPAGE = *mut c_void;
pub type FPDF_FONT = *mut c_void;
pub type FPDF_BITMAP = *mut c_void;
pub type FPDF_ANNOTATION = *mut c_void;
pub type FPDF_SCHHANDLE = *mut c_void;
pub type FPDF_BOOL = c_int;

pub const FPDF_ERR_PASSWORD: c_ulong = 4;
pub const FPDF_NO_INCREMENTAL: c_ulong = 2;
pub const FPDF_REMOVE_SECURITY: c_ulong = 3;
pub const FPDF_ANNOT: c_int = 0x01;
pub const FPDF_REVERSE_BYTE_ORDER: c_int = 0x10;
pub const FPDFBITMAP_BGRA: c_int = 4;
pub const PAGEOBJ_TEXT: c_int = 1;
pub const PAGEOBJ_PATH: c_int = 2;
pub const PAGEOBJ_IMAGE: c_int = 3;
pub const PAGEOBJ_FORM: c_int = 5;
pub const ANNOT_HIGHLIGHT: c_int = 9;
pub const ANNOT_UNDERLINE: c_int = 10;
pub const ANNOT_STRIKEOUT: c_int = 12;
pub const ANNOT_LINK: c_int = 2;
pub const ANNOT_POPUP: c_int = 16;
pub const ANNOT_WIDGET: c_int = 20;
pub const FONT_TRUETYPE: c_int = 2;

#[repr(C)]
pub struct FS_RECTF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FS_MATRIX {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct FS_QUADPOINTSF {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
    pub x3: f32,
    pub y3: f32,
    pub x4: f32,
    pub y4: f32,
}

#[repr(C)]
pub struct FPDF_LIBRARY_CONFIG {
    pub version: c_int,
    pub user_font_paths: *const *const c_char,
    pub isolate: *mut c_void,
    pub v8_embedder_slot: c_uint,
}

#[repr(C)]
pub struct FPDF_FILEWRITE {
    pub version: c_int,
    pub write_block: unsafe extern "C" fn(*mut FPDF_FILEWRITE, *const c_void, c_ulong) -> c_int,
}

#[repr(C)]
pub struct FPDF_FILEACCESS {
    pub file_len: c_ulong,
    pub get_block: unsafe extern "C" fn(*mut c_void, c_ulong, *mut u8, c_ulong) -> c_int,
    pub param: *mut c_void,
}

macro_rules! pdfium_api {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        pub struct Api {
            $(pub $name: unsafe extern "C" fn($($arg),*) $(-> $ret)?,)*
            _lib: libloading::Library,
        }

        impl Api {
            fn load(path: &Path) -> Result<Self> {
                unsafe {
                    let lib = libloading::Library::new(path)
                        .with_context(|| format!("could not load {}", path.display()))?;
                    $(let $name = *lib
                        .get::<unsafe extern "C" fn($($arg),*) $(-> $ret)?>(
                            concat!(stringify!($name), "\0").as_bytes(),
                        )
                        .with_context(|| format!("PDFium is missing {}", stringify!($name)))?;)*
                    Ok(Api { $($name,)* _lib: lib })
                }
            }
        }
    };
}

pdfium_api! {
    FPDF_InitLibraryWithConfig(*const FPDF_LIBRARY_CONFIG);
    FPDF_GetLastError() -> c_ulong;
    FPDF_LoadMemDocument64(*const c_void, usize, *const c_char) -> FPDF_DOCUMENT;
    FPDF_CloseDocument(FPDF_DOCUMENT);
    FPDF_CreateNewDocument() -> FPDF_DOCUMENT;
    FPDF_GetPageCount(FPDF_DOCUMENT) -> c_int;
    FPDF_LoadPage(FPDF_DOCUMENT, c_int) -> FPDF_PAGE;
    FPDF_ClosePage(FPDF_PAGE);
    FPDF_GetPageBoundingBox(FPDF_PAGE, *mut FS_RECTF) -> FPDF_BOOL;
    FPDF_SaveAsCopy(FPDF_DOCUMENT, *mut FPDF_FILEWRITE, c_ulong) -> FPDF_BOOL;
    FPDF_ImportPagesByIndex(FPDF_DOCUMENT, FPDF_DOCUMENT, *const c_int, c_ulong, c_int) -> FPDF_BOOL;
    FPDF_CopyViewerPreferences(FPDF_DOCUMENT, FPDF_DOCUMENT) -> FPDF_BOOL;
    FPDF_MovePages(FPDF_DOCUMENT, *const c_int, c_ulong, c_int) -> FPDF_BOOL;
    FPDF_RenderPageBitmap(FPDF_BITMAP, FPDF_PAGE, c_int, c_int, c_int, c_int, c_int, c_int);

    FPDFBitmap_CreateEx(c_int, c_int, c_int, *mut c_void, c_int) -> FPDF_BITMAP;
    FPDFBitmap_FillRect(FPDF_BITMAP, c_int, c_int, c_int, c_int, c_ulong) -> FPDF_BOOL;
    FPDFBitmap_GetBuffer(FPDF_BITMAP) -> *mut c_void;
    FPDFBitmap_GetStride(FPDF_BITMAP) -> c_int;
    FPDFBitmap_GetWidth(FPDF_BITMAP) -> c_int;
    FPDFBitmap_GetHeight(FPDF_BITMAP) -> c_int;
    FPDFBitmap_GetFormat(FPDF_BITMAP) -> c_int;
    FPDFBitmap_Destroy(FPDF_BITMAP);

    FPDFPage_New(FPDF_DOCUMENT, c_int, f64, f64) -> FPDF_PAGE;
    FPDFPage_Delete(FPDF_DOCUMENT, c_int);
    FPDFPage_GetRotation(FPDF_PAGE) -> c_int;
    FPDFPage_SetRotation(FPDF_PAGE, c_int);
    FPDFPage_SetCropBox(FPDF_PAGE, f32, f32, f32, f32);
    FPDFPage_CountObjects(FPDF_PAGE) -> c_int;
    FPDFPage_GetObject(FPDF_PAGE, c_int) -> FPDF_PAGEOBJECT;
    FPDFPage_InsertObject(FPDF_PAGE, FPDF_PAGEOBJECT) -> FPDF_BOOL;
    FPDFPage_InsertObjectAtIndex(FPDF_PAGE, FPDF_PAGEOBJECT, usize) -> FPDF_BOOL;
    FPDFPage_RemoveObject(FPDF_PAGE, FPDF_PAGEOBJECT) -> FPDF_BOOL;
    FPDFPage_GenerateContent(FPDF_PAGE) -> FPDF_BOOL;

    FPDFPageObj_GetType(FPDF_PAGEOBJECT) -> c_int;
    FPDFPageObj_Destroy(FPDF_PAGEOBJECT);
    FPDFPageObj_GetRotatedBounds(FPDF_PAGEOBJECT, *mut FS_QUADPOINTSF) -> FPDF_BOOL;
    FPDFPageObj_GetBounds(FPDF_PAGEOBJECT, *mut f32, *mut f32, *mut f32, *mut f32) -> FPDF_BOOL;
    FPDFPageObj_GetMatrix(FPDF_PAGEOBJECT, *mut FS_MATRIX) -> FPDF_BOOL;
    FPDFPageObj_SetMatrix(FPDF_PAGEOBJECT, *const FS_MATRIX) -> FPDF_BOOL;
    FPDFPageObj_Transform(FPDF_PAGEOBJECT, f64, f64, f64, f64, f64, f64);
    FPDFPageObj_TransformClipPath(FPDF_PAGEOBJECT, f64, f64, f64, f64, f64, f64);
    FPDFPageObj_GetFillColor(FPDF_PAGEOBJECT, *mut c_uint, *mut c_uint, *mut c_uint, *mut c_uint) -> FPDF_BOOL;
    FPDFPageObj_SetFillColor(FPDF_PAGEOBJECT, c_uint, c_uint, c_uint, c_uint) -> FPDF_BOOL;
    FPDFPageObj_SetStrokeColor(FPDF_PAGEOBJECT, c_uint, c_uint, c_uint, c_uint) -> FPDF_BOOL;
    FPDFPageObj_SetStrokeWidth(FPDF_PAGEOBJECT, f32) -> FPDF_BOOL;
    FPDFPageObj_SetLineJoin(FPDF_PAGEOBJECT, c_int) -> FPDF_BOOL;
    FPDFPageObj_SetLineCap(FPDF_PAGEOBJECT, c_int) -> FPDF_BOOL;
    FPDFPageObj_CreateNewPath(f32, f32) -> FPDF_PAGEOBJECT;
    FPDFPageObj_CreateTextObj(FPDF_DOCUMENT, FPDF_FONT, f32) -> FPDF_PAGEOBJECT;
    FPDFPageObj_NewImageObj(FPDF_DOCUMENT) -> FPDF_PAGEOBJECT;
    FPDFPath_LineTo(FPDF_PAGEOBJECT, f32, f32) -> FPDF_BOOL;
    FPDFPath_SetDrawMode(FPDF_PAGEOBJECT, c_int, FPDF_BOOL) -> FPDF_BOOL;

    FPDFImageObj_LoadJpegFileInline(*mut FPDF_PAGE, c_int, FPDF_PAGEOBJECT, *mut FPDF_FILEACCESS) -> FPDF_BOOL;
    FPDFImageObj_SetBitmap(*mut FPDF_PAGE, c_int, FPDF_PAGEOBJECT, FPDF_BITMAP) -> FPDF_BOOL;
    FPDFImageObj_GetRenderedBitmap(FPDF_DOCUMENT, FPDF_PAGE, FPDF_PAGEOBJECT) -> FPDF_BITMAP;

    FPDFTextObj_GetText(FPDF_PAGEOBJECT, FPDF_TEXTPAGE, *mut u16, c_ulong) -> c_ulong;
    FPDFTextObj_GetFontSize(FPDF_PAGEOBJECT, *mut f32) -> FPDF_BOOL;
    FPDFTextObj_GetFont(FPDF_PAGEOBJECT) -> FPDF_FONT;
    FPDFTextObj_GetTextRenderMode(FPDF_PAGEOBJECT) -> c_int;
    FPDFText_SetText(FPDF_PAGEOBJECT, *const u16) -> FPDF_BOOL;
    FPDFText_LoadFont(FPDF_DOCUMENT, *const u8, u32, c_int, FPDF_BOOL) -> FPDF_FONT;
    FPDFText_LoadStandardFont(FPDF_DOCUMENT, *const c_char) -> FPDF_FONT;
    FPDFFont_Close(FPDF_FONT);
    FPDFFont_GetBaseFontName(FPDF_FONT, *mut c_char, usize) -> usize;

    FPDFText_LoadPage(FPDF_PAGE) -> FPDF_TEXTPAGE;
    FPDFText_ClosePage(FPDF_TEXTPAGE);
    FPDFText_CountChars(FPDF_TEXTPAGE) -> c_int;
    FPDFText_GetText(FPDF_TEXTPAGE, c_int, c_int, *mut u16) -> c_int;
    FPDFText_GetCharBox(FPDF_TEXTPAGE, c_int, *mut f64, *mut f64, *mut f64, *mut f64) -> FPDF_BOOL;
    FPDFText_GetCharIndexAtPos(FPDF_TEXTPAGE, f64, f64, f64, f64) -> c_int;
    FPDFText_CountRects(FPDF_TEXTPAGE, c_int, c_int) -> c_int;
    FPDFText_GetRect(FPDF_TEXTPAGE, c_int, *mut f64, *mut f64, *mut f64, *mut f64) -> FPDF_BOOL;
    FPDFText_FindStart(FPDF_TEXTPAGE, *const u16, c_ulong, c_int) -> FPDF_SCHHANDLE;
    FPDFText_FindNext(FPDF_SCHHANDLE) -> FPDF_BOOL;
    FPDFText_GetSchResultIndex(FPDF_SCHHANDLE) -> c_int;
    FPDFText_GetSchCount(FPDF_SCHHANDLE) -> c_int;
    FPDFText_FindClose(FPDF_SCHHANDLE);

    FPDFPage_CreateAnnot(FPDF_PAGE, c_int) -> FPDF_ANNOTATION;
    FPDFPage_GetAnnotCount(FPDF_PAGE) -> c_int;
    FPDFPage_GetAnnot(FPDF_PAGE, c_int) -> FPDF_ANNOTATION;
    FPDFPage_CloseAnnot(FPDF_ANNOTATION);
    FPDFPage_RemoveAnnot(FPDF_PAGE, c_int) -> FPDF_BOOL;
    FPDFAnnot_GetSubtype(FPDF_ANNOTATION) -> c_int;
    FPDFAnnot_GetRect(FPDF_ANNOTATION, *mut FS_RECTF) -> FPDF_BOOL;
    FPDFAnnot_SetRect(FPDF_ANNOTATION, *const FS_RECTF) -> FPDF_BOOL;
    FPDFAnnot_SetColor(FPDF_ANNOTATION, c_int, c_uint, c_uint, c_uint, c_uint) -> FPDF_BOOL;
    FPDFAnnot_SetFlags(FPDF_ANNOTATION, c_int) -> FPDF_BOOL;
    FPDFAnnot_AppendAttachmentPoints(FPDF_ANNOTATION, *const FS_QUADPOINTSF) -> FPDF_BOOL;
}

static API: OnceLock<Api> = OnceLock::new();

pub fn library_name() -> &'static str {
    if cfg!(windows) {
        "pdfium.dll"
    } else if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else {
        "libpdfium.so"
    }
}

/// Writes the built-in copy of PDFium to the user's local app data, once, so
/// that Folio.exe works on its own, even when it is run from inside a zip file.
#[cfg(embed_pdfium)]
fn library_path() -> Result<PathBuf> {
    const DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pdfium.dll"));
    if let Some(path) = std::env::var_os("FOLIO_PDFIUM") {
        return Ok(path.into());
    }
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    // One folder per engine build, so an update never overwrites a DLL that is in use.
    let dir = base.join("FolioPDF").join(format!("pdfium-{}", DLL.len()));
    let path = dir.join(library_name());
    let intact = || std::fs::read(&path).is_ok_and(|found| found == DLL);
    if intact() {
        return Ok(path);
    }
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let partial = dir.join(format!("{}.tmp", std::process::id()));
    let written = std::fs::write(&partial, DLL).and_then(|()| std::fs::rename(&partial, &path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&partial);
        // A second Folio starting at the same moment may have written it first.
        if !intact() {
            return Err(e).with_context(|| format!("could not write {}", path.display()));
        }
    }
    Ok(path)
}

/// `FOLIO_PDFIUM`, or the library next to the executable.
#[cfg(not(embed_pdfium))]
fn library_path() -> Result<PathBuf> {
    let beside = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(library_name())));
    std::env::var_os("FOLIO_PDFIUM")
        .map(PathBuf::from)
        .into_iter()
        .chain(beside)
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow::anyhow!("{} was not found next to Folio", library_name()))
}

/// Loads PDFium.
pub fn init() -> Result<()> {
    if API.get().is_some() {
        return Ok(());
    }
    let path = library_path()?;
    let api = Api::load(&path)?;
    API.get_or_init(|| {
        let config = FPDF_LIBRARY_CONFIG {
            version: 2,
            user_font_paths: std::ptr::null(),
            isolate: std::ptr::null_mut(),
            v8_embedder_slot: 0,
        };
        unsafe { (api.FPDF_InitLibraryWithConfig)(&config) };
        api
    });
    Ok(())
}

pub fn api() -> &'static Api {
    API.get().expect("pdfium::init() must be called first")
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
