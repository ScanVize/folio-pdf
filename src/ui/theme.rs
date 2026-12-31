//! Colours, fonts and the small set of custom widgets Folio is built from.

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Response,
    RichText, Sense, Shadow, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use std::sync::Arc;

pub const ACCENT: Color32 = Color32::from_rgb(0x4F, 0x5D, 0xE8);
pub const DANGER: Color32 = Color32::from_rgb(0xD9, 0x3F, 0x4C);

#[derive(Clone, Copy)]
pub struct Palette {
    pub canvas: Color32,
    pub panel: Color32,
    pub subtle: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent_soft: Color32,
    pub accent_text: Color32,
}

pub fn palette(ui: &Ui) -> Palette {
    palette_for(ui.visuals().dark_mode)
}

pub fn palette_for(dark: bool) -> Palette {
    let c = Color32::from_rgb;
    if dark {
        Palette {
            canvas: c(0x15, 0x16, 0x1A),
            panel: c(0x1F, 0x21, 0x27),
            subtle: c(0x28, 0x2B, 0x33),
            hover: c(0x31, 0x34, 0x3E),
            border: c(0x32, 0x35, 0x3F),
            text: c(0xE8, 0xE9, 0xED),
            muted: c(0x9A, 0x9E, 0xAB),
            accent_soft: c(0x2D, 0x31, 0x57),
            accent_text: c(0xB7, 0xBE, 0xFF),
        }
    } else {
        Palette {
            canvas: c(0xEC, 0xEE, 0xF3),
            panel: c(0xFF, 0xFF, 0xFF),
            subtle: c(0xF4, 0xF5, 0xF8),
            hover: c(0xEC, 0xEE, 0xF4),
            border: c(0xE2, 0xE4, 0xEB),
            text: c(0x1C, 0x1F, 0x27),
            muted: c(0x6A, 0x70, 0x7E),
            accent_soft: c(0xE9, 0xEB, 0xFD),
            accent_text: c(0x3A, 0x46, 0xC4),
        }
    }
}

pub fn shadow() -> Shadow {
    Shadow { offset: [0, 3], blur: 14, spread: 0, color: Color32::from_black_alpha(36) }
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    // Use the Windows UI font when present.
    let mut bold_name = None;
    if let Some(data) = folio::fonts::read_system_font("segoeui.ttf") {
        fonts.font_data.insert("ui".into(), Arc::new(FontData::from_owned(data)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui".into());
    }
    if let Some(data) = folio::fonts::read_system_font("seguisb.ttf")
        .or_else(|| folio::fonts::read_system_font("LiberationSans-Bold.ttf"))
    {
        fonts.font_data.insert("ui-bold".into(), Arc::new(FontData::from_owned(data)));
        bold_name = Some("ui-bold".to_string());
    }
    let mut bold = fonts.families[&FontFamily::Proportional].clone();
    if let Some(name) = bold_name {
        bold.insert(0, name);
    }
    fonts.families.insert(FontFamily::Name("bold".into()), bold);
    ctx.set_fonts(fonts);
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn heading(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text.into()).font(bold(size))
}

pub fn apply(ctx: &egui::Context, dark: bool) {
    let p = palette_for(dark);
    let mut style = egui::Style::default();
    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.panel;
    v.window_fill = p.panel;
    v.extreme_bg_color = if dark { p.canvas } else { Color32::WHITE };
    v.faint_bg_color = p.subtle;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(10);
    v.window_shadow = Shadow { offset: [0, 10], blur: 36, spread: 0, color: Color32::from_black_alpha(60) };
    v.popup_shadow = shadow();
    v.selection.bg_fill = ACCENT.gamma_multiply(if dark { 0.55 } else { 0.28 });
    v.selection.stroke = Stroke::new(1.0, p.accent_text);
    v.hyperlink_color = p.accent_text;
    v.slider_trailing_fill = true;
    let widgets = [
        (&mut v.widgets.noninteractive, p.panel, p.border),
        (&mut v.widgets.inactive, p.subtle, p.border),
        (&mut v.widgets.hovered, p.hover, p.border),
        (&mut v.widgets.active, p.accent_soft, ACCENT),
        (&mut v.widgets.open, p.hover, p.border),
    ];
    for (w, fill, line) in widgets {
        w.bg_fill = fill;
        w.weak_bg_fill = fill;
        w.bg_stroke = Stroke::new(1.0, line);
        w.fg_stroke.color = p.text;
        w.corner_radius = CornerRadius::same(8);
        w.expansion = 0.0;
    }
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    style.visuals = v;
    style.spacing.item_spacing = vec2(8.0, 8.0);
    style.spacing.button_padding = vec2(12.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.menu_margin = Margin::same(8);
    style.spacing.window_margin = Margin::same(20);
    style.spacing.scroll = egui::style::ScrollStyle::floating();
    style.interaction.selectable_labels = false;
    use egui::TextStyle as T;
    style.text_styles = [
        (T::Small, FontId::proportional(11.5)),
        (T::Body, FontId::proportional(14.0)),
        (T::Button, FontId::proportional(14.0)),
        (T::Heading, bold(20.0)),
        (T::Monospace, FontId::monospace(13.0)),
    ]
    .into();
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|s| *s = style.clone());
}

/// A square button showing only an icon.
pub fn icon_button(ui: &mut Ui, icon: &str, tooltip: &str, enabled: bool) -> Response {
    let p = palette(ui);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(32.0), sense);
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.hover);
    }
    let color = if enabled { p.text } else { p.muted.gamma_multiply(0.45) };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, icon, FontId::proportional(18.0), color);
    response.on_hover_text(tooltip)
}

