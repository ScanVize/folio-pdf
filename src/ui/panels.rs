//! Thumbnail side bar and the page organiser.

use super::session::Session;
use super::theme::{self, ACCENT};
use eframe::egui::{self, Color32, CornerRadius, CursorIcon, FontId, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use egui_phosphor::regular as icon;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq)]
pub enum PageAction {
    RotateLeft,
    RotateRight,
    Delete,
    Duplicate,
    Extract,
    BlankAfter,
}

/// Fits a page inside `area`, keeping its shape.
fn fit(area: Rect, page: (f32, f32)) -> Rect {
    let s = (area.width() / page.0).min(area.height() / page.1);
    Rect::from_center_size(area.center(), vec2(page.0, page.1) * s).round_ui_position()
}

trait RoundUi {
    fn round_ui_position(self) -> Self;
}

impl RoundUi for Rect {
    fn round_ui_position(self) -> Rect {
        Rect::from_min_max(self.min.round(), self.max.round())
    }
}

fn paint_page(ui: &Ui, session: &mut Session, index: usize, rect: Rect) {
    ui.painter().add(theme::shadow().as_shape(rect, CornerRadius::same(2)));
    let scale = rect.width() / session.page_size(index).0 * ui.ctx().pixels_per_point();
    match session.texture(ui.ctx(), index, scale, true) {
        Some(tex) => {
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter().image(tex, rect, uv, Color32::WHITE);
        }
        None => {
            ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
        }
    }
}

fn page_menu(ui: &mut Ui, action: &mut Option<PageAction>) {
    for (value, label) in [
        (PageAction::RotateRight, format!("{}  Rotate right", icon::ARROW_CLOCKWISE)),
        (PageAction::RotateLeft, format!("{}  Rotate left", icon::ARROW_COUNTER_CLOCKWISE)),
        (PageAction::Duplicate, format!("{}  Duplicate", icon::COPY)),
        (PageAction::BlankAfter, format!("{}  Blank page after", icon::FILE_PLUS)),
        (PageAction::Extract, format!("{}  Save as new PDF…", icon::EXPORT)),
        (PageAction::Delete, format!("{}  Delete", icon::TRASH)),
    ] {
        if ui.button(label).clicked() {
            *action = Some(value);
            ui.close();
        }
    }
}

pub struct SidebarResult {
    pub jump: Option<usize>,
    pub action: Option<(usize, PageAction)>,
}

pub fn thumbnails(ui: &mut Ui, session: &mut Session, current: usize, follow: bool) -> SidebarResult {
    let p = theme::palette(ui);
    let mut result = SidebarResult { jump: None, action: None };
    egui::ScrollArea::vertical().id_salt("thumbs").auto_shrink(false).show(ui, |ui| {
        ui.add_space(8.0);
        for i in 0..session.page_count() {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 168.0), Sense::click());
            if i == current && follow {
                ui.scroll_to_rect(rect, None);
            }
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let area = Rect::from_min_max(rect.min + vec2(20.0, 8.0), rect.max - vec2(20.0, 26.0));
            let page = fit(area, session.page_size(i));
            if response.hovered() {
                ui.painter().rect_filled(rect.shrink2(vec2(8.0, 1.0)), 10.0, p.hover);
            }
            paint_page(ui, session, i, page);
            if i == current {
                ui.painter().rect_stroke(page.expand(2.0), 3.0, Stroke::new(2.0, ACCENT), StrokeKind::Outside);
            }
            ui.painter().text(
                pos2(rect.center().x, rect.bottom() - 12.0),
                egui::Align2::CENTER_CENTER,
                i + 1,
                FontId::proportional(11.5),
                if i == current { p.accent_text } else { p.muted },
            );
            if response.clicked() {
                result.jump = Some(i);
            }
            let mut action = None;
            response.context_menu(|ui| page_menu(ui, &mut action));
            if let Some(a) = action {
                result.action = Some((i, a));
            }
        }
    });
    result
}

#[derive(Default)]
pub struct Organizer {
    pub selected: BTreeSet<usize>,
    anchor: usize,
    dragging: bool,
}

pub struct OrganizerResult {
    pub open: Option<usize>,
    pub action: Option<PageAction>,
    /// Move the selected pages before this index.
    pub move_to: Option<usize>,
}

