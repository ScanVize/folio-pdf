//! Finding and changing the things on a page: text, images, shapes and
//! markup annotations.

use crate::document::{Document, Page, PageGeom, Rect};
use crate::fonts::{self, FontChoice};
use crate::pdfium::*;
use anyhow::{Result, anyhow, bail};
use std::collections::HashSet;
use std::ffi::{CString, c_char, c_int, c_uint};

pub type Color = [u8; 3];

/// A run of text that sits on one baseline and shares one style.
#[derive(Clone, Debug)]
pub struct TextLine {
    /// Page object indices, left to right.
    pub objects: Vec<usize>,
    pub text: String,
    pub bounds: Rect,
    pub font_name: String,
    /// Effective size in points.
    pub size: f32,
    pub color: Color,
    /// True for the hidden text layer of scanned pages.
    pub invisible: bool,
    /// Baseline position and extent in the line's own rotated frame.
    angle: (f32, f32),
    pub(crate) u0: f32,
    pub(crate) u1: f32,
    pub(crate) v: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectKind {
    Image,
    Shape,
    Group,
}

#[derive(Clone, Debug)]
pub struct ObjectItem {
    pub index: usize,
    pub kind: ObjectKind,
    pub bounds: Rect,
}

#[derive(Clone, Debug)]
pub struct AnnotItem {
    pub index: usize,
    pub subtype: c_int,
    pub bounds: Rect,
}

#[derive(Default, Clone, Debug)]
pub struct PageContent {
    pub lines: Vec<TextLine>,
    pub objects: Vec<ObjectItem>,
    pub annots: Vec<AnnotItem>,
}

struct TextPage(FPDF_TEXTPAGE);

impl TextPage {
    fn load(page: &Page) -> Result<Self> {
        let tp = unsafe { (api().FPDFText_LoadPage)(page.raw) };
        if tp.is_null() {
            bail!("the text on this page could not be read");
        }
        Ok(TextPage(tp))
    }

    fn object_text(&self, obj: FPDF_PAGEOBJECT) -> String {
        unsafe {
            let bytes = (api().FPDFTextObj_GetText)(obj, self.0, std::ptr::null_mut(), 0) as usize;
            if bytes < 2 {
                return String::new();
            }
            let mut buf = vec![0u16; bytes / 2];
            (api().FPDFTextObj_GetText)(obj, self.0, buf.as_mut_ptr(), bytes as _);
            while buf.last() == Some(&0) {
                buf.pop();
            }
            String::from_utf16_lossy(&buf).replace(['\r', '\n'], "")
        }
    }

    fn text(&self, start: c_int, count: c_int) -> String {
        if count <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; count as usize * 2 + 1];
        let n = unsafe { (api().FPDFText_GetText)(self.0, start, count, buf.as_mut_ptr()) };
        buf.truncate((n.max(1) - 1) as usize);
        String::from_utf16_lossy(&buf)
    }

    /// Rectangles (PDF space: left, bottom, right, top) covering characters.
    fn rects(&self, start: c_int, count: c_int) -> Vec<(f32, f32, f32, f32)> {
        let n = unsafe { (api().FPDFText_CountRects)(self.0, start, count) };
        (0..n)
            .filter_map(|i| {
                let (mut l, mut t, mut r, mut b) = (0.0, 0.0, 0.0, 0.0);
                let ok = unsafe { (api().FPDFText_GetRect)(self.0, i, &mut l, &mut t, &mut r, &mut b) };
                (ok != 0).then_some((l as f32, b as f32, r as f32, t as f32))
            })
            .collect()
    }
}

impl Drop for TextPage {
    fn drop(&mut self) {
        unsafe { (api().FPDFText_ClosePage)(self.0) };
    }
}

fn object_count(page: &Page) -> usize {
    unsafe { (api().FPDFPage_CountObjects)(page.raw) }.max(0) as usize
}

fn object_at(page: &Page, index: usize) -> Result<FPDF_PAGEOBJECT> {
    let obj = unsafe { (api().FPDFPage_GetObject)(page.raw, index as c_int) };
    if obj.is_null() {
        bail!("that item no longer exists");
    }
    Ok(obj)
}

fn objects_at(page: &Page, indices: &[usize]) -> Result<Vec<FPDF_PAGEOBJECT>> {
    indices.iter().map(|&i| object_at(page, i)).collect()
}

