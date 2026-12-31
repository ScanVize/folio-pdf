//! Word <-> PDF conversion.
//!
//! Microsoft Word is used when it is installed because it gives by far the best
//! results. LibreOffice is the alternative for Word -> PDF, and Folio has its
//! own simpler converter for PDF -> Word.

use crate::content;
use crate::document::Document;
use crate::images;
use anyhow::{Context, Result, anyhow, bail};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zip::write::SimpleFileOptions;

pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // no console window
    }
    c
}

fn run_with_timeout(mut command: Command, seconds: u64) -> Result<()> {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = command.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            bail!("the converter reported an error");
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("the conversion took too long and was stopped");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs a Word automation script. Paths go through environment variables so
/// that no file name can be interpreted as script.
fn run_word(script_body: &str, input: &Path, output: &Path) -> Result<()> {
    if !cfg!(windows) {
        bail!("Microsoft Word is only available on Windows");
    }
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $word = New-Object -ComObject Word.Application\n\
         try {{\n\
           $word.Visible = $false\n\
           $word.DisplayAlerts = 0\n\
           $doc = $word.Documents.Open($env:FOLIO_IN, $false, $true, $false)\n\
           {script_body}\n\
           $doc.Close($false)\n\
         }} finally {{ $word.Quit($false) }}\n"
    );
    let mut command = quiet_command("powershell.exe");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .env("FOLIO_IN", std::path::absolute(input)?)
        .env("FOLIO_OUT", std::path::absolute(output)?);
    run_with_timeout(command, 180)?;
    if !output.is_file() {
        bail!("Word did not produce a file");
    }
    Ok(())
}

fn find_libreoffice() -> Option<PathBuf> {
    if cfg!(windows) {
        ["ProgramFiles", "ProgramFiles(x86)"]
            .iter()
            .filter_map(std::env::var_os)
            .map(|p| PathBuf::from(p).join("LibreOffice\\program\\soffice.exe"))
            .find(|p| p.is_file())
    } else {
        std::env::var_os("PATH")
            .and_then(|path| std::env::split_paths(&path).map(|d| d.join("soffice")).find(|p| p.is_file()))
    }
}

