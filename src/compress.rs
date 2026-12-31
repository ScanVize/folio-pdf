//! Makes PDFs smaller: recompresses large pictures, removes unused data and
//! packs the file structure.

use anyhow::{Context, Result, bail};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GrayImage, RgbImage};
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Light,
    Balanced,
    Strong,
}

impl Level {
    /// (longest picture side in pixels, JPEG quality)
    fn settings(self) -> (u32, u8) {
        match self {
            Level::Light => (2600, 85),
            Level::Balanced => (1800, 72),
            Level::Strong => (1200, 55),
        }
    }
}

fn resolve<'a>(doc: &'a Document, obj: &'a Object) -> &'a Object {
    doc.dereference(obj).map_or(obj, |(_, o)| o)
}

fn name_of<'a>(doc: &'a Document, dict: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    match resolve(doc, dict.get(key).ok()?) {
        Object::Name(n) => Some(n),
        Object::Array(a) if a.len() == 1 => resolve(doc, &a[0]).as_name().ok(),
        _ => None,
    }
}

/// Number of colour channels for the colour spaces that are safe to re-encode.
fn channels(doc: &Document, dict: &Dictionary) -> Option<u8> {
    match resolve(doc, dict.get(b"ColorSpace").ok()?) {
        Object::Name(n) if n == b"DeviceRGB" => Some(3),
        Object::Name(n) if n == b"DeviceGray" => Some(1),
        Object::Array(a) if a.len() == 2 && resolve(doc, &a[0]).as_name().ok() == Some(b"ICCBased") => {
            let profile = resolve(doc, &a[1]).as_stream().ok()?;
            match resolve(doc, profile.dict.get(b"N").ok()?).as_i64().ok()? {
                3 => Some(3),
                1 => Some(1),
                _ => None,
            }
        }
        _ => None,
    }
}

/// A smaller JPEG version of one image, if it is safe and worthwhile.
fn recompress(doc: &Document, id: ObjectId, max_side: u32, quality: u8) -> Option<(Vec<u8>, u32, u32)> {
    let stream = doc.get_object(id).ok()?.as_stream().ok()?;
    let dict = &stream.dict;
    if stream.content.len() < 24 * 1024
        || dict.get(b"ImageMask").and_then(Object::as_bool).unwrap_or(false)
        || dict.has(b"Decode")
        || dict.has(b"Mask")
    {
        return None;
    }
    let int = |k: &[u8]| resolve(doc, dict.get(k).ok()?).as_i64().ok();
    let (w, h) = (u32::try_from(int(b"Width")?).ok()?, u32::try_from(int(b"Height")?).ok()?);
    if int(b"BitsPerComponent")? != 8 || w == 0 || h == 0 || (w as u64) * (h as u64) > 120_000_000 {
        return None;
    }
    let comps = channels(doc, dict)?;
    let filter = if dict.has(b"Filter") { Some(name_of(doc, dict, b"Filter")?) } else { None };
    let img = match filter {
        Some(b"DCTDecode") => {
            let img = image::load_from_memory_with_format(&stream.content, image::ImageFormat::Jpeg).ok()?;
            match (comps, img.color()) {
                (1, image::ColorType::L8) | (3, image::ColorType::Rgb8) => img,
                _ => return None,
            }
        }
        Some(b"FlateDecode") | None => {
            let data = if filter.is_some() { stream.decompressed_content().ok()? } else { stream.content.clone() };
            if data.len() != w as usize * h as usize * comps as usize {
                return None;
            }
            if comps == 1 {
                DynamicImage::ImageLuma8(GrayImage::from_raw(w, h, data)?)
            } else {
                DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, data)?)
            }
        }
        _ => return None,
    };
    let img = if w.max(h) > max_side {
        img.resize(max_side, max_side, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let mut out = Vec::new();
    img.write_with_encoder(JpegEncoder::new_with_quality(&mut out, quality)).ok()?;
    (out.len() < stream.content.len() * 9 / 10).then(|| (out, img.width(), img.height()))
}

/// `input` must not be password protected.
pub fn compress(input: &[u8], level: Level) -> Result<Vec<u8>> {
    let mut doc = Document::load_mem(input).context("this PDF could not be analysed for compression")?;
    if doc.is_encrypted() {
        bail!("remove the password before compressing");
    }
    let pages = doc.get_pages().len();
    let (max_side, quality) = level.settings();

    let mut images = Vec::new();
    let mut masks = HashSet::new();
    for (&id, object) in &doc.objects {
        let Ok(stream) = object.as_stream() else { continue };
        if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Image") {
            continue;
        }
        if let Ok(mask) = stream.dict.get(b"SMask").and_then(Object::as_reference) {
            masks.insert(mask);
        }
        images.push(id);
    }
    for id in images {
        if masks.contains(&id) {
            continue;
        }
        if let Some((data, w, h)) = recompress(&doc, id, max_side, quality)
            && let Ok(stream) = doc.get_object_mut(id).and_then(Object::as_stream_mut)
        {
            stream.set_content(data);
            stream.dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
            stream.dict.remove(b"DecodeParms");
            stream.dict.set("Width", w as i64);
            stream.dict.set("Height", h as i64);
        }
    }
    doc.prune_objects();
    doc.compress();
    let mut out = Vec::new();
    doc.save_modern(&mut out)?;
    if Document::load_mem(&out)?.get_pages().len() != pages {
        bail!("compression was cancelled because the result did not match the original");
    }
    Ok(out)
}
