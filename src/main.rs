#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ui;

use eframe::egui;
use std::path::PathBuf;

fn fail(message: &str) {
    eprintln!("{message}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Folio PDF")
        .set_description(message)
        .show();
}

fn icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../assets/icon.png")).expect("bundled icon").into_rgba8();
    egui::IconData { width: img.width(), height: img.height(), rgba: img.into_raw() }
}

fn main() {
    let open = std::env::args_os().nth(1).map(PathBuf::from).map(|p| std::path::absolute(&p).unwrap_or(p));
    if let Err(e) = folio::pdfium::init() {
        return fail(&format!(
            "Folio could not start: {e:#}.\n\nKeep {} in the same folder as Folio.",
            folio::pdfium::library_name()
        ));
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Folio PDF")
            .with_app_id("folio-pdf")
            .with_inner_size([1280.0, 820.0])
            .with_maximized(true)
            .with_min_inner_size([980.0, 560.0])
            .with_drag_and_drop(true)
            .with_icon(icon()),
        centered: true,
        ..Default::default()
    };
    let result = eframe::run_native("Folio PDF", options, Box::new(|cc| Ok(Box::new(ui::App::new(cc, open)))));
    if let Err(e) = result {
        fail(&format!("Folio could not open its window: {e}"));
    }
}
