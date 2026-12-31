//! Pictures: placing them on pages, turning them into PDFs, and building
//! signature images.

use crate::document::{Document, PageGeom, Rect};
use crate::fonts;
use crate::pdfium::*;
use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use anyhow::{Context, Result, anyhow, bail};
use image::{ImageDecoder, ImageReader, RgbaImage};
use std::ffi::{c_int, c_ulong, c_void};
use std::io::Cursor;
use std::path::Path;

/// A picture ready to be placed in a PDF. JPEGs are embedded unchanged.
pub struct Picture {
    jpeg: Option<Vec<u8>>,
    rgba: Option<RgbaImage>,
    /// EXIF orientation, 1..=8.
    orientation: u8,
    /// Size as it should appear (after orientation).
    pub width: u32,
    pub height: u32,
}

impl Picture {
    pub fn from_bytes(data: Vec<u8>) -> Result<Self> {
        let reader = ImageReader::new(Cursor::new(&data)).with_guessed_format()?;
        let format = reader.format().context("only PNG, JPG and BMP pictures are supported")?;
        let mut decoder = reader.into_decoder()?;
        let orientation = decoder.orientation().map_or(1, |o| o.to_exif());
        let (mut width, mut height) = decoder.dimensions();
        if orientation >= 5 {
            std::mem::swap(&mut width, &mut height);
        }
        if format == image::ImageFormat::Jpeg {
            drop(decoder);
            Ok(Picture { jpeg: Some(data), rgba: None, orientation, width, height })
        } else {
            let rgba = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
            Ok(Picture { jpeg: None, rgba: Some(rgba), orientation, width, height })
        }
    }

    pub fn from_path(path: &Path) -> Result<Self> {
        Self::from_bytes(std::fs::read(path)?).with_context(|| format!("could not open {}", path.display()))
    }

    pub fn from_rgba(rgba: RgbaImage) -> Self {
        Picture {
            width: rgba.width(),
            height: rgba.height(),
            jpeg: None,
            rgba: Some(rgba),
            orientation: 1,
        }
    }
}

unsafe extern "C" fn read_block(param: *mut c_void, pos: c_ulong, buf: *mut u8, size: c_ulong) -> c_int {
    unsafe {
        let data = &*(param as *const Vec<u8>);
        let (pos, size) = (pos as usize, size as usize);
        if pos.checked_add(size).is_none_or(|end| end > data.len()) {
            return 0;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr().add(pos), buf, size);
    }
    1
}

/// Matrix mapping the stored image onto the view rectangle `r`.
fn image_matrix(geom: &PageGeom, r: Rect, orientation: u8) -> [f64; 6] {
    let (tl, tr, bl, br) = ((r.x0, r.y0), (r.x1, r.y0), (r.x0, r.y1), (r.x1, r.y1));
    // Where the stored bottom-left, bottom-right and top-left corners end up.
    let (a, b, c) = match orientation {
        2 => (br, bl, tr),
        3 => (tr, tl, br),
        4 => (tl, tr, bl),
        5 => (tr, br, tl),
        6 => (tl, bl, tr),
        7 => (bl, tl, br),
        8 => (br, tr, bl),
        _ => (bl, br, tl),
    };
    let p0 = geom.to_pdf(a.0, a.1);
    let p1 = geom.to_pdf(b.0, b.1);
    let p2 = geom.to_pdf(c.0, c.1);
    [
        (p1.0 - p0.0) as f64,
        (p1.1 - p0.1) as f64,
        (p2.0 - p0.0) as f64,
        (p2.1 - p0.1) as f64,
        p0.0 as f64,
        p0.1 as f64,
    ]
}