fn matrix(obj: FPDF_PAGEOBJECT) -> FS_MATRIX {
    let mut m = FS_MATRIX { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };
    unsafe { (api().FPDFPageObj_GetMatrix)(obj, &mut m) };
    m
}

fn bounds(obj: FPDF_PAGEOBJECT) -> Option<(f32, f32, f32, f32)> {
    let (mut l, mut b, mut r, mut t) = (0.0, 0.0, 0.0, 0.0);
    let ok = unsafe { (api().FPDFPageObj_GetBounds)(obj, &mut l, &mut b, &mut r, &mut t) };
    (ok != 0).then_some((l, b, r, t))
}

fn fill_color(obj: FPDF_PAGEOBJECT) -> Color {
    let (mut r, mut g, mut b, mut a): (c_uint, c_uint, c_uint, c_uint) = (0, 0, 0, 255);
    unsafe { (api().FPDFPageObj_GetFillColor)(obj, &mut r, &mut g, &mut b, &mut a) };
    [r as u8, g as u8, b as u8]
}

fn set_fill(obj: FPDF_PAGEOBJECT, c: Color) {
    unsafe { (api().FPDFPageObj_SetFillColor)(obj, c[0] as _, c[1] as _, c[2] as _, 255) };
}

fn font_size(obj: FPDF_PAGEOBJECT) -> f32 {
    let mut s = 12.0;
    unsafe { (api().FPDFTextObj_GetFontSize)(obj, &mut s) };
    s
}

fn font_name(obj: FPDF_PAGEOBJECT) -> String {
    unsafe {
        let font = (api().FPDFTextObj_GetFont)(obj);
        if font.is_null() {
            return String::new();
        }
        let mut buf = vec![0 as c_char; 256];
        let n = (api().FPDFFont_GetBaseFontName)(font, buf.as_mut_ptr(), buf.len());
        let bytes: Vec<u8> = buf.iter().take(n.min(256)).map(|&c| c as u8).take_while(|&c| c != 0).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

struct Run {
    index: usize,
    text: String,
    bounds: (f32, f32, f32, f32),
    font: String,
    size: f32,
    color: Color,
    invisible: bool,
    angle: (f32, f32),
    u0: f32,
    u1: f32,
    v: f32,
}

fn read_runs(page: &Page) -> Result<Vec<Run>> {
    let tp = TextPage::load(page)?;
    let mut runs = Vec::new();
    for index in 0..object_count(page) {
        let obj = object_at(page, index)?;
        if unsafe { (api().FPDFPageObj_GetType)(obj) } != PAGEOBJ_TEXT {
            continue;
        }
        let text = tp.object_text(obj);
        let Some(b) = bounds(obj) else { continue };
        if text.is_empty() {
            continue;
        }
        let m = matrix(obj);
        let len = m.a.hypot(m.b).max(1e-6);
        let angle = (m.a / len, m.b / len);
        let along = |x: f32, y: f32| x * angle.0 + y * angle.1;
        let mut q = FS_QUADPOINTSF::default();
        let (u0, u1) = if unsafe { (api().FPDFPageObj_GetRotatedBounds)(obj, &mut q) } != 0 {
            let us = [along(q.x1, q.y1), along(q.x2, q.y2), along(q.x3, q.y3), along(q.x4, q.y4)];
            (us.iter().copied().fold(f32::MAX, f32::min), us.iter().copied().fold(f32::MIN, f32::max))
        } else {
            (along(b.0, b.1), along(b.2, b.3))
        };
        let scale = m.c.hypot(m.d).max(1e-6);
        runs.push(Run {
            index,
            text,
            bounds: b,
            font: font_name(obj),
            size: font_size(obj) * scale,
            color: fill_color(obj),
            invisible: unsafe { (api().FPDFTextObj_GetTextRenderMode)(obj) } == 3,
            angle,
            u0,
            u1,
            v: -m.e * angle.1 + m.f * angle.0,
        });
    }
    Ok(runs)
}

fn same_style(a: &Run, b: &Run) -> bool {
    a.font == b.font
        && (a.size - b.size).abs() < 0.3
        && a.color == b.color
        && a.invisible == b.invisible
        && (a.angle.0 - b.angle.0).abs() < 0.01
        && (a.angle.1 - b.angle.1).abs() < 0.01
}

fn group_lines(mut runs: Vec<Run>, geom: &PageGeom) -> Vec<TextLine> {
    // Top to bottom, then left to right.
    runs.sort_by(|a, b| b.v.total_cmp(&a.v).then(a.u0.total_cmp(&b.u0)));
    let mut rows: Vec<Vec<Run>> = Vec::new();
    for run in runs {
        match rows.last_mut() {
            Some(row) if (row[0].v - run.v).abs() < row[0].size.max(run.size) * 0.25 => row.push(run),
            _ => rows.push(vec![run]),
        }
    }
    let mut lines: Vec<TextLine> = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.u0.total_cmp(&b.u0));
        let mut previous: Option<Run> = None;
        for run in row {
            let joins = previous.as_ref().is_some_and(|p| {
                let gap = run.u0 - p.u1;
                same_style(p, &run) && gap < p.size * 1.0 && gap > -p.size * 0.6
            });
            let r = geom.rect_to_view(run.bounds.0, run.bounds.1, run.bounds.2, run.bounds.3);
            if joins {
                let p = previous.as_ref().unwrap();
                let line = lines.last_mut().unwrap();
                if run.u0 - p.u1 > p.size * 0.16 && !line.text.ends_with(' ') && !run.text.starts_with(' ') {
                    line.text.push(' ');
                }
                line.text.push_str(&run.text);
                line.objects.push(run.index);
                line.bounds = line.bounds.union(&r);
                line.u1 = line.u1.max(run.u1);
            } else {
                lines.push(TextLine {
                    objects: vec![run.index],
                    text: run.text.clone(),
                    bounds: r,
                    font_name: run.font.clone(),
                    size: run.size,
                    color: run.color,
                    invisible: run.invisible,
                    angle: run.angle,
                    u0: run.u0,
                    u1: run.u1,
                    v: run.v,
                });
            }
            previous = Some(run);
        }
    }
    lines.retain(|l| !l.text.trim().is_empty());
    lines
}

