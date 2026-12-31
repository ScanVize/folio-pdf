use folio::content::{self, TextEdit};
use folio::document::{Document, Rect, parse_ranges};
use folio::fonts::FontChoice;
use folio::{compress, convert, images, pdfium};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

static LOCK: Mutex<()> = Mutex::new(());

/// PDFium is single threaded, so tests take turns.
fn setup() -> MutexGuard<'static, ()> {
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    pdfium::init().expect("set FOLIO_PDFIUM to the PDFium library");
    guard
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn out(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
    dir.join(name)
}

fn sample() -> Document {
    Document::open_path(&fixture("sample.pdf")).unwrap()
}

fn reopen(doc: &Document) -> Document {
    Document::open(doc.to_bytes().unwrap(), None).unwrap()
}

fn line_index(doc: &Document, page: usize, needle: &str) -> usize {
    let c = content::page_content(doc, page).unwrap();
    c.lines.iter().position(|l| l.text.contains(needle)).unwrap_or_else(|| {
        panic!("no line containing {needle:?}: {:?}", c.lines.iter().map(|l| &l.text).collect::<Vec<_>>())
    })
}

fn edit(doc: &mut Document, page: usize, needle: &str, text: &str) {
    let i = line_index(doc, page, needle);
    let line = content::page_content(doc, page).unwrap().lines[i].clone();
    content::edit_line(doc, page, &line, &TextEdit { text: text.into(), ..Default::default() }).unwrap();
}

fn save(doc: &Document, name: &str) {
    std::fs::write(out(name), doc.to_bytes().unwrap()).unwrap();
}

#[test]
fn edits_text_in_subset_fonts() {
    let _g = setup();
    let mut doc = sample();
    // Only characters already in the font: the original font is kept.
    edit(&mut doc, 0, "Quarterly", "Quarterly Report");
    // Characters the subset does not have: a matching font is substituted.
    edit(&mut doc, 0, "Launched", "Zebra Quiz Jumps: 9876 @ ¥€ Ω");
    edit(&mut doc, 0, "Status", "State:");
    let doc = reopen(&doc);
    let text = content::page_text(&doc, 0);
    assert!(text.contains("Quarterly Report"), "{text}");
    assert!(!text.contains("Project Report"), "{text}");
    assert!(text.contains("Zebra Quiz Jumps: 9876 @ ¥€ Ω"), "{text}");
    assert!(text.contains("State:"), "{text}");
    assert!(text.contains("Hosting"), "other text must survive: {text}");
    save(&doc, "edited.pdf");
}

#[test]
fn reflows_a_paragraph() {
    let _g = setup();
    let mut doc = sample();
    let start = line_index(&doc, 0, "This agreement");
    let c = content::page_content(&doc, 0).unwrap();
    let members = content::paragraph_of(&c.lines, start);
    assert!(members.len() >= 3, "{members:?}");
    let text = content::join_paragraph(&c.lines, &members);
    assert!(text.ends_with("customers."), "{text}");
    // Uses only characters already present in the paragraph.
    let longer = format!("{text} The team reduced the common support requests and delivered the plans on schedule.");
    let font_before = c.lines[start].font_name.clone();
    content::edit_paragraph(&mut doc, 0, &c.lines, &members, &TextEdit { text: longer, ..Default::default() })
        .unwrap();
    let doc = reopen(&doc);
    let after = content::page_content(&doc, 0).unwrap();
    let i = line_index(&doc, 0, "This agreement");
    assert!(content::paragraph_of(&after.lines, i).len() > members.len());
    assert_eq!(after.lines[i].font_name, font_before, "original font is kept");
    let width = doc.page_size(0).0;
    assert!(after.lines.iter().all(|l| l.bounds.x1 < width - 30.0), "wrapped lines stay inside the page");
    save(&doc, "reflowed.pdf");
}