pub fn temp_dir(tag: &str) -> Result<PathBuf> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let dir = std::env::temp_dir().join(format!("folio-{tag}-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn libreoffice_to_pdf(soffice: &Path, input: &Path, output: &Path) -> Result<()> {
    let dir = temp_dir("lo")?;
    let result = (|| {
        let mut command = quiet_command(soffice);
        command
            .args(["--headless", "--norestore", "--convert-to", "pdf", "--outdir"])
            .arg(&dir)
            .arg(std::path::absolute(input)?);
        run_with_timeout(command, 180)?;
        let stem = input.file_stem().ok_or_else(|| anyhow!("invalid file name"))?;
        let mut made = dir.join(stem).into_os_string();
        made.push(".pdf");
        std::fs::copy(PathBuf::from(made), output).context("LibreOffice did not produce a PDF")?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Returns the name of the program that did the conversion.
pub fn word_to_pdf(input: &Path, output: &Path) -> Result<&'static str> {
    if cfg!(windows) {
        let tmp = temp_dir("word")?;
        let made = tmp.join("out.pdf");
        let result = run_word("$doc.ExportAsFixedFormat($env:FOLIO_OUT, 17)", input, &made)
            .and_then(|()| Ok(std::fs::copy(&made, output).map(|_| ())?));
        let _ = std::fs::remove_dir_all(&tmp);
        if result.is_ok() {
            return Ok("Microsoft Word");
        }
    }
    if let Some(soffice) = find_libreoffice() {
        libreoffice_to_pdf(&soffice, input, output)?;
        return Ok("LibreOffice");
    }
    bail!("Word to PDF needs Microsoft Word or the free LibreOffice (libreoffice.org) installed on this PC")
}

/// `doc` is the open document matching `input`.
pub fn pdf_to_word_builtin(doc: &Document, output: &Path) -> Result<()> {
    let mut buffer = std::io::Cursor::new(Vec::new());
    write_docx(doc, &mut buffer)?;
    crate::document::write_atomic(output, buffer.get_ref())
}

/// Tries Microsoft Word's own PDF import. `input` must be an unprotected PDF.
pub fn pdf_to_word_with_word(input: &Path, output: &Path) -> Result<()> {
    let tmp = temp_dir("word")?;
    let made = tmp.join("out.docx");
    let result = run_word("$doc.SaveAs2($env:FOLIO_OUT, 16)", input, &made)
        .and_then(|()| Ok(std::fs::copy(&made, output).map(|_| ())?));
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

// ----- Built in PDF -> DOCX ------------------------------------------------

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' | '\n' => out.push(' '),
            c if (c as u32) < 0x20 || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
    out
}

struct Segment {
    text: String,
    font: String,
    size: f32,
    color: [u8; 3],
}

struct Row {
    segments: Vec<Segment>,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
}

impl Row {
    fn size(&self) -> f32 {
        self.segments.iter().map(|s| s.size).fold(0.0, f32::max)
    }
    fn text(&self) -> String {
        self.segments.iter().map(|s| s.text.as_str()).collect()
    }
}

fn rows_of(page: &content::PageContent) -> Vec<Row> {
    let mut lines: Vec<_> = page.lines.iter().filter(|l| !l.text.trim().is_empty()).collect();
    let mid = |l: &content::TextLine| (l.bounds.y0 + l.bounds.y1) / 2.0;
    lines.sort_by(|a, b| mid(a).total_cmp(&mid(b)));
    let mut groups: Vec<Vec<&content::TextLine>> = Vec::new();
    for line in lines {
        match groups.last_mut() {
            Some(g) if (mid(g[0]) - mid(line)).abs() < g[0].size.max(line.size) * 0.45 => g.push(line),
            _ => groups.push(vec![line]),
        }
    }
    groups
        .into_iter()
        .map(|mut g| {
            g.sort_by(|a, b| a.bounds.x0.total_cmp(&b.bounds.x0));
            let mut segments: Vec<Segment> = Vec::new();
            let mut right = f32::MIN;
            for line in &g {
                if let Some(last) = segments.last_mut() {
                    let gap = line.bounds.x0 - right;
                    if gap > line.size * 2.5 {
                        last.text.push('\t');
                    } else if gap > line.size * 0.15 && !last.text.ends_with(' ') {
                        last.text.push(' ');
                    }
                }
                right = line.bounds.x1;
                segments.push(Segment {
                    text: line.text.clone(),
                    font: line.font_name.clone(),
                    size: line.size,
                    color: line.color,
                });
            }
            let area = g.iter().skip(1).fold(g[0].bounds, |a, l| a.union(&l.bounds));
            Row { segments, x0: area.x0, x1: area.x1, y0: area.y0, y1: area.y1 }
        })
        .collect()
}

fn is_list_item(text: &str) -> bool {
    let t = text.trim_start();
    if t.starts_with(['•', '◦', '▪', '–', '*']) || t.starts_with("- ") {
        return true;
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && digits < 3 && matches!(t[digits..].chars().next(), Some('.' | ')'))
}

fn run_xml(out: &mut String, s: &Segment, text: &str) {
    let choice = crate::fonts::match_name(&s.font);
    let half_points = (s.size * 2.0).round().clamp(2.0, 600.0) as u32;
    let family = choice.family.label();
    out.push_str(&format!("<w:r><w:rPr><w:rFonts w:ascii=\"{family}\" w:hAnsi=\"{family}\" w:cs=\"{family}\"/>"));
    if choice.bold {
        out.push_str("<w:b/>");
    }
    if choice.italic {
        out.push_str("<w:i/>");
    }
    if s.color != [0, 0, 0] {
        out.push_str(&format!("<w:color w:val=\"{:02X}{:02X}{:02X}\"/>", s.color[0], s.color[1], s.color[2]));
    }
    out.push_str(&format!("<w:sz w:val=\"{half_points}\"/></w:rPr>"));
    for (i, piece) in text.split('\t').enumerate() {
        if i > 0 {
            out.push_str("<w:tab/>");
        }
        if !piece.is_empty() {
            out.push_str(&format!("<w:t xml:space=\"preserve\">{}</w:t>", escape(piece)));
        }
    }
    out.push_str("</w:r>");
}

fn paragraph_xml(rows: &[Row], margin: f32, page_width: f32, space_before: f32) -> String {
    let first = &rows[0];
    let centred = rows.iter().all(|r| {
        ((r.x0 + r.x1) / 2.0 - page_width / 2.0).abs() < 6.0 && r.x0 > margin + 24.0
    });
    let mut out = String::from("<w:p><w:pPr>");
    out.push_str(&format!("<w:spacing w:before=\"{}\" w:after=\"0\"/>", (space_before * 20.0).round() as i32));
    let indent = first.x0 - margin;
    if !centred && indent > 6.0 {
        out.push_str(&format!("<w:ind w:left=\"{}\"/>", (indent * 20.0).round() as i32));
    }
    if centred {
        out.push_str("<w:jc w:val=\"center\"/>");
    }
    out.push_str("</w:pPr>");
    for (n, row) in rows.iter().enumerate() {
        for (i, segment) in row.segments.iter().enumerate() {
            let mut text = segment.text.clone();
            let last_of_row = i + 1 == row.segments.len();
            if last_of_row && n + 1 < rows.len() {
                // Join wrapped lines, undoing hyphenation.
                if text.ends_with('-') && text.chars().rev().nth(1).is_some_and(char::is_alphabetic) {
                    text.pop();
                } else if !text.ends_with(' ') {
                    text.push(' ');
                }
            }
            run_xml(&mut out, segment, &text);
        }
    }
    out.push_str("</w:p>");
    out
}

fn picture_xml(id: usize, width: f32, height: f32) -> String {
    let (cx, cy) = ((width * 12700.0) as i64, (height * 12700.0) as i64);
    format!(
        "<w:p><w:r><w:drawing><wp:inline><wp:extent cx=\"{cx}\" cy=\"{cy}\"/><wp:docPr id=\"{id}\" name=\"Picture {id}\"/>\
         <a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><pic:pic>\
         <pic:nvPicPr><pic:cNvPr id=\"{id}\" name=\"image{id}.png\"/><pic:cNvPicPr/></pic:nvPicPr>\
         <pic:blipFill><a:blip r:embed=\"img{id}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
         <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm><a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr>\
         </pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"
    )
}

pub fn write_docx<W: Write + Seek>(doc: &Document, target: W) -> Result<()> {
    let count = doc.page_count();
    let mut pages = Vec::with_capacity(count);
    for i in 0..count {
        pages.push(content::page_content(doc, i)?);
    }
    let (page_w, page_h) = doc.page_size(0);
    let text_left = pages
        .iter()
        .flat_map(|p| &p.lines)
        .map(|l| l.bounds.x0)
        .fold(f32::MAX, f32::min)
        .min(page_w / 4.0)
        .max(18.0);
    let text_right = pages
        .iter()
        .flat_map(|p| &p.lines)
        .map(|l| l.bounds.x1)
        .fold(0.0, f32::max)
        .max(page_w * 0.75);

    let mut body = String::new();
    let mut pictures: Vec<Vec<u8>> = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        if index > 0 {
            body.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
        }
        // Text paragraphs and pictures, ordered by their top edge.
        let mut blocks: Vec<(f32, String)> = Vec::new();
        let mut group: Vec<Row> = Vec::new();
        let mut previous_bottom: Option<f32> = None;
        let mut flush = |group: &mut Vec<Row>, blocks: &mut Vec<(f32, String)>| {
            if group.is_empty() {
                return;
            }
            let gap = previous_bottom.map_or(0.0, |b| (group[0].y0 - b - group[0].size() * 0.5).clamp(0.0, 72.0));
            blocks.push((group[0].y0, paragraph_xml(group, text_left, page_w, gap)));
            previous_bottom = group.last().map(|r| r.y1);
            group.clear();
        };
        for row in rows_of(page) {
            let continues = group.last().is_some_and(|p: &Row| {
                let size = p.size();
                (size - row.size()).abs() < 0.6
                    && row.y0 - p.y1 < size * 0.8
                    && p.x1 > text_right - (text_right - text_left) * 0.15
                    && (p.x0 - row.x0).abs() < size * 3.0
                    && !is_list_item(&row.text())
                    && !p.text().contains('\t')
            });
            if !continues {
                flush(&mut group, &mut blocks);
            }
            group.push(row);
        }
        flush(&mut group, &mut blocks);
        for object in &page.objects {
            if object.kind != content::ObjectKind::Image || object.bounds.width() < 8.0 || object.bounds.height() < 8.0 {
                continue;
            }
            let Some(png) = images::object_to_png(doc, index, object.index) else { continue };
            pictures.push(png);
            let max_w = (page_w - 2.0 * text_left).max(72.0);
            let s = (max_w / object.bounds.width()).min(1.0);
            blocks.push((
                object.bounds.y0,
                picture_xml(pictures.len(), object.bounds.width() * s, object.bounds.height() * s),
            ));
        }
        blocks.sort_by(|a, b| a.0.total_cmp(&b.0));
        blocks.into_iter().for_each(|(_, xml)| body.push_str(&xml));
    }

    let twips = |v: f32| (v * 20.0).round() as i32;
    let margin = twips(text_left);
    let right = twips((page_w - text_right - 2.0).max(18.0));
    let document = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
         xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\"><w:body>{body}\
         <w:sectPr><w:pgSz w:w=\"{}\" w:h=\"{}\"{}/><w:pgMar w:top=\"720\" w:right=\"{right}\" w:bottom=\"720\" \
         w:left=\"{margin}\" w:header=\"360\" w:footer=\"360\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>",
        twips(page_w),
        twips(page_h),
        if page_w > page_h { " w:orient=\"landscape\"" } else { "" },
    );
    let mut rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    );
    for i in 1..=pictures.len() {
        rels.push_str(&format!(
            "<Relationship Id=\"img{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"media/image{i}.png\"/>"
        ));
    }
    rels.push_str("</Relationships>");

    let mut zip = zip::ZipWriter::new(target);
    let options = SimpleFileOptions::default();
    let mut add = |name: &str, data: &[u8]| -> Result<()> {
        zip.start_file(name, options)?;
        zip.write_all(data)?;
        Ok(())
    };
    add(
        "[Content_Types].xml",
        b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Default Extension=\"png\" ContentType=\"image/png\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
    )?;
    add(
        "_rels/.rels",
        b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>",
    )?;
    add("word/document.xml", document.as_bytes())?;
    add("word/_rels/document.xml.rels", rels.as_bytes())?;
    for (i, png) in pictures.iter().enumerate() {
        add(&format!("word/media/image{}.png", i + 1), png)?;
    }
    zip.finish()?;
    Ok(())
}