pub fn page_content(doc: &Document, page_index: usize) -> Result<PageContent> {
    let page = doc.page(page_index)?;
    let geom = page.geom();
    let lines = group_lines(read_runs(&page)?, &geom);
    let mut objects = Vec::new();
    for index in 0..object_count(&page) {
        let obj = object_at(&page, index)?;
        let kind = match unsafe { (api().FPDFPageObj_GetType)(obj) } {
            PAGEOBJ_IMAGE => ObjectKind::Image,
            PAGEOBJ_PATH => ObjectKind::Shape,
            PAGEOBJ_FORM => ObjectKind::Group,
            _ => continue,
        };
        if let Some((l, b, r, t)) = bounds(obj) {
            objects.push(ObjectItem { index, kind, bounds: geom.rect_to_view(l, b, r, t) });
        }
    }
    let mut annots = Vec::new();
    let count = unsafe { (api().FPDFPage_GetAnnotCount)(page.raw) };
    for i in 0..count {
        unsafe {
            let a = (api().FPDFPage_GetAnnot)(page.raw, i);
            if a.is_null() {
                continue;
            }
            let subtype = (api().FPDFAnnot_GetSubtype)(a);
            let mut r = FS_RECTF { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 };
            if (api().FPDFAnnot_GetRect)(a, &mut r) != 0 && ![ANNOT_LINK, ANNOT_POPUP, ANNOT_WIDGET].contains(&subtype)
            {
                annots.push(AnnotItem {
                    index: i as usize,
                    subtype,
                    bounds: geom.rect_to_view(r.left, r.bottom, r.right, r.top),
                });
            }
            (api().FPDFPage_CloseAnnot)(a);
        }
    }
    Ok(PageContent { lines, objects, annots })
}