#[test]
fn adds_moves_resizes_and_deletes() {
    let _g = setup();
    let mut doc = sample();
    content::add_text(&mut doc, 2, 100.0, 300.0, "Added line one\nAdded line two", 18.0, FontChoice::default(), [200, 0, 0])
        .unwrap();
    let c = content::page_content(&doc, 2).unwrap();
    let line = c.lines.iter().find(|l| l.text == "Added line one").expect("new text");
    assert!((line.bounds.x0 - 100.0).abs() < 3.0, "{:?}", line.bounds);
    assert!(line.bounds.y0 >= 298.0 && line.bounds.y1 < 330.0, "{:?}", line.bounds);
    content::move_objects(&mut doc, 2, &line.objects, 50.0, 40.0).unwrap();
    let c = content::page_content(&doc, 2).unwrap();
    let moved = c.lines.iter().find(|l| l.text == "Added line one").unwrap();
    assert!((moved.bounds.x0 - 150.0).abs() < 3.0 && (moved.bounds.y0 - line.bounds.y0 - 40.0).abs() < 1.0);
    content::delete_objects(&mut doc, 2, &moved.objects).unwrap();
    assert!(!content::page_text(&doc, 2).contains("Added line one"));
    assert!(content::page_text(&doc, 2).contains("Added line two"));

    // Resize the photo and check it lands where asked.
    let img = content::page_content(&doc, 0)
        .unwrap()
        .objects
        .into_iter()
        .find(|o| o.kind == content::ObjectKind::Image)
        .expect("photo");
    let to = Rect { x0: 100.0, y0: 500.0, x1: 300.0, y1: 612.5 };
    content::resize_objects(&mut doc, 0, &[img.index], img.bounds, to).unwrap();
    let after = content::page_content(&doc, 0).unwrap();
    let got = after.objects.iter().find(|o| o.kind == content::ObjectKind::Image).unwrap().bounds;
    assert!((got.x0 - to.x0).abs() < 1.0 && (got.y1 - to.y1).abs() < 1.0, "{got:?}");

    content::add_box(&mut doc, 2, Rect { x0: 50.0, y0: 50.0, x1: 200.0, y1: 90.0 }, [255, 255, 255]).unwrap();
    content::add_stroke(&mut doc, 2, &[(100.0, 500.0), (150.0, 540.0), (220.0, 505.0)], [0, 90, 220], 3.0).unwrap();
    save(&reopen(&doc), "objects.pdf");
}

#[test]
fn highlights_and_removes_them() {
    let _g = setup();
    let mut doc = sample();
    let i = line_index(&doc, 0, "Closed 214");
    let b = content::page_content(&doc, 0).unwrap().lines[i].bounds;
    let mid = (b.y0 + b.y1) / 2.0;
    let (rects, text) = content::select_text(&doc, 0, (b.x0 + 1.0, mid), (b.x1 - 1.0, mid));
    assert!(text.contains("214"), "{text:?}");
    content::add_markup(&mut doc, 0, pdfium::ANNOT_HIGHLIGHT, &rects, [255, 225, 60]).unwrap();
    content::add_markup(&mut doc, 0, pdfium::ANNOT_STRIKEOUT, &rects, [220, 0, 0]).unwrap();
    let mut doc = reopen(&doc);
    let annots = content::page_content(&doc, 0).unwrap().annots;
    assert_eq!(annots.len(), 2);
    save(&doc, "highlight.pdf");
    content::delete_annot(&mut doc, 0, annots[1].index).unwrap();
    content::delete_annot(&mut doc, 0, annots[0].index).unwrap();
    assert!(content::page_content(&reopen(&doc), 0).unwrap().annots.is_empty());
    assert_eq!(content::find_on_page(&doc, 0, "booking").len(), 2);
}

#[test]
fn manages_pages() {
    let _g = setup();
    let mut doc = sample();
    assert_eq!(doc.page_count(), 3);
    let tag = |d: &Document| -> Vec<char> {
        (0..d.page_count())
            .map(|i| {
                let t = content::page_text(d, i);
                if t.contains("Quarterly") { 'a' } else if t.contains("Terms") { 'b' } else if t.contains("Appendix") { 'c' } else { '?' }
            })
            .collect()
    };
    assert_eq!(tag(&doc), ['a', 'b', 'c']);
    doc.move_pages(&[2], 0).unwrap();
    assert_eq!(tag(&doc), ['c', 'a', 'b']);
    doc.move_pages(&[0], 3).unwrap();
    assert_eq!(tag(&doc), ['a', 'b', 'c']);
    doc.move_pages(&[0, 1], 3).unwrap();
    assert_eq!(tag(&doc), ['c', 'a', 'b']);
    doc.move_pages(&[1, 2], 0).unwrap();
    assert_eq!(tag(&doc), ['a', 'b', 'c']);
    doc.duplicate_pages(&[1]).unwrap();
    assert_eq!(tag(&doc), ['a', 'b', 'b', 'c']);
    doc.delete_pages(&[1, 3]).unwrap();
    assert_eq!(tag(&doc), ['a', 'b']);
    assert!(doc.delete_pages(&[0, 1]).is_err());
    let extracted = doc.extract_pages(&[1]).unwrap();
    assert_eq!(tag(&reopen(&extracted)), ['b']);
    doc.insert_blank_page(1, 300.0, 400.0).unwrap();
    assert_eq!(doc.page_size(1), (300.0, 400.0));
    let other = sample();
    doc.insert_document(&other, 3).unwrap();
    assert_eq!(tag(&doc), ['a', '?', 'b', 'a', 'b', 'c']);

    let (w, h) = doc.page_size(0);
    doc.rotate_pages(&[0], 1).unwrap();
    assert_eq!(doc.page_size(0), (h, w));
    // Crop a rotated page: margins refer to what is on screen.
    doc.crop_pages(&[0], 10.0, 20.0, 30.0, 40.0).unwrap();
    let (cw, ch) = doc.page_size(0);
    assert!((cw - (h - 40.0)).abs() < 0.5 && (ch - (w - 60.0)).abs() < 0.5, "{cw} {ch}");
    save(&doc, "pages.pdf");

    assert_eq!(parse_ranges("1-2, 3", 3).unwrap(), vec![vec![0, 1], vec![2]]);
    assert_eq!(parse_ranges("2-", 4).unwrap(), vec![vec![1, 2, 3]]);
    assert!(parse_ranges("4", 3).is_err());
    assert!(parse_ranges("", 3).is_err());
}