/// Draws `picture` inside the view rectangle `area` of a page.
pub fn place(doc: &mut Document, page_index: usize, area: Rect, picture: &Picture) -> Result<()> {
    let page = doc.page(page_index)?;
    let m = image_matrix(&page.geom(), area, picture.orientation);
    unsafe {
        let obj = (api().FPDFPageObj_NewImageObj)(doc.raw);
        if obj.is_null() {
            bail!("the picture could not be added");
        }
        let mut pages = [page.raw];
        let ok = if let Some(jpeg) = &picture.jpeg {
            let mut access = FPDF_FILEACCESS {
                file_len: jpeg.len() as c_ulong,
                get_block: read_block,
                param: jpeg as *const Vec<u8> as *mut c_void,
            };
            (api().FPDFImageObj_LoadJpegFileInline)(pages.as_mut_ptr(), 1, obj, &mut access)
        } else {
            let rgba = picture.rgba.as_ref().ok_or_else(|| anyhow!("empty picture"))?;
            let mut bgra = rgba.as_raw().clone();
            bgra.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
            let bitmap = (api().FPDFBitmap_CreateEx)(
                rgba.width() as c_int,
                rgba.height() as c_int,
                FPDFBITMAP_BGRA,
                bgra.as_mut_ptr() as *mut c_void,
                (rgba.width() * 4) as c_int,
            );
            if bitmap.is_null() {
                (api().FPDFPageObj_Destroy)(obj);
                bail!("the picture is too large");
            }
            let ok = (api().FPDFImageObj_SetBitmap)(pages.as_mut_ptr(), 1, obj, bitmap);
            (api().FPDFBitmap_Destroy)(bitmap);
            ok
        };
        if ok == 0 {
            (api().FPDFPageObj_Destroy)(obj);
            bail!("the picture could not be read");
        }
        (api().FPDFPageObj_Transform)(obj, m[0], m[1], m[2], m[3], m[4], m[5]);
        (api().FPDFPage_InsertObject)(page.raw, obj);
    }
    page.generate_content()
}

/// Extracts an image object as it appears on the page (PNG bytes).
pub(crate) fn object_to_png(doc: &Document, page_index: usize, object: usize) -> Option<Vec<u8>> {
    let page = doc.page(page_index).ok()?;
    unsafe {
        let obj = (api().FPDFPage_GetObject)(page.raw, object as c_int);
        if obj.is_null() {
            return None;
        }
        let bmp = (api().FPDFImageObj_GetRenderedBitmap)(doc.raw, page.raw, obj);
        if bmp.is_null() {
            return None;
        }
        let w = (api().FPDFBitmap_GetWidth)(bmp) as usize;
        let h = (api().FPDFBitmap_GetHeight)(bmp) as usize;
        let stride = (api().FPDFBitmap_GetStride)(bmp) as usize;
        let format = (api().FPDFBitmap_GetFormat)(bmp);
        let buf = (api().FPDFBitmap_GetBuffer)(bmp) as *const u8;
        // 1 = gray, 2 = BGR, 3 = BGRx, 4 = BGRA
        let bpp = match format {
            1 => 1,
            2 => 3,
            3 | 4 => 4,
            _ => 0,
        };
        let mut out = None;
        if bpp > 0 && w > 0 && h > 0 && !buf.is_null() {
            let mut img = RgbaImage::new(w as u32, h as u32);
            for y in 0..h {
                let row = std::slice::from_raw_parts(buf.add(y * stride), w * bpp);
                for x in 0..w {
                    let p = &row[x * bpp..x * bpp + bpp];
                    let px = match format {
                        1 => [p[0], p[0], p[0], 255],
                        4 => [p[2], p[1], p[0], p[3]],
                        _ => [p[2], p[1], p[0], 255],
                    };
                    img.put_pixel(x as u32, y as u32, image::Rgba(px));
                }
            }
            let mut png = Vec::new();
            if img.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png).is_ok() {
                out = Some(png);
            }
        }
        (api().FPDFBitmap_Destroy)(bmp);
        out
    }
}

// ----- Pictures to PDF -----------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaperSize {
    /// Each page is exactly the size of its picture.
    FitPicture,
    A4,
    Letter,
}