/// The lines that form the same paragraph as `lines[start]`.
pub fn paragraph_of(lines: &[TextLine], start: usize) -> Vec<usize> {
    let base = &lines[start];
    let fits = |a: &TextLine| {
        a.font_name == base.font_name
            && (a.size - base.size).abs() < 0.3
            && a.color == base.color
            && a.angle == base.angle
    };
    // `upper` directly above `lower`, overlapping and at normal line spacing.
    let follows = |upper: &TextLine, lower: &TextLine| {
        let gap = upper.v - lower.v;
        gap > base.size * 0.7
            && gap < base.size * 1.75
            && lower.u0 < upper.u1
            && upper.u0 < lower.u1
            && (upper.u0 - lower.u0).abs() < base.size * 4.0
    };
    let mut members = vec![start];
    let mut top = start;
    while let Some(i) = (0..lines.len()).find(|&i| fits(&lines[i]) && follows(&lines[i], &lines[top])) {
        if members.contains(&i) {
            break;
        }
        members.insert(0, i);
        top = i;
    }
    let mut bottom = start;
    while let Some(i) = (0..lines.len()).find(|&i| fits(&lines[i]) && follows(&lines[bottom], &lines[i])) {
        if members.contains(&i) {
            break;
        }
        members.push(i);
        bottom = i;
    }
    members
}

pub fn join_paragraph(lines: &[TextLine], members: &[usize]) -> String {
    let mut out = String::new();
    for &i in members {
        let t = lines[i].text.trim();
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(t);
    }
    out
}

// ----- Text editing --------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct TextEdit {
    pub text: String,
    /// `None` keeps the current value.
    pub size: Option<f32>,
    pub color: Option<Color>,
    pub font: Option<FontChoice>,
}

fn loaded_font(doc: &Document, choice: FontChoice, text: &str) -> Result<FPDF_FONT> {
    if let Some((key, data)) = fonts::load(choice, text) {
        if let Some(&f) = doc.fonts.borrow().get(&key) {
            return Ok(f);
        }
        let font = unsafe { (api().FPDFText_LoadFont)(doc.raw, data.as_ptr(), data.len() as u32, FONT_TRUETYPE, 1) };
        if !font.is_null() {
            doc.fonts.borrow_mut().insert(key, font);
            return Ok(font);
        }
    }
    // Built in PDF fonts, which cover Western European text only.
    let name = match (choice.family, choice.bold, choice.italic) {
        (fonts::Family::Times, false, false) => "Times-Roman",
        (fonts::Family::Times, true, false) => "Times-Bold",
        (fonts::Family::Times, false, true) => "Times-Italic",
        (fonts::Family::Times, true, true) => "Times-BoldItalic",
        (fonts::Family::Courier, false, false) => "Courier",
        (fonts::Family::Courier, true, _) => "Courier-Bold",
        (fonts::Family::Courier, false, true) => "Courier-Oblique",
        (_, false, false) => "Helvetica",
        (_, true, false) => "Helvetica-Bold",
        (_, false, true) => "Helvetica-Oblique",
        (_, true, true) => "Helvetica-BoldOblique",
    };
    if let Some(&f) = doc.fonts.borrow().get(name) {
        return Ok(f);
    }
    let cname = CString::new(name).unwrap();
    let font = unsafe { (api().FPDFText_LoadStandardFont)(doc.raw, cname.as_ptr()) };
    if font.is_null() {
        bail!("no usable font was found");
    }
    doc.fonts.borrow_mut().insert(name.to_string(), font);
    Ok(font)
}

fn new_text_object(doc: &Document, font: FPDF_FONT, size: f32, text: &str) -> Result<FPDF_PAGEOBJECT> {
    unsafe {
        let obj = (api().FPDFPageObj_CreateTextObj)(doc.raw, font, size);
        if obj.is_null() {
            bail!("the text could not be created");
        }
        if (api().FPDFText_SetText)(obj, wide(text).as_ptr()) == 0 {
            (api().FPDFPageObj_Destroy)(obj);
            bail!("the text could not be written with this font");
        }
        Ok(obj)
    }
}

fn text_width(doc: &Document, font: FPDF_FONT, size: f32, text: &str) -> f32 {
    match new_text_object(doc, font, size, text) {
        Ok(obj) => {
            let w = bounds(obj).map_or(0.0, |b| b.2 - b.0);
            unsafe { (api().FPDFPageObj_Destroy)(obj) };
            w
        }
        Err(_) => 0.0,
    }
}

/// Greedy word wrap. Explicit newlines are kept.
fn wrap(text: &str, max: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    let mut out = Vec::new();
    for hard in text.split('\n') {
        let mut line = String::new();
        for word in hard.split_whitespace() {
            let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if !line.is_empty() && measure(&candidate) > max {
                out.push(std::mem::take(&mut line));
                line = word.to_string();
            } else {
                line = candidate;
            }
        }
        out.push(line);
    }
    out
}

