//! Modal windows.

use super::theme::{self, DANGER};
use eframe::egui::{self, Color32, ColorImage, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, pos2, vec2};
use egui_phosphor::regular as icon;
use folio::compress::Level;
use folio::images::{self, PaperSize};
use std::path::PathBuf;

/// Something that throws away the current document.
pub enum Next {
    Open(PathBuf),
    Adopt(Vec<u8>, String),
    Home,
    Quit,
}

#[derive(Clone, Copy, PartialEq)]
pub enum SplitMode {
    EveryPage,
    EveryN,
    Ranges,
}

#[derive(Clone, Copy, PartialEq)]
pub enum SignatureTab {
    Draw,
    Type,
    Picture,
}

pub struct SignatureDialog {
    pub tab: SignatureTab,
    strokes: Vec<Vec<(f32, f32)>>,
    name: String,
    fonts: Vec<(&'static str, Vec<u8>)>,
    font: usize,
    ink: [u8; 3],
    picture: Option<PathBuf>,
    remove_paper: bool,
    preview: Option<TextureHandle>,
    result: Option<image::RgbaImage>,
    error: Option<String>,
    stale: bool,
}

impl Default for SignatureDialog {
    fn default() -> Self {
        SignatureDialog {
            tab: SignatureTab::Draw,
            strokes: Vec::new(),
            name: String::new(),
            fonts: images::script_fonts(),
            font: 0,
            ink: [20, 40, 130],
            picture: None,
            remove_paper: true,
            preview: None,
            result: None,
            error: None,
            stale: true,
        }
    }
}

pub enum Dialog {
    Password { path: PathBuf, input: String, wrong: bool },
    Unsaved(Next),
    Combine { files: Vec<PathBuf>, paper: PaperSize, margin: bool, images_only: bool },
    Split { mode: SplitMode, every: usize, ranges: String },
    Compress { level: Level },
    Signature(Box<SignatureDialog>),
    Message { title: String, text: String },
}

/// What the user decided. The application carries it out.
pub enum Answer {
    Unlock(PathBuf, String),
    SaveThen(Next),
    DiscardThen(Next),
    Combine { files: Vec<PathBuf>, paper: PaperSize, margin: f32 },
    Split { mode: SplitMode, every: usize, ranges: String },
    Compress(Level),
    Signature(image::RgbaImage),
}

fn title(ui: &mut Ui, text: &str) {
    ui.label(theme::heading(text, 19.0));
    ui.add_space(6.0);
}

fn buttons(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(12.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 34.0),
        egui::Layout::right_to_left(egui::Align::Center),
        add,
    );
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn pick_combine_files(images_only: bool) -> Vec<PathBuf> {
    let d = rfd::FileDialog::new();
    let d = if images_only {
        d.set_title("Choose pictures").add_filter("Pictures", &["png", "jpg", "jpeg", "bmp"])
    } else {
        d.set_title("Choose PDFs or pictures").add_filter("PDF and pictures", &["pdf", "png", "jpg", "jpeg", "bmp"])
    };
    d.pick_files().unwrap_or_default()
}

/// Shows the dialog. Returns it again while it should stay open.
pub fn show(ctx: &egui::Context, dialog: Dialog) -> (Option<Dialog>, Option<Answer>) {
    let mut keep = true;
    let mut answer = None;
    let mut dialog = dialog;
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(egui::Margin::same(22)).corner_radius(14.0);
    let modal = egui::Modal::new(egui::Id::unique("modal")).frame(frame).show(ctx, |ui| {
        ui.set_width(match &dialog {
            Dialog::Signature(_) => 540.0,
            Dialog::Combine { .. } => 480.0,
            _ => 380.0,
        });
        match &mut dialog {
            Dialog::Password { path, input, wrong } => {
                title(ui, "Password required");
                ui.label(format!("{} is protected.", file_name(path)));
                let field = ui.add(egui::TextEdit::singleline(input).password(true).desired_width(f32::INFINITY));
                field.request_focus();
                if *wrong {
                    ui.colored_label(DANGER, "That password did not work.");
                }
                let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
                buttons(ui, |ui| {
                    if theme::primary_button(ui, "Open").clicked() || enter {
                        answer = Some(Answer::Unlock(path.clone(), input.clone()));
                        keep = false;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::Unsaved(_) => {
                title(ui, "Save your changes?");
                ui.label("Your edits will be lost if you don't save them.");
                let mut choice = None;
                buttons(ui, |ui| {
                    if theme::primary_button(ui, "Save").clicked() {
                        choice = Some(true);
                    }
                    if ui.button("Don't save").clicked() {
                        choice = Some(false);
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
                if let Some(save) = choice {
                    let Dialog::Unsaved(next) = std::mem::replace(&mut dialog, Dialog::Unsaved(Next::Home)) else {
                        unreachable!()
                    };
                    answer = Some(if save { Answer::SaveThen(next) } else { Answer::DiscardThen(next) });
                    keep = false;
                }
            }
            Dialog::Combine { files, paper, margin, images_only } => {
                title(ui, if *images_only { "Pictures to PDF" } else { "Merge files" });
                ui.label("Files are combined from top to bottom.");
                let mut change = None;
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        if files.is_empty() {
                            ui.label("No files yet.");
                        }
                        let count = files.len();
                        for (i, f) in files.iter().enumerate() {
                            ui.horizontal(|ui| {
                                let glyph = if images::is_picture(f) { icon::FILE_IMAGE } else { icon::FILE_PDF };
                                ui.label(format!("{glyph}  {}.", i + 1));
                                ui.allocate_ui(vec2(270.0, 20.0), |ui| {
                                    ui.set_min_width(270.0);
                                    ui.add(egui::Label::new(file_name(f)).truncate());
                                });
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if theme::icon_button(ui, icon::X, "Remove", true).clicked() {
                                        change = Some((i, 0));
                                    }
                                    if theme::icon_button(ui, icon::CARET_DOWN, "Move down", i + 1 < count).clicked() {
                                        change = Some((i, 1));
                                    }
                                    if theme::icon_button(ui, icon::CARET_UP, "Move up", i > 0).clicked() {
                                        change = Some((i, 2));
                                    }
                                });
                            });
                        }
                    });
                });
                match change {
                    Some((i, 0)) => {
                        files.remove(i);
                    }
                    Some((i, 1)) => files.swap(i, i + 1),
                    Some((i, _)) => files.swap(i, i - 1),
                    None => {}
                }
                if ui.button(format!("{}  Add files…", icon::PLUS)).clicked() {
                    files.extend(pick_combine_files(*images_only));
                }
                if files.iter().any(|f| images::is_picture(f)) {
                    ui.horizontal(|ui| {
                        ui.label("Picture pages:");
                        ui.selectable_value(paper, PaperSize::FitPicture, "Fit picture");
                        ui.selectable_value(paper, PaperSize::A4, "A4");
                        ui.selectable_value(paper, PaperSize::Letter, "Letter");
                    });
                    ui.checkbox(margin, "Add a white margin");
                }
                buttons(ui, |ui| {
                    ui.add_enabled_ui(!files.is_empty(), |ui| {
                        if theme::primary_button(ui, "Create PDF").clicked() {
                            answer = Some(Answer::Combine {
                                files: files.clone(),
                                paper: *paper,
                                margin: if *margin { 36.0 } else { 0.0 },
                            });
                            keep = false;
                        }
                    });
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::Split { mode, every, ranges } => {
                title(ui, "Split into several files");
                ui.radio_value(mode, SplitMode::EveryPage, "One file for each page");
                ui.horizontal(|ui| {
                    ui.radio_value(mode, SplitMode::EveryN, "A new file every");
                    ui.add(egui::DragValue::new(every).range(1..=10_000));
                    ui.label("pages");
                });
                ui.radio_value(mode, SplitMode::Ranges, "Page ranges (one file per range)");
                if ui
                    .add(egui::TextEdit::singleline(ranges).hint_text("1-3, 4-6, 9").desired_width(f32::INFINITY))
                    .gained_focus()
                {
                    *mode = SplitMode::Ranges;
                }
                buttons(ui, |ui| {
                    if theme::primary_button(ui, "Choose folder…").clicked() {
                        answer = Some(Answer::Split { mode: *mode, every: *every, ranges: ranges.clone() });
                        keep = false;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::Compress { level } => {
                title(ui, "Compress PDF");
                for (value, name, help) in [
                    (Level::Light, "Light", "Barely visible change to pictures"),
                    (Level::Balanced, "Balanced", "Good for email and WhatsApp"),
                    (Level::Strong, "Strong", "Smallest file, softer pictures"),
                ] {
                    ui.radio_value(level, value, name);
                    ui.label(egui::RichText::new(format!("      {help}")).weak().small());
                }
                buttons(ui, |ui| {
                    if theme::primary_button(ui, "Save smaller copy…").clicked() {
                        answer = Some(Answer::Compress(*level));
                        keep = false;
                    }
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::Signature(sig) => {
                signature_ui(ui, sig);
                buttons(ui, |ui| {
                    ui.add_enabled_ui(sig.result.is_some(), |ui| {
                        if theme::primary_button(ui, "Use signature").clicked() {
                            answer = sig.result.clone().map(Answer::Signature);
                            keep = false;
                        }
                    });
                    if ui.button("Cancel").clicked() {
                        keep = false;
                    }
                });
            }
            Dialog::Message { title: heading, text } => {
                title(ui, heading);
                ui.label(text.as_str());
                buttons(ui, |ui| {
                    if theme::primary_button(ui, "OK").clicked() {
                        keep = false;
                    }
                });
            }
        }
    });
    if modal.should_close() {
        keep = false;
    }
    (keep.then_some(dialog), answer)
}

fn signature_ui(ui: &mut Ui, sig: &mut SignatureDialog) {
    let p = theme::palette(ui);
    title(ui, "New signature");
    ui.horizontal(|ui| {
        for (tab, label) in [
            (SignatureTab::Draw, format!("{}  Draw", icon::SCRIBBLE)),
            (SignatureTab::Type, format!("{}  Type", icon::TEXT_T)),
            (SignatureTab::Picture, format!("{}  Picture", icon::IMAGE)),
        ] {
            if ui.selectable_label(sig.tab == tab, label).clicked() && sig.tab != tab {
                sig.tab = tab;
                sig.stale = true;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            for ink in [[190, 30, 40], [20, 40, 130], [15, 15, 15]] {
                if theme::swatch(ui, ink, sig.ink == ink).clicked() {
                    sig.ink = ink;
                    sig.stale = true;
                }
            }
        });
    });
    match sig.tab {
        SignatureTab::Draw => {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 190.0), Sense::click_and_drag());
            ui.painter().rect(rect, 10.0, Color32::WHITE, Stroke::new(1.0, p.border), StrokeKind::Inside);
            let base = rect.bottom() - 46.0;
            ui.painter().line_segment(
                [pos2(rect.left() + 28.0, base), pos2(rect.right() - 28.0, base)],
                Stroke::new(1.0, Color32::from_gray(205)),
            );
            ui.painter().text(
                pos2(rect.left() + 28.0, base + 16.0),
                egui::Align2::LEFT_CENTER,
                "Sign above with your mouse, pen or finger",
                egui::FontId::proportional(11.5),
                Color32::from_gray(140),
            );
            let local = |p: egui::Pos2| (p.x - rect.left(), p.y - rect.top());
            if response.drag_started()
                && let Some(p) = ui.input(|i| i.pointer.press_origin())
            {
                sig.strokes.push(vec![local(p)]);
            }
            if response.dragged()
                && let (Some(p), Some(stroke)) = (response.interact_pointer_pos(), sig.strokes.last_mut())
            {
                let q = local(rect.clamp(p));
                if stroke.last() != Some(&q) {
                    stroke.push(q);
                }
            }
            if response.drag_stopped() {
                sig.stale = true;
            }
            let ink = Color32::from_rgb(sig.ink[0], sig.ink[1], sig.ink[2]);
            for stroke in &sig.strokes {
                let points = stroke.iter().map(|&(x, y)| rect.min + vec2(x, y)).collect();
                ui.painter().add(egui::Shape::line(points, Stroke::new(2.6, ink)));
            }
            if ui.button(format!("{}  Clear", icon::ERASER)).clicked() {
                sig.strokes.clear();
                sig.stale = true;
            }
        }
        SignatureTab::Type => {
            let field = ui.add(egui::TextEdit::singleline(&mut sig.name).hint_text("Your name").desired_width(f32::INFINITY));
            if sig.name.is_empty() && ui.memory(|m| m.focused().is_none()) {
                field.request_focus();
            }
            sig.stale |= field.changed();
            ui.horizontal_wrapped(|ui| {
                for (i, (name, _)) in sig.fonts.iter().enumerate() {
                    if ui.selectable_label(sig.font == i, *name).clicked() {
                        sig.font = i;
                        sig.stale = true;
                    }
                }
            });
        }
        SignatureTab::Picture => {
            ui.horizontal(|ui| {
                if ui.button(format!("{}  Choose picture…", icon::FOLDER_OPEN)).clicked()
                    && let Some(path) = rfd::FileDialog::new().add_filter("Pictures", &["png", "jpg", "jpeg", "bmp"]).pick_file()
                {
                    sig.picture = Some(path);
                    sig.stale = true;
                }
                sig.stale |= ui.checkbox(&mut sig.remove_paper, "Make the paper transparent").changed();
            });
        }
    }

    if sig.stale {
        sig.stale = false;
        sig.error = None;
        let made = match sig.tab {
            SignatureTab::Draw if sig.strokes.is_empty() => None,
            SignatureTab::Draw => Some(images::signature_from_strokes(&sig.strokes, sig.ink)),
            SignatureTab::Type if sig.name.trim().is_empty() => None,
            SignatureTab::Type => sig
                .fonts
                .get(sig.font)
                .map(|(_, data)| images::signature_from_text(&sig.name, data, sig.ink)),
            SignatureTab::Picture => sig.picture.as_ref().map(|p| images::signature_from_picture(p, sig.remove_paper)),
        };
        sig.result = match made {
            Some(Ok(img)) => Some(img),
            Some(Err(e)) => {
                sig.error = Some(e.to_string());
                None
            }
            None => None,
        };
        sig.preview = sig.result.as_ref().filter(|_| sig.tab != SignatureTab::Draw).map(|img| {
            let color = ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw());
            ui.ctx().load_texture("signature-preview", color, TextureOptions::LINEAR)
        });
    }
    if sig.tab != SignatureTab::Draw {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 130.0), Sense::hover());
        ui.painter().rect(rect, 10.0, Color32::WHITE, Stroke::new(1.0, p.border), StrokeKind::Inside);
        if let Some(tex) = &sig.preview {
            let size = tex.resolution_vec2();
            let s = ((rect.width() - 24.0) / size.x).min((rect.height() - 20.0) / size.y).min(1.0);
            let at = egui::Rect::from_center_size(rect.center(), size * s);
            ui.painter().image(tex.id(), at, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        } else {
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "Preview", egui::FontId::proportional(13.0), Color32::from_gray(150));
        }
    }
    if let Some(e) = &sig.error {
        ui.colored_label(DANGER, e);
    }
}