impl Organizer {
    pub fn show(&mut self, ui: &mut Ui, session: &mut Session) -> OrganizerResult {
        let p = theme::palette(ui);
        let mut result = OrganizerResult { open: None, action: None, move_to: None };
        let count = session.page_count();
        self.selected.retain(|&i| i < count);
        let (cell_w, cell_h) = (184.0, 240.0);
        egui::ScrollArea::vertical().id_salt("organizer").auto_shrink(false).show(ui, |ui| {
            let width = ui.available_width() - 16.0;
            let columns = ((width / cell_w) as usize).max(1);
            let rows = count.div_ceil(columns);
            let (grid, background) = ui.allocate_exact_size(
                vec2(ui.available_width(), rows as f32 * cell_h + 40.0),
                Sense::click(),
            );
            if background.clicked() {
                self.selected.clear();
            }
            let left = grid.left() + (grid.width() - columns as f32 * cell_w) / 2.0;
            let cell = |i: usize| {
                Rect::from_min_size(
                    pos2(left + (i % columns) as f32 * cell_w, grid.top() + 16.0 + (i / columns) as f32 * cell_h),
                    vec2(cell_w, cell_h),
                )
            };
            for i in 0..count {
                let rect = cell(i).shrink(8.0);
                let response = ui.interact(rect, ui.scope_id().with(("card", i)), Sense::click_and_drag());
                if response.drag_started() {
                    if !self.selected.contains(&i) {
                        self.selected = [i].into();
                        self.anchor = i;
                    }
                    self.dragging = true;
                }
                if response.clicked() {
                    let m = ui.input(|i| i.modifiers);
                    if m.shift {
                        let (a, b) = (self.anchor.min(i), self.anchor.max(i));
                        self.selected.extend(a..=b);
                    } else if m.command {
                        if !self.selected.remove(&i) {
                            self.selected.insert(i);
                        }
                        self.anchor = i;
                    } else {
                        self.selected = [i].into();
                        self.anchor = i;
                    }
                }
                if response.double_clicked() {
                    result.open = Some(i);
                }
                let mut action = None;
                response.context_menu(|ui| {
                    if !self.selected.contains(&i) {
                        self.selected = [i].into();
                        self.anchor = i;
                    }
                    page_menu(ui, &mut action);
                });
                if action.is_some() {
                    result.action = action;
                }
                if !ui.is_rect_visible(rect) {
                    continue;
                }
                let selected = self.selected.contains(&i);
                let fill = if selected {
                    p.accent_soft
                } else if response.hovered() {
                    p.hover
                } else {
                    p.panel
                };
                ui.painter().rect(
                    rect,
                    12.0,
                    fill,
                    Stroke::new(if selected { 1.5 } else { 1.0 }, if selected { ACCENT } else { p.border }),
                    StrokeKind::Inside,
                );
                let area = Rect::from_min_max(rect.min + vec2(14.0, 14.0), rect.max - vec2(14.0, 34.0));
                paint_page(ui, session, i, fit(area, session.page_size(i)));
                ui.painter().text(
                    pos2(rect.center().x, rect.bottom() - 17.0),
                    egui::Align2::CENTER_CENTER,
                    format!("Page {}", i + 1),
                    FontId::proportional(12.0),
                    if selected { p.accent_text } else { p.muted },
                );
                if selected {
                    let c = rect.right_top() + vec2(-18.0, 18.0);
                    ui.painter().circle_filled(c, 11.0, ACCENT);
                    ui.painter().text(c, egui::Align2::CENTER_CENTER, icon::CHECK, FontId::proportional(13.0), Color32::WHITE);
                }
            }

            if self.dragging {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                let pointer = ui.input(|i| i.pointer.interact_pos());
                let target = pointer.and_then(|pos| {
                    (0..count).find(|&i| cell(i).contains(pos)).map(|i| {
                        let after = pos.x > cell(i).center().x;
                        (i + usize::from(after), i, after)
                    })
                });
                if let Some((_, i, after)) = target {
                    let c = cell(i);
                    let x = if after { c.right() } else { c.left() };
                    ui.painter().line_segment(
                        [pos2(x, c.top() + 12.0), pos2(x, c.bottom() - 12.0)],
                        Stroke::new(4.0, ACCENT),
                    );
                }
                if let Some(pos) = pointer {
                    let badge = Rect::from_min_size(pos + vec2(12.0, 12.0), vec2(86.0, 28.0));
                    ui.painter().rect_filled(badge, 8.0, ACCENT);
                    let n = self.selected.len();
                    let label = if n == 1 { "1 page".to_string() } else { format!("{n} pages") };
                    ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, label, theme::bold(12.5), Color32::WHITE);
                    // Scroll while dragging near the top or bottom.
                    let view = ui.clip_rect();
                    if pos.y < view.top() + 40.0 {
                        ui.scroll_with_delta(vec2(0.0, 12.0));
                        ui.ctx().request_repaint();
                    } else if pos.y > view.bottom() - 40.0 {
                        ui.scroll_with_delta(vec2(0.0, -12.0));
                        ui.ctx().request_repaint();
                    }
                }
                if ui.input(|i| i.pointer.any_released()) {
                    self.dragging = false;
                    result.move_to = target.map(|t| t.0);
                }
            }
        });
        result
    }
}