fn remove_objects(page: &Page, objects: &[FPDF_PAGEOBJECT]) {
    for &obj in objects {
        unsafe {
            if (api().FPDFPage_RemoveObject)(page.raw, obj) != 0 {
                (api().FPDFPageObj_Destroy)(obj);
            }
        }
    }
}

/// True if the embedded font is known to have glyphs for every character.
fn original_font_covers(page: &Page, name: &str, text: &str) -> bool {
    let standard = ["Helvetica", "Times", "Courier", "Arial"];
    if fonts::strip_subset(name) == name && standard.iter().any(|s| name.starts_with(s)) && text.is_ascii() {
        return true;
    }
    let Ok(runs) = read_runs(page) else { return false };
    let known: HashSet<char> = runs.iter().filter(|r| r.font == name).flat_map(|r| r.text.chars()).collect();
    text.chars().all(|c| c == ' ' || known.contains(&c))
}

fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Rewrites a line of text, keeping its position and, where possible, its font.
pub fn edit_line(doc: &mut Document, page_index: usize, line: &TextLine, edit: &TextEdit) -> Result<()> {
    let page = doc.page(page_index)?;
    let objects = objects_at(&page, &line.objects)?;
    let first = *objects.first().ok_or_else(|| anyhow!("nothing selected"))?;
    let text = edit.text.replace(['\r', '\n'], " ");
    if text.trim().is_empty() {
        remove_objects(&page, &objects);
        return page.generate_content();
    }
    let m = matrix(first);
    let scale = m.c.hypot(m.d).max(1e-6);
    let raw_size = edit.size.map_or(font_size(first), |s| s / scale);
    let color = edit.color.unwrap_or(line.color);

    let unchanged_text = text == line.text;
    let same_font = edit.font.is_none();
    if same_font && unchanged_text && edit.size.is_none() {
        objects.iter().for_each(|&o| set_fill(o, color));
        return page.generate_content();
    }
    if same_font && edit.size.is_none() && original_font_covers(&page, &line.font_name, &text) {
        let ok = unsafe { (api().FPDFText_SetText)(first, wide(&text).as_ptr()) } != 0;
        if ok && TextPage::load(&page).is_ok_and(|tp| squash(&tp.object_text(first)) == squash(&text)) {
            set_fill(first, color);
            remove_objects(&page, &objects[1..]);
            return page.generate_content();
        }
    }

    let choice = edit.font.unwrap_or_else(|| fonts::match_name(&line.font_name));
    let font = loaded_font(doc, choice, &text)?;
    let obj = new_text_object(doc, font, raw_size, &text)?;
    set_fill(obj, color);
    unsafe {
        (api().FPDFPageObj_SetMatrix)(obj, &m);
        let at = line.objects.iter().copied().min().unwrap_or(0);
        remove_objects(&page, &objects);
        if (api().FPDFPage_InsertObjectAtIndex)(page.raw, obj, at.min(object_count(&page))) == 0 {
            (api().FPDFPage_InsertObject)(page.raw, obj);
        }
    }
    page.generate_content()
}