#[test]
fn places_things_upright_on_rotated_pages() {
    let _g = setup();
    for turns in 0..4 {
        let mut doc = sample();
        doc.rotate_pages(&[2], turns).unwrap();
        content::add_text(&mut doc, 2, 120.0, 200.0, "Upright", 20.0, FontChoice::default(), [0, 0, 0]).unwrap();
        let c = content::page_content(&doc, 2).unwrap();
        let b = c.lines.iter().find(|l| l.text == "Upright").expect("text").bounds;
        assert!((b.x0 - 120.0).abs() < 4.0 && b.y0 > 196.0 && b.y1 < 232.0 && b.width() > b.height() * 2.0, "turns {turns}: {b:?}");
    }
}

#[test]
fn pictures_merge_and_signatures() {
    let _g = setup();
    let mut doc = images::merge_files(
        &[fixture("photo.jpg"), fixture("picture.png"), fixture("sample.pdf")],
        images::PaperSize::A4,
        24.0,
    )
    .unwrap();
    assert_eq!(doc.page_count(), 5);
    let jpeg = std::fs::metadata(fixture("photo.jpg")).unwrap().len() as usize;
    let size = images::merge_files(&[fixture("photo.jpg")], images::PaperSize::FitPicture, 0.0)
        .unwrap()
        .to_bytes()
        .unwrap()
        .len();
    assert!(size < jpeg + 4096, "JPEG must be embedded unchanged: {size} vs {jpeg}");

    let sig = images::signature_from_strokes(
        &[vec![(10.0, 40.0), (40.0, 10.0), (60.0, 50.0), (90.0, 20.0), (160.0, 35.0)]],
        [10, 30, 140],
    )
    .unwrap();
    let area = images::place_signature(&mut doc, 3, (200.0, 600.0), 150.0, &sig).unwrap();
    assert!(area.width() == 150.0);
    let fonts = images::script_fonts();
    let typed = images::signature_from_text("Alex Morgan", &fonts[0].1, [0, 0, 0]).unwrap();
    images::place_signature(&mut doc, 3, (400.0, 600.0), 150.0, &typed).unwrap();
    save(&reopen(&doc), "merged.pdf");
}

#[test]
fn compresses() {
    let _g = setup();
    let doc = images::merge_files(&[fixture("photo.jpg"), fixture("picture.png")], images::PaperSize::A4, 0.0).unwrap();
    let before = doc.to_bytes().unwrap();
    for level in [compress::Level::Light, compress::Level::Balanced, compress::Level::Strong] {
        let after = compress::compress(&before, level).unwrap();
        assert!(after.len() < before.len(), "{level:?}: {} -> {}", before.len(), after.len());
        println!("{level:?}: {} -> {}", before.len(), after.len());
        let d = Document::open(after, None).unwrap();
        assert_eq!(d.page_count(), 2);
        std::fs::write(out(&format!("compressed-{level:?}.pdf")), d.to_bytes().unwrap()).unwrap();
    }
    // Text documents must stay readable.
    let text = compress::compress(&sample().to_bytes().unwrap(), compress::Level::Strong).unwrap();
    assert!(content::page_text(&Document::open(text, None).unwrap(), 0).contains("Quarterly"));
}

#[test]
fn converts_to_and_from_word() {
    let _g = setup();
    convert::pdf_to_word_builtin(&sample(), &out("from-pdf.docx")).unwrap();
    // LibreOffice stands in for Word here to prove the file opens.
    let back = out("roundtrip.pdf");
    convert::word_to_pdf(&out("from-pdf.docx"), &back).unwrap();
    let doc = Document::open_path(&back).unwrap();
    let text: String = (0..doc.page_count()).map(|i| content::page_text(&doc, i)).collect();
    for needle in ["Quarterly Project Report", "booking system", "Hosting", "Terms and Conditions", "Appendix"] {
        assert!(text.contains(needle), "missing {needle}: {text}");
    }
    println!("round trip pages: {}", doc.page_count());
}