/// Appends one page per picture.
pub fn append_picture_page(doc: &mut Document, picture: &Picture, paper: PaperSize, margin: f32) -> Result<()> {
    let (iw, ih) = (picture.width as f32, picture.height as f32);
    let landscape = iw > ih;
    let (pw, ph) = match paper {
        PaperSize::FitPicture => {
            // 96 dpi, limited to a sensible page size.
            let s = 0.75f32.min(1440.0 / iw.max(ih));
            (iw * s + 2.0 * margin, ih * s + 2.0 * margin)
        }
        PaperSize::A4 if landscape => (841.89, 595.28),
        PaperSize::A4 => (595.28, 841.89),
        PaperSize::Letter if landscape => (792.0, 612.0),
        PaperSize::Letter => (612.0, 792.0),
    };
    let index = doc.page_count();
    doc.insert_blank_page(index, pw, ph)?;
    let s = ((pw - 2.0 * margin) / iw).min((ph - 2.0 * margin) / ih);
    let (w, h) = (iw * s, ih * s);
    let area = Rect {
        x0: (pw - w) / 2.0,
        y0: (ph - h) / 2.0,
        x1: (pw + w) / 2.0,
        y1: (ph + h) / 2.0,
    };
    place(doc, index, area, picture)
}

pub fn is_picture(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref(),
        Some("png" | "jpg" | "jpeg" | "bmp")
    )
}

/// Combines PDFs and pictures, in order, into one new document.
pub fn merge_files(paths: &[std::path::PathBuf], paper: PaperSize, margin: f32) -> Result<Document> {
    if paths.is_empty() {
        bail!("add at least one file");
    }
    let mut out = Document::new_empty()?;
    for path in paths {
        if is_picture(path) {
            append_picture_page(&mut out, &Picture::from_path(path)?, paper, margin)?;
        } else {
            let src = Document::open_path(path).with_context(|| format!("could not open {}", path.display()))?;
            let at = out.page_count();
            out.insert_document(&src, at)?;
        }
    }
    Ok(out)
}

// ----- Signatures ----------------------------------------------------------