/// Rewrites a paragraph and re-wraps it to its original width.
pub fn edit_paragraph(
    doc: &mut Document,
    page_index: usize,
    lines: &[TextLine],
    members: &[usize],
    edit: &TextEdit,
) -> Result<()> {
    let page = doc.page(page_index)?;
    let first_line = &lines[*members.first().ok_or_else(|| anyhow!("nothing selected"))?];
    let all: Vec<usize> = members.iter().flat_map(|&i| lines[i].objects.clone()).collect();
    let objects = objects_at(&page, &all)?;
    if edit.text.trim().is_empty() {
        remove_objects(&page, &objects);
        return page.generate_content();
    }
    let first = object_at(&page, first_line.objects[0])?;
    let m = matrix(first);
    let scale = m.c.hypot(m.d).max(1e-6);
    let stretch = m.a.hypot(m.b).max(1e-6);
    let size = edit.size.unwrap_or(first_line.size);
    let raw_size = size / scale;
    let color = edit.color.unwrap_or(first_line.color);
    // Keep the document's own font when it has every character needed.
    let original = unsafe { (api().FPDFTextObj_GetFont)(first) };
    let keep = edit.font.is_none()
        && !original.is_null()
        && original_font_covers(&page, &first_line.font_name, &edit.text.replace('\n', " "));
    let font = if keep {
        original
    } else {
        let choice = edit.font.unwrap_or_else(|| fonts::match_name(&first_line.font_name));
        loaded_font(doc, choice, &edit.text)?
    };

    let left = members.iter().map(|&i| lines[i].u0).fold(f32::MAX, f32::min);
    let right = members.iter().map(|&i| lines[i].u1).fold(f32::MIN, f32::max);
    let spacing = if members.len() > 1 {
        (first_line.v - lines[*members.last().unwrap()].v) / (members.len() - 1) as f32
    } else {
        first_line.size * 1.2
    };
    let leading = spacing * size / first_line.size.max(1.0);
    // A little slack so that unchanged lines do not re-wrap.
    let width = (right - left) * 1.01 + 1.0;
    let wrapped = wrap(&edit.text, width, |s| text_width(doc, font, raw_size, s) * stretch);

    let at = all.iter().copied().min().unwrap_or(0);
    remove_objects(&page, &objects);
    // Keep the first line's indent; later lines start at the paragraph margin.
    let (cos, sin) = first_line.angle;
    for (n, text) in wrapped.iter().enumerate() {
        if text.is_empty() {
            continue;
        }
        let u = if n == 0 { first_line.u0 } else { left };
        let v = first_line.v - leading * n as f32;
        let mut lm = m;
        lm.e = u * cos - v * sin;
        lm.f = u * sin + v * cos;
        let obj = new_text_object(doc, font, raw_size, text)?;
        set_fill(obj, color);
        unsafe {
            (api().FPDFPageObj_SetMatrix)(obj, &lm);
            if (api().FPDFPage_InsertObjectAtIndex)(page.raw, obj, (at + n).min(object_count(&page))) == 0 {
                (api().FPDFPage_InsertObject)(page.raw, obj);
            }
        }
    }
    page.generate_content()
}

/// Matrix that places something upright (as seen on screen) with its origin at
/// the view point `(x, y)`, using unit axes.
pub(crate) fn upright_matrix(geom: &PageGeom, x: f32, y: f32) -> FS_MATRIX {
    let o = geom.to_pdf(x, y);
    let right = geom.to_pdf(x + 1.0, y);
    let up = geom.to_pdf(x, y - 1.0);
    FS_MATRIX {
        a: right.0 - o.0,
        b: right.1 - o.1,
        c: up.0 - o.0,
        d: up.1 - o.1,
        e: o.0,
        f: o.1,
    }
}

/// Adds new text whose top left corner is at the view point `(x, y)`.
pub fn add_text(
    doc: &mut Document,
    page_index: usize,
    x: f32,
    y: f32,
    text: &str,
    size: f32,
    font: FontChoice,
    color: Color,
) -> Result<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let page = doc.page(page_index)?;
    let geom = page.geom();
    let font = loaded_font(doc, font, text)?;
    for (n, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let baseline = y + size * 0.9 + n as f32 * size * 1.2;
        let obj = new_text_object(doc, font, size, line)?;
        set_fill(obj, color);
        unsafe {
            (api().FPDFPageObj_SetMatrix)(obj, &upright_matrix(&geom, x, baseline));
            (api().FPDFPage_InsertObject)(page.raw, obj);
        }
    }
    page.generate_content()
}

// ----- Moving, resizing, deleting -----------------------------------------

fn transform(page: &Page, indices: &[usize], a: f64, d: f64, e: f64, f: f64) -> Result<()> {
    for obj in objects_at(page, indices)? {
        unsafe {
            (api().FPDFPageObj_Transform)(obj, a, 0.0, 0.0, d, e, f);
            (api().FPDFPageObj_TransformClipPath)(obj, a, 0.0, 0.0, d, e, f);
        }
    }
    page.generate_content()
}

/// Moves objects by a view space offset.
pub fn move_objects(doc: &mut Document, page_index: usize, indices: &[usize], dx: f32, dy: f32) -> Result<()> {
    let page = doc.page(page_index)?;
    let (px, py) = page.geom().delta_to_pdf(dx, dy);
    transform(&page, indices, 1.0, 1.0, px as f64, py as f64)
}