/// Icon with a small caption below, used in tool bars.
pub fn tool_button(ui: &mut Ui, icon: &str, label: &str, selected: bool, tooltip: &str) -> Response {
    let p = palette(ui);
    let galley = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(11.0), p.text);
    let width = (galley.size().x + 16.0).max(56.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 46.0), Sense::click());
    let (fill, color) = if selected {
        (p.accent_soft, p.accent_text)
    } else if response.hovered() {
        (p.hover, p.text)
    } else {
        (Color32::TRANSPARENT, p.text)
    };
    ui.painter().rect_filled(rect, 9.0, fill);
    ui.painter().text(
        pos2(rect.center().x, rect.top() + 16.0),
        egui::Align2::CENTER_CENTER,
        icon,
        FontId::proportional(19.0),
        color,
    );
    ui.painter().text(
        pos2(rect.center().x, rect.bottom() - 10.0),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(11.0),
        color,
    );
    if tooltip.is_empty() { response } else { response.on_hover_text(tooltip) }
}

/// The filled call-to-action button.
pub fn primary_button(ui: &mut Ui, text: &str) -> Response {
    ui.add(
        egui::Button::new(RichText::new(text).color(Color32::WHITE).font(bold(14.0)))
            .fill(ACCENT)
            .stroke(Stroke::NONE)
            .min_size(vec2(84.0, 32.0)),
    )
}

/// A large clickable card with an icon, a title and one line of help.
pub fn action_card(ui: &mut Ui, size: Vec2, icon: &str, tint: Color32, title: &str, detail: &str, enabled: bool) -> Response {
    let p = palette(ui);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    let hover = enabled && response.hovered();
    if hover {
        ui.painter().add(shadow().as_shape(rect, CornerRadius::same(14)));
    }
    ui.painter().rect(
        rect,
        14.0,
        p.panel,
        Stroke::new(1.0, if hover { ACCENT } else { p.border }),
        StrokeKind::Inside,
    );
    let badge = egui::Rect::from_min_size(rect.min + vec2(16.0, 16.0), Vec2::splat(40.0));
    ui.painter().rect_filled(badge, 10.0, tint.gamma_multiply(0.14));
    ui.painter().text(badge.center(), egui::Align2::CENTER_CENTER, icon, FontId::proportional(22.0), tint);
    let fade = if enabled { 1.0 } else { 0.45 };
    ui.painter().text(
        rect.min + vec2(16.0, 70.0),
        egui::Align2::LEFT_TOP,
        title,
        bold(15.0),
        p.text.gamma_multiply(fade),
    );
    let galley = ui.painter().layout(detail.to_string(), FontId::proportional(12.0), p.muted.gamma_multiply(fade), size.x - 32.0);
    ui.painter().galley(rect.min + vec2(16.0, 93.0), galley, p.muted);
    response
}

/// Round colour chip.
pub fn swatch(ui: &mut Ui, color: [u8; 3], selected: bool) -> Response {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    ui.painter().circle_filled(rect.center(), 8.0, Color32::from_rgb(color[0], color[1], color[2]));
    ui.painter().circle_stroke(rect.center(), 8.0, Stroke::new(1.0, p.border));
    if selected {
        ui.painter().circle_stroke(rect.center(), 10.5, Stroke::new(2.0, ACCENT));
    }
    response
}