/// Cuts away the empty border around the ink.
fn trim(img: RgbaImage) -> Result<RgbaImage> {
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for (x, y, p) in img.enumerate_pixels() {
        if p.0[3] > 12 {
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
    }
    if x0 > x1 {
        bail!("the signature is empty");
    }
    let (x0, y0) = (x0.saturating_sub(4), y0.saturating_sub(4));
    let (w, h) = ((x1 + 5).min(img.width()) - x0, (y1 + 5).min(img.height()) - y0);
    Ok(image::imageops::crop_imm(&img, x0, y0, w, h).to_image())
}

/// Renders pen strokes (pad coordinates) to a transparent picture.
pub fn signature_from_strokes(strokes: &[Vec<(f32, f32)>], color: [u8; 3]) -> Result<RgbaImage> {
    const SCALE: f32 = 3.0;
    let (mut w, mut h) = (0.0f32, 0.0f32);
    for &(x, y) in strokes.iter().flatten() {
        w = w.max(x);
        h = h.max(y);
    }
    if w <= 0.0 && h <= 0.0 {
        bail!("draw your signature first");
    }
    let radius = 1.4 * SCALE;
    let pad = 8.0 * SCALE;
    let mut img = RgbaImage::new(
        (w * SCALE + 2.0 * pad) as u32,
        (h * SCALE + 2.0 * pad) as u32,
    );
    let at = |p: (f32, f32)| (p.0 * SCALE + pad, p.1 * SCALE + pad);
    for stroke in strokes {
        let mut segments: Vec<_> = stroke.windows(2).map(|s| (at(s[0]), at(s[1]))).collect();
        if stroke.len() == 1 {
            segments.push((at(stroke[0]), at(stroke[0])));
        }
        for (a, b) in segments {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len2 = dx * dx + dy * dy;
            let xs = (a.0.min(b.0) - radius - 1.0).max(0.0) as u32..=((a.0.max(b.0) + radius + 1.0) as u32);
            for x in xs {
                let ys = (a.1.min(b.1) - radius - 1.0).max(0.0) as u32..=((a.1.max(b.1) + radius + 1.0) as u32);
                for y in ys {
                    if x >= img.width() || y >= img.height() {
                        continue;
                    }
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let t = if len2 == 0.0 { 0.0 } else { (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0) };
                    let d = (px - a.0 - t * dx).hypot(py - a.1 - t * dy);
                    let alpha = ((radius + 0.5 - d).clamp(0.0, 1.0) * 255.0) as u8;
                    let p = img.get_pixel_mut(x, y);
                    if alpha > p.0[3] {
                        *p = image::Rgba([color[0], color[1], color[2], alpha]);
                    }
                }
            }
        }
    }
    trim(img)
}

/// Handwriting style fonts that ship with Windows or Office.
pub const SCRIPT_FONTS: [(&str, &str); 5] = [
    ("Segoe Script", "segoesc.ttf"),
    ("Ink Free", "Inkfree.ttf"),
    ("Lucida Handwriting", "LHANDW.TTF"),
    ("Brush Script", "BRUSHSCI.TTF"),
    ("Classic italic", "timesi.ttf"),
];

pub fn script_fonts() -> Vec<(&'static str, Vec<u8>)> {
    let mut found: Vec<(&str, Vec<u8>)> = SCRIPT_FONTS
        .iter()
        .filter_map(|&(name, file)| fonts::read_system_font(file).map(|d| (name, d)))
        .collect();
    if found.is_empty()
        && let Some(d) = fonts::read_system_font("LiberationSerif-Italic.ttf")
    {
        found.push(("Classic italic", d));
    }
    found
}

/// Renders a typed name in the given font.
pub fn signature_from_text(text: &str, font_data: &[u8], color: [u8; 3]) -> Result<RgbaImage> {
    let text = text.trim();
    if text.is_empty() {
        bail!("type your name first");
    }
    let font = FontRef::try_from_slice(font_data).map_err(|_| anyhow!("that font could not be read"))?;
    let scaled = font.as_scaled(PxScale::from(160.0));
    let mut glyphs = Vec::new();
    let mut x = 80.0;
    let mut last = None;
    for c in text.chars().take(80) {
        let mut g = scaled.scaled_glyph(c);
        if let Some(prev) = last {
            x += scaled.kern(prev, g.id);
        }
        g.position = point(x, 80.0 + scaled.ascent());
        x += scaled.h_advance(g.id);
        last = Some(g.id);
        glyphs.push(g);
    }
    let mut img = RgbaImage::new((x + 80.0) as u32, (scaled.height() + 160.0) as u32);
    for glyph in glyphs {
        let Some(outline) = font.outline_glyph(glyph) else { continue };
        let b = outline.px_bounds();
        outline.draw(|gx, gy, cov| {
            let (px, py) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
            if px >= 0 && py >= 0 && (px as u32) < img.width() && (py as u32) < img.height() {
                let p = img.get_pixel_mut(px as u32, py as u32);
                let alpha = (cov.clamp(0.0, 1.0) * 255.0) as u8;
                if alpha > p.0[3] {
                    *p = image::Rgba([color[0], color[1], color[2], alpha]);
                }
            }
        });
    }
    trim(img)
}

/// Loads a photo or scan of a signature, making the paper transparent.
pub fn signature_from_picture(path: &Path, remove_paper: bool) -> Result<RgbaImage> {
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut img = image::DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    if img.width().max(img.height()) > 1600 {
        img = img.resize(1600, 1600, image::imageops::FilterType::Triangle);
    }
    let mut img = img.into_rgba8();
    if remove_paper {
        // The paper is taken to be the typical (bright) brightness.
        let luma = |p: &image::Rgba<u8>| (p.0[0] as u32 * 30 + p.0[1] as u32 * 59 + p.0[2] as u32 * 11) / 100;
        let mut values: Vec<u32> = img.pixels().step_by(7).map(luma).collect();
        values.sort_unstable();
        let paper = values[values.len() * 3 / 4].clamp(90, 255) as f32;
        for p in img.pixels_mut() {
            let t = (paper * 0.88 - luma(p) as f32) / (paper * 0.25);
            p.0[3] = (t.clamp(0.0, 1.0) * p.0[3] as f32) as u8;
        }
    }
    trim(img)
}

/// Adds a signature centred on a view point, `width` points wide, and returns
/// where it went.
pub fn place_signature(
    doc: &mut Document,
    page_index: usize,
    centre: (f32, f32),
    width: f32,
    signature: &RgbaImage,
) -> Result<Rect> {
    let height = width * signature.height() as f32 / signature.width().max(1) as f32;
    let area = Rect {
        x0: centre.0 - width / 2.0,
        y0: centre.1 - height / 2.0,
        x1: centre.0 + width / 2.0,
        y1: centre.1 + height / 2.0,
    };
    place(doc, page_index, area, &Picture::from_rgba(signature.clone()))?;
    Ok(area)
}