/// Stretches objects so that the view rectangle `from` becomes `to`.
pub fn resize_objects(doc: &mut Document, page_index: usize, indices: &[usize], from: Rect, to: Rect) -> Result<()> {
    let page = doc.page(page_index)?;
    let geom = page.geom();
    let f = geom.rect_to_pdf(from);
    let t = geom.rect_to_pdf(to);
    if f.2 - f.0 < 0.01 || f.3 - f.1 < 0.01 {
        bail!("this item is too small to resize");
    }
    let sx = ((t.2 - t.0) / (f.2 - f.0)) as f64;
    let sy = ((t.3 - t.1) / (f.3 - f.1)) as f64;
    transform(&page, indices, sx, sy, t.0 as f64 - f.0 as f64 * sx, t.1 as f64 - f.1 as f64 * sy)
}

pub fn delete_objects(doc: &mut Document, page_index: usize, indices: &[usize]) -> Result<()> {
    let page = doc.page(page_index)?;
    let objects = objects_at(&page, indices)?;
    remove_objects(&page, &objects);
    page.generate_content()
}

pub fn delete_annot(doc: &mut Document, page_index: usize, index: usize) -> Result<()> {
    let page = doc.page(page_index)?;
    if unsafe { (api().FPDFPage_RemoveAnnot)(page.raw, index as c_int) } == 0 {
        bail!("the annotation could not be removed");
    }
    Ok(())
}

// ----- Drawing -------------------------------------------------------------

/// Covers an area with an opaque box. The content underneath stays in the file.
pub fn add_box(doc: &mut Document, page_index: usize, area: Rect, color: Color) -> Result<()> {
    let page = doc.page(page_index)?;
    let (l, b, r, t) = page.geom().rect_to_pdf(area);
    unsafe {
        let path = (api().FPDFPageObj_CreateNewPath)(l, b);
        (api().FPDFPath_LineTo)(path, r, b);
        (api().FPDFPath_LineTo)(path, r, t);
        (api().FPDFPath_LineTo)(path, l, t);
        set_fill(path, color);
        (api().FPDFPath_SetDrawMode)(path, 1, 0);
        (api().FPDFPage_InsertObject)(page.raw, path);
    }
    page.generate_content()
}

/// A freehand pen stroke through view space points.
pub fn add_stroke(doc: &mut Document, page_index: usize, points: &[(f32, f32)], color: Color, width: f32) -> Result<()> {
    if points.len() < 2 {
        return Ok(());
    }
    let page = doc.page(page_index)?;
    let geom = page.geom();
    unsafe {
        let start = geom.to_pdf(points[0].0, points[0].1);
        let path = (api().FPDFPageObj_CreateNewPath)(start.0, start.1);
        for &(x, y) in &points[1..] {
            let p = geom.to_pdf(x, y);
            (api().FPDFPath_LineTo)(path, p.0, p.1);
        }
        (api().FPDFPageObj_SetStrokeColor)(path, color[0] as _, color[1] as _, color[2] as _, 255);
        (api().FPDFPageObj_SetStrokeWidth)(path, width);
        (api().FPDFPageObj_SetLineCap)(path, 1);
        (api().FPDFPageObj_SetLineJoin)(path, 1);
        (api().FPDFPath_SetDrawMode)(path, 0, 1);
        (api().FPDFPage_InsertObject)(page.raw, path);
    }
    page.generate_content()
}

// ----- Highlights and text selection ---------------------------------------

/// Text between two view points: the rectangles covering it and the string.
pub fn select_text(doc: &Document, page_index: usize, from: (f32, f32), to: (f32, f32)) -> (Vec<Rect>, String) {
    let empty = (Vec::new(), String::new());
    let Ok(page) = doc.page(page_index) else { return empty };
    let geom = page.geom();
    let Ok(tp) = TextPage::load(&page) else { return empty };
    let index = |p: (f32, f32)| {
        let (x, y) = geom.to_pdf(p.0, p.1);
        unsafe { (api().FPDFText_GetCharIndexAtPos)(tp.0, x as f64, y as f64, 8.0, 8.0) }
    };
    let (mut a, mut b) = (index(from), index(to));
    if a < 0 || b < 0 {
        // The drag started or ended in a margin: take the characters it covers.
        let area = Rect::from_points(from, to);
        let count = unsafe { (api().FPDFText_CountChars)(tp.0) };
        let inside: Vec<c_int> = (0..count)
            .filter(|&i| {
                let (mut l, mut r, mut bt, mut t) = (0.0, 0.0, 0.0, 0.0);
                if unsafe { (api().FPDFText_GetCharBox)(tp.0, i, &mut l, &mut r, &mut bt, &mut t) } == 0 {
                    return false;
                }
                let v = geom.rect_to_view(l as f32, bt as f32, r as f32, t as f32);
                area.contains((v.x0 + v.x1) / 2.0, (v.y0 + v.y1) / 2.0)
            })
            .collect();
        let (Some(&first), Some(&last)) = (inside.first(), inside.last()) else { return empty };
        (a, b) = (first, last);
    }
    let (start, end) = (a.min(b), a.max(b));
    let count = end - start + 1;
    let rects = tp.rects(start, count).into_iter().map(|r| geom.rect_to_view(r.0, r.1, r.2, r.3)).collect();
    (rects, tp.text(start, count))
}

/// Adds a highlight, underline or strike-through annotation.
pub fn add_markup(doc: &mut Document, page_index: usize, subtype: c_int, areas: &[Rect], color: Color) -> Result<()> {
    if areas.is_empty() {
        return Ok(());
    }
    let page = doc.page(page_index)?;
    let geom = page.geom();
    unsafe {
        let annot = (api().FPDFPage_CreateAnnot)(page.raw, subtype);
        if annot.is_null() {
            bail!("the highlight could not be added");
        }
        let alpha = if subtype == ANNOT_HIGHLIGHT { 255 } else { 230 };
        (api().FPDFAnnot_SetColor)(annot, 0, color[0] as _, color[1] as _, color[2] as _, alpha);
        let all = areas.iter().skip(1).fold(areas[0], |a, b| a.union(b));
        let (l, b, r, t) = geom.rect_to_pdf(all);
        (api().FPDFAnnot_SetRect)(annot, &FS_RECTF { left: l, top: t, right: r, bottom: b });
        for area in areas {
            // Corner order: top left, top right, bottom left, bottom right, as
            // seen on screen.
            let tl = geom.to_pdf(area.x0, area.y0);
            let tr = geom.to_pdf(area.x1, area.y0);
            let bl = geom.to_pdf(area.x0, area.y1);
            let br = geom.to_pdf(area.x1, area.y1);
            let quad = FS_QUADPOINTSF {
                x1: tl.0,
                y1: tl.1,
                x2: tr.0,
                y2: tr.1,
                x3: bl.0,
                y3: bl.1,
                x4: br.0,
                y4: br.1,
            };
            (api().FPDFAnnot_AppendAttachmentPoints)(annot, &quad);
        }
        (api().FPDFAnnot_SetFlags)(annot, 4); // print
        (api().FPDFPage_CloseAnnot)(annot);
    }
    Ok(())
}

// ----- Search --------------------------------------------------------------

/// Every match of `query` on one page.
pub fn find_on_page(doc: &Document, page_index: usize, query: &str) -> Vec<Vec<Rect>> {
    let mut found = Vec::new();
    if query.is_empty() {
        return found;
    }
    let Ok(page) = doc.page(page_index) else { return found };
    let geom = page.geom();
    let Ok(tp) = TextPage::load(&page) else { return found };
    let needle = wide(query);
    unsafe {
        let handle = (api().FPDFText_FindStart)(tp.0, needle.as_ptr(), 0, 0);
        if handle.is_null() {
            return found;
        }
        while (api().FPDFText_FindNext)(handle) != 0 {
            let start = (api().FPDFText_GetSchResultIndex)(handle);
            let count = (api().FPDFText_GetSchCount)(handle);
            found.push(tp.rects(start, count).into_iter().map(|r| geom.rect_to_view(r.0, r.1, r.2, r.3)).collect());
        }
        (api().FPDFText_FindClose)(handle);
    }
    found
}

/// All text of a page, in PDFium's reading order.
pub fn page_text(doc: &Document, page_index: usize) -> String {
    let Ok(page) = doc.page(page_index) else { return String::new() };
    let Ok(tp) = TextPage::load(&page) else { return String::new() };
    let n = unsafe { (api().FPDFText_CountChars)(tp.0) };
    tp.text(0, n)
}
