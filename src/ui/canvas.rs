//! The page view: continuous scrolling pages and all direct manipulation.

use super::session::Session;
use super::theme::{self, ACCENT};
use eframe::egui::{self, Color32, CursorIcon, FontId, Key, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2, pos2, vec2};
use egui_phosphor::regular as icon;
use folio::content::{self, ObjectKind, PageContent, TextEdit, TextLine};
use folio::document::Rect as PageRect;
use folio::fonts::{self, Family, FontChoice};
use folio::images::{self, Picture};
use folio::pdfium;

/// Screen points per PDF point at 100%.
pub const BASE_SCALE: f32 = 96.0 / 72.0;
const GAP: f32 = 18.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    /// Read: drag to select and copy text.
    Read,
    Select,
    EditText,
    AddText,
    Highlight,
    Underline,
    Strikeout,
    Draw,
    Whiteout,
    Image,
    Sign,
    Crop,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Zoom {
    FitWidth,
    FitPage,
    Fixed(f32),
}

/// Tool settings shared with the tool bar.
pub struct ToolSettings {
    pub text_size: f32,
    pub text_color: [u8; 3],
    pub font: FontChoice,
    pub highlight: [u8; 3],
    pub pen: [u8; 3],
    pub pen_width: f32,
    pub paragraph_mode: bool,
}

impl Default for ToolSettings {
    fn default() -> Self {
        ToolSettings {
            text_size: 12.0,
            text_color: [0, 0, 0],
            font: FontChoice::default(),
            highlight: [255, 224, 51],
            pen: [24, 72, 200],
            pen_width: 2.0,
            paragraph_mode: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    Line(usize),
    Object(usize),
    Annot(usize),
}

#[derive(Clone, Copy)]
pub struct Selection {
    pub page: usize,
    pub target: Target,
    pub bounds: PageRect,
}

#[derive(Clone, Copy, PartialEq)]
enum Handle {
    Move,
    /// Corner: 0 top left, 1 top right, 2 bottom left, 3 bottom right.
    Resize(usize),
}

enum Drag {
    Item { handle: Handle, start: (f32, f32), now: (f32, f32) },
    /// A rubber band: text selection, highlight, whiteout, crop.
    Area { page: usize, from: (f32, f32), to: (f32, f32) },
    Stroke { page: usize, points: Vec<(f32, f32)> },
}

enum EditKind {
    Line(TextLine),
    Paragraph(Vec<TextLine>, Vec<usize>),
    New(f32, f32),
}

/// The text box floating over the page while typing.
struct Editing {
    page: usize,
    kind: EditKind,
    text: String,
    size: f32,
    color: [u8; 3],
    font: Option<FontChoice>,
    original: (String, f32, [u8; 3]),
    area: PageRect,
    needs_focus: bool,
}

#[derive(Default)]
pub struct Canvas {
    pub zoom: Option<Zoom>,
    pub current_page: usize,
    pub scroll_to: Option<usize>,
    /// Width of the scrolled content in the last frame.
    content_width: f32,
    pub selection: Option<Selection>,
    pub text_selection: Option<(usize, Vec<PageRect>, String)>,
    pub crop: Option<(usize, PageRect)>,
    pub pending_picture: Option<Picture>,
    pub matches: Vec<(usize, Vec<PageRect>)>,
    pub match_index: usize,
    pub scroll_to_match: bool,
    drag: Option<Drag>,
    editing: Option<Editing>,
    offset: Vec2,
    scale: f32,
    new_offset: Option<Vec2>,
}

/// What the canvas asks the application to do.
pub enum CanvasEvent {
    Error(String),
    Info(String),
    ToolChanged(Tool),
}

fn color32(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// Maps between a page on screen and view coordinates.
#[derive(Clone, Copy)]
struct Map {
    origin: Pos2,
    scale: f32,
}

impl Map {
    fn rect(&self, r: PageRect) -> Rect {
        Rect::from_min_max(self.pos((r.x0, r.y0)), self.pos((r.x1, r.y1)))
    }
    fn pos(&self, p: (f32, f32)) -> Pos2 {
        self.origin + vec2(p.0, p.1) * self.scale
    }
    fn view(&self, p: Pos2) -> (f32, f32) {
        let v = (p - self.origin) / self.scale;
        (v.x, v.y)
    }
}

fn hit_test(content: &PageContent, page_area: f32, p: (f32, f32)) -> Option<(Target, PageRect)> {
    for a in content.annots.iter().rev() {
        if a.bounds.contains(p.0, p.1) {
            return Some((Target::Annot(a.index), a.bounds));
        }
    }
    let pad = |r: PageRect, by: f32| PageRect { x0: r.x0 - by, y0: r.y0 - by, x1: r.x1 + by, y1: r.y1 + by };
    let line = content
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| pad(l.bounds, 1.5).contains(p.0, p.1))
        .min_by(|a, b| a.1.bounds.area().total_cmp(&b.1.bounds.area()));
    if let Some((i, l)) = line {
        return Some((Target::Line(i), l.bounds));
    }
    let candidates = content.objects.iter().filter(|o| pad(o.bounds, 3.0).contains(p.0, p.1));
    // Prefer the smallest item; page sized backgrounds only if nothing else.
    candidates
        .min_by(|a, b| {
            let key = |o: &content::ObjectItem| (o.bounds.area() > page_area * 0.85, o.bounds.area());
            let (ka, kb) = (key(a), key(b));
            ka.0.cmp(&kb.0).then(ka.1.total_cmp(&kb.1))
        })
        .filter(|o| o.bounds.area() <= page_area * 0.85 || o.kind == ObjectKind::Image)
        .map(|o| (Target::Object(o.index), o.bounds))
}

fn item_objects(content: &PageContent, target: Target) -> Vec<usize> {
    match target {
        Target::Line(i) => content.lines.get(i).map(|l| l.objects.clone()).unwrap_or_default(),
        Target::Object(i) => vec![i],
        Target::Annot(_) => Vec::new(),
    }
}

/// Finds the item of the same kind now occupying `bounds`.
fn find_again(content: &PageContent, target: Target, bounds: PageRect) -> Option<(Target, PageRect)> {
    let distance = |r: PageRect| (r.x0 - bounds.x0).abs() + (r.y0 - bounds.y0).abs() + (r.x1 - bounds.x1).abs() + (r.y1 - bounds.y1).abs();
    let found = match target {
        Target::Line(_) => content
            .lines
            .iter()
            .enumerate()
            .map(|(i, l)| (Target::Line(i), l.bounds))
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1))),
        Target::Object(_) => content
            .objects
            .iter()
            .map(|o| (Target::Object(o.index), o.bounds))
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1))),
        Target::Annot(_) => None,
    };
    found.filter(|f| distance(f.1) < 8.0)
}

fn handle_points(r: Rect) -> [Pos2; 4] {
    [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()]
}

fn resized(r: PageRect, corner: usize, dx: f32, dy: f32, keep_aspect: bool) -> PageRect {
    let mut out = r;
    if corner % 2 == 0 {
        out.x0 = (r.x0 + dx).min(r.x1 - 6.0);
    } else {
        out.x1 = (r.x1 + dx).max(r.x0 + 6.0);
    }
    if corner < 2 {
        out.y0 = (r.y0 + dy).min(r.y1 - 6.0);
    } else {
        out.y1 = (r.y1 + dy).max(r.y0 + 6.0);
    }
    if keep_aspect && r.width() > 0.0 && r.height() > 0.0 {
        let s = (out.width() / r.width()).max(out.height() / r.height());
        let (w, h) = (r.width() * s, r.height() * s);
        if corner % 2 == 0 {
            out.x0 = r.x1 - w;
        } else {
            out.x1 = r.x0 + w;
        }
        if corner < 2 {
            out.y0 = r.y1 - h;
        } else {
            out.y1 = r.y0 + h;
        }
    }
    out
}

pub struct CanvasContext<'a> {
    pub session: &'a mut Session,
    pub tool: Tool,
    pub settings: &'a mut ToolSettings,
    pub signature: Option<(&'a image::RgbaImage, egui::TextureId)>,
    pub events: Vec<CanvasEvent>,
}

impl Canvas {
    pub fn reset(&mut self) {
        let zoom = self.zoom;
        *self = Canvas { zoom, ..Default::default() };
    }

    /// Drops everything that refers to page content, e.g. after undo.
    pub fn clear_transient(&mut self) {
        self.selection = None;
        self.text_selection = None;
        self.editing = None;
        self.drag = None;
        self.crop = None;
        self.matches.clear();
    }

    pub fn zoom_percent(&self) -> f32 {
        self.scale / BASE_SCALE * 100.0
    }

    pub fn zoom_by(&mut self, factor: f32) {
        let now = self.scale / BASE_SCALE;
        self.zoom = Some(Zoom::Fixed((now * factor).clamp(0.1, 6.0)));
    }

    /// Applies whatever is being typed. Called before save and tool changes.
    pub fn commit_editing(&mut self, session: &mut Session, events: &mut Vec<CanvasEvent>) {
        let Some(e) = self.editing.take() else { return };
        let unchanged = e.text == e.original.0 && e.size == e.original.1 && e.color == e.original.2 && e.font.is_none();
        let empty_new = matches!(e.kind, EditKind::New(..)) && e.text.trim().is_empty();
        if unchanged || empty_new {
            return;
        }
        let edit = TextEdit {
            text: e.text.clone(),
            size: (e.size != e.original.1).then_some(e.size),
            color: (e.color != e.original.2).then_some(e.color),
            font: e.font,
        };
        let page = e.page;
        let result = session.change(|doc| match &e.kind {
            EditKind::Line(line) => content::edit_line(doc, page, line, &edit),
            EditKind::Paragraph(lines, members) => content::edit_paragraph(doc, page, lines, members, &edit),
            EditKind::New(x, y) => content::add_text(
                doc,
                page,
                *x,
                *y,
                &e.text,
                e.size,
                e.font.unwrap_or_default(),
                e.color,
            ),
        });
        if let Err(err) = result {
            events.push(CanvasEvent::Error(err.to_string()));
        }
    }

    fn start_edit(&mut self, cx: &mut CanvasContext, page: usize, index: usize) {
        let content = cx.session.content(page);
        let Some(line) = content.lines.get(index).cloned() else { return };
        if line.invisible {
            cx.events.push(CanvasEvent::Info(
                "This is the hidden text of a scanned page, so editing it will not change what you see.".into(),
            ));
        }
        let members = content::paragraph_of(&content.lines, index);
        let (kind, text, area) = if cx.settings.paragraph_mode && members.len() > 1 {
            let area = members.iter().map(|&i| content.lines[i].bounds).reduce(|a, b| a.union(&b)).unwrap_or(line.bounds);
            let text = content::join_paragraph(&content.lines, &members);
            (EditKind::Paragraph(content.lines.clone(), members), text, area)
        } else {
            (EditKind::Line(line.clone()), line.text.clone(), line.bounds)
        };
        let size = (line.size * 10.0).round() / 10.0;
        self.selection = None;
        self.editing = Some(Editing {
            page,
            kind,
            original: (text.clone(), size, line.color),
            text,
            size,
            color: line.color,
            font: None,
            area,
            needs_focus: true,
        });
    }

    fn start_new_text(&mut self, cx: &CanvasContext, page: usize, at: (f32, f32)) {
        let size = cx.settings.text_size;
        self.editing = Some(Editing {
            page,
            kind: EditKind::New(at.0, at.1 - size * 0.6),
            text: String::new(),
            size,
            color: cx.settings.text_color,
            font: Some(cx.settings.font),
            original: (String::new(), size, cx.settings.text_color),
            area: PageRect { x0: at.0, y0: at.1 - size * 0.6, x1: at.0 + 180.0, y1: at.1 + size * 0.7 },
            needs_focus: true,
        });
    }

    pub fn delete_selection(&mut self, session: &mut Session, events: &mut Vec<CanvasEvent>) {
        let Some(sel) = self.selection.take() else { return };
        let content = session.content(sel.page);
        let result = match sel.target {
            Target::Annot(index) => session.change(|d| content::delete_annot(d, sel.page, index)),
            target => {
                let objects = item_objects(&content, target);
                session.change(|d| content::delete_objects(d, sel.page, &objects))
            }
        };
        if let Err(e) = result {
            events.push(CanvasEvent::Error(e.to_string()));
        }
    }

    fn move_selection(&mut self, session: &mut Session, events: &mut Vec<CanvasEvent>, dx: f32, dy: f32) {
        let Some(sel) = self.selection else { return };
        if matches!(sel.target, Target::Annot(_)) {
            return;
        }
        let objects = item_objects(&session.content(sel.page), sel.target);
        match session.change(|d| content::move_objects(d, sel.page, &objects, dx, dy)) {
            Ok(()) => {
                let expected = sel.bounds.translate(dx, dy);
                self.selection = find_again(&session.content(sel.page), sel.target, expected)
                    .map(|(target, bounds)| Selection { page: sel.page, target, bounds });
            }
            Err(e) => events.push(CanvasEvent::Error(e.to_string())),
        }
    }

    fn keyboard(&mut self, ui: &Ui, cx: &mut CanvasContext) {
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (delete, escape, copy, nudge) = ui.input_mut(|i| {
            let step = if i.modifiers.shift { 10.0 } else { 1.0 };
            let mut nudge = (0.0, 0.0);
            if self.selection.is_some() {
                for (key, d) in [
                    (Key::ArrowLeft, (-1.0, 0.0)),
                    (Key::ArrowRight, (1.0, 0.0)),
                    (Key::ArrowUp, (0.0, -1.0)),
                    (Key::ArrowDown, (0.0, 1.0)),
                ] {
                    if i.consume_key(i.modifiers, key) {
                        nudge = (d.0 * step, d.1 * step);
                    }
                }
            }
            (
                i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
                i.key_pressed(Key::Escape),
                i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
                nudge,
            )
        });
        if delete {
            self.delete_selection(cx.session, &mut cx.events);
        }
        if escape {
            self.selection = None;
            self.text_selection = None;
            self.pending_picture = None;
            self.crop = None;
        }
        if copy && let Some((_, _, text)) = &self.text_selection {
            ui.ctx().copy_text(text.clone());
            cx.events.push(CanvasEvent::Info("Text copied".into()));
        }
        if nudge != (0.0, 0.0) {
            self.move_selection(cx.session, &mut cx.events, nudge.0, nudge.1);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, cx: &mut CanvasContext) {
        self.keyboard(ui, cx);
        let viewport = ui.available_rect_before_wrap();
        let count = cx.session.page_count();
        if count == 0 {
            return;
        }

        // Scale in screen points per PDF point.
        let max_w = cx.session.max_page_width();
        let zoom = self.zoom.unwrap_or(Zoom::FitWidth);
        let scale = match zoom {
            Zoom::FitWidth => ((viewport.width() - 2.0 * GAP - 12.0) / max_w).clamp(0.1, 2.2 * BASE_SCALE),
            Zoom::FitPage => {
                let (w, h) = cx.session.page_size(self.current_page.min(count - 1));
                ((viewport.width() - 2.0 * GAP) / w).min((viewport.height() - 2.0 * GAP) / h).max(0.05)
            }
            Zoom::Fixed(z) => z * BASE_SCALE,
        };
        // Ctrl + wheel or pinch zooms around the pointer; the buttons, fit
        // commands and window resizes zoom around the middle of the view.
        let mut scale = scale;
        let mut anchor = viewport.size() / 2.0;
        let (zoom_delta, pointer) = ui.input(|i| (i.zoom_delta(), i.pointer.hover_pos()));
        if zoom_delta != 1.0
            && let Some(mouse) = pointer.filter(|m| viewport.contains(*m))
        {
            let new = (scale / BASE_SCALE * zoom_delta).clamp(0.1, 6.0);
            self.zoom = Some(Zoom::Fixed(new));
            scale = new * BASE_SCALE;
            anchor = mouse - viewport.min;
            ui.ctx().request_repaint();
        }
        let old_scale = std::mem::replace(&mut self.scale, scale);

        // Page tops relative to the top of the content.
        let page_tops = |scale: f32| {
            let mut tops = Vec::with_capacity(count);
            let mut y = GAP;
            for i in 0..count {
                tops.push(y);
                y += cx.session.page_size(i).1 * scale + GAP;
            }
            (tops, y)
        };
        let (tops, height) = page_tops(scale);
        let content_size = vec2((max_w * scale + 2.0 * GAP).max(viewport.width()), height.max(viewport.height()));
        let old_width = std::mem::replace(&mut self.content_width, content_size.x);

        // Keep the point of the page under the anchor where it is on screen.
        if old_scale > 0.0 && (scale / old_scale - 1.0).abs() > 0.0001 {
            let (old_tops, _) = page_tops(old_scale);
            let at = self.offset + anchor;
            let page = old_tops.iter().rposition(|top| *top <= at.y).unwrap_or(0);
            // In PDF points: across from the centre line, and down from the page top.
            let x = (at.x - old_width / 2.0) / old_scale;
            let y = (at.y - old_tops[page]) / old_scale;
            self.new_offset = Some(vec2(content_size.x / 2.0 + x * scale, tops[page] + y * scale) - anchor);
        }

        if let Some(page) = self.scroll_to.take() {
            let top = tops.get(page.min(count - 1)).copied().unwrap_or(GAP) - GAP;
            self.new_offset = Some(vec2(self.offset.x, top));
            self.current_page = page.min(count - 1);
        }
        if std::mem::take(&mut self.scroll_to_match)
            && let Some((page, rects)) = self.matches.get(self.match_index)
            && let Some(r) = rects.first()
        {
            let top = tops[*page] + r.y0 * scale - viewport.height() * 0.35;
            self.new_offset = Some(vec2(self.offset.x, top.max(0.0)));
        }

        let mut area = egui::ScrollArea::both()
            .id_salt("canvas")
            .auto_shrink(false)
            .scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR | egui::scroll_area::ScrollSource::MOUSE_WHEEL);
        if let Some(offset) = self.new_offset.take() {
            area = area.scroll_offset(offset.max(Vec2::ZERO));
        }
        let output = area.show(ui, |ui| {
            let (content_rect, _) = ui.allocate_exact_size(content_size, Sense::hover());
            let clip = ui.clip_rect();
            let ppp = ui.ctx().pixels_per_point();
            let mut visible = count..0;
            let mut best = (0.0f32, self.current_page);
            for i in 0..count {
                let (w, h) = cx.session.page_size(i);
                let size = vec2(w, h) * scale;
                let origin = pos2(
                    content_rect.center().x - size.x / 2.0,
                    content_rect.top() + tops[i],
                );
                let rect = Rect::from_min_size(origin.round(), size);
                if !rect.intersects(clip) {
                    continue;
                }
                visible = visible.start.min(i)..visible.end.max(i + 1);
                let shown = rect.intersect(clip).height();
                if shown > best.0 + 1.0 {
                    best = (shown, i);
                }
                ui.painter().add(theme::shadow().as_shape(rect, egui::CornerRadius::same(2)));
                match cx.session.texture(ui.ctx(), i, scale * ppp, false) {
                    Some(tex) => {
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        ui.painter().image(tex, rect, uv, Color32::WHITE);
                    }
                    None => {
                        ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
                    }
                }
                self.page_interaction(ui, cx, i, rect, Map { origin: rect.min, scale });
            }
            if best.0 > 0.0 {
                self.current_page = best.1;
            }
            cx.session.trim_cache(visible);
        });
        self.offset = output.state.clamped_offset();
        self.editor_overlay(ui, cx, viewport, &tops, content_size);
    }

    fn page_interaction(&mut self, ui: &mut Ui, cx: &mut CanvasContext, page: usize, rect: Rect, map: Map) {
        let response = ui.interact(rect, ui.scope_id().with(("page", page)), Sense::click_and_drag());
        let painter = ui.painter_at(rect.expand(8.0));
        let tool = cx.tool;
        let pointer = response.interact_pointer_pos();
        let hover = response.hover_pos();
        let pressed_at = ui.input(|i| i.pointer.press_origin());
        let (page_w, page_h) = cx.session.page_size(page);
        let page_area = page_w * page_h;

        // Search matches and selected text.
        for (n, (match_page, rects)) in self.matches.iter().enumerate() {
            if *match_page == page {
                let alpha = if n == self.match_index { 130 } else { 60 };
                for r in rects {
                    painter.rect_filled(map.rect(*r), 2.0, Color32::from_rgba_unmultiplied(255, 140, 0, alpha));
                }
            }
        }
        if let Some((sel_page, rects, _)) = &self.text_selection
            && *sel_page == page
        {
            for r in rects {
                painter.rect_filled(map.rect(*r), 1.0, ACCENT.gamma_multiply(0.28));
            }
        }

        if let Some(cursor) = match tool {
            Tool::Read | Tool::Highlight | Tool::Underline | Tool::Strikeout => Some(CursorIcon::Text),
            Tool::AddText => Some(CursorIcon::Text),
            Tool::Draw | Tool::Whiteout | Tool::Crop => Some(CursorIcon::Crosshair),
            Tool::Image if self.pending_picture.is_some() => Some(CursorIcon::Crosshair),
            _ => None,
        } && response.hovered()
        {
            ui.ctx().set_cursor_icon(cursor);
        }

        // Press position in page coordinates for drags that start here.
        let drag_origin = pressed_at.or(pointer).map(|p| map.view(p));

        match tool {
            Tool::Select | Tool::EditText => {
                let content = cx.session.content(page);
                let hovered = hover.map(|p| map.view(p)).and_then(|p| hit_test(&content, page_area, p));
                let selected = self.selection.filter(|s| s.page == page);

                // Outline what a click would pick up.
                if let Some((target, bounds)) = hovered
                    && self.drag.is_none()
                    && self.editing.is_none()
                    && selected.is_none_or(|s| s.target != target)
                    && (tool == Tool::Select || matches!(target, Target::Line(_)))
                {
                    painter.rect_stroke(map.rect(bounds).expand(2.0), 3.0, Stroke::new(1.0, ACCENT.gamma_multiply(0.7)), StrokeKind::Outside);
                    ui.ctx().set_cursor_icon(if tool == Tool::EditText { CursorIcon::Text } else { CursorIcon::Grab });
                }

                if tool == Tool::EditText {
                    if response.clicked()
                        && let Some((Target::Line(i), _)) = pointer.and_then(|p| hit_test(&content, page_area, map.view(p)))
                    {
                        if self.editing.is_some() {
                            self.commit_editing(cx.session, &mut cx.events);
                        } else {
                            self.start_edit(cx, page, i);
                        }
                    }
                    return;
                }

                let resizable = selected.is_some_and(|s| matches!(s.target, Target::Object(_)));
                let handle_at = |p: Pos2| -> Option<Handle> {
                    let s = selected?;
                    let r = map.rect(s.bounds);
                    if resizable
                        && let Some(c) = handle_points(r).iter().position(|h| h.distance(p) < 9.0)
                    {
                        return Some(Handle::Resize(c));
                    }
                    r.expand(3.0).contains(p).then_some(Handle::Move)
                };
                if let Some(h) = hover.and_then(handle_at) {
                    ui.ctx().set_cursor_icon(match h {
                        Handle::Move => CursorIcon::Grab,
                        Handle::Resize(0 | 3) => CursorIcon::ResizeNwSe,
                        Handle::Resize(_) => CursorIcon::ResizeNeSw,
                    });
                }

                if response.double_clicked() {
                    if let Some((Target::Line(i), _)) = pointer.and_then(|p| hit_test(&content, page_area, map.view(p))) {
                        self.start_edit(cx, page, i);
                        return;
                    }
                } else if response.clicked() {
                    self.selection = pointer
                        .and_then(|p| hit_test(&content, page_area, map.view(p)))
                        .map(|(target, bounds)| Selection { page, target, bounds });
                }

                if response.drag_started_by(egui::PointerButton::Primary)
                    && let Some(start) = pressed_at
                {
                    let handle = handle_at(start).or_else(|| {
                        let (target, bounds) = hit_test(&content, page_area, map.view(start))?;
                        self.selection = Some(Selection { page, target, bounds });
                        Some(Handle::Move)
                    });
                    match handle {
                        Some(handle) => {
                            let v = map.view(start);
                            self.drag = Some(Drag::Item { handle, start: v, now: v });
                        }
                        None => self.selection = None,
                    }
                }

                // Live preview and release.
                if let Some(sel) = self.selection.filter(|s| s.page == page) {
                    let mut bounds = sel.bounds;
                    let mut finished = None;
                    if let Some(Drag::Item { handle, start, now }) = &mut self.drag {
                        if let Some(p) = pointer {
                            *now = map.view(p);
                        }
                        let (dx, dy) = (now.0 - start.0, now.1 - start.1);
                        bounds = match *handle {
                            Handle::Move => sel.bounds.translate(dx, dy),
                            Handle::Resize(c) => {
                                let image = content.objects.iter().any(|o| Target::Object(o.index) == sel.target && o.kind == ObjectKind::Image);
                                let free = ui.input(|i| i.modifiers.shift);
                                resized(sel.bounds, c, dx, dy, image && !free)
                            }
                        };
                        if bounds != sel.bounds {
                            // A ghost of the item follows the pointer.
                            if let Some(tex) = cx.session.texture(ui.ctx(), page, map.scale * ui.ctx().pixels_per_point(), false) {
                                let uv = Rect::from_min_max(
                                    pos2(sel.bounds.x0 / page_w, sel.bounds.y0 / page_h),
                                    pos2(sel.bounds.x1 / page_w, sel.bounds.y1 / page_h),
                                );
                                painter.image(tex, map.rect(bounds), uv, Color32::from_white_alpha(170));
                            }
                        }
                        if response.drag_stopped() {
                            finished = Some((*handle, dx, dy));
                        }
                    }
                    let r = map.rect(bounds).expand(1.0);
                    painter.rect_stroke(r, 2.0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
                    if matches!(sel.target, Target::Object(_)) {
                        for h in handle_points(r) {
                            painter.circle(h, 5.0, Color32::WHITE, Stroke::new(1.5, ACCENT));
                        }
                    }
                    if let Some((handle, dx, dy)) = finished {
                        self.drag = None;
                        if dx.abs() + dy.abs() > 0.8 {
                            match handle {
                                Handle::Move if !matches!(sel.target, Target::Annot(_)) => {
                                    self.move_selection(cx.session, &mut cx.events, dx, dy)
                                }
                                Handle::Resize(_) => {
                                    let objects = item_objects(&content, sel.target);
                                    match cx.session.change(|d| content::resize_objects(d, page, &objects, sel.bounds, bounds)) {
                                        Ok(()) => {
                                            self.selection = find_again(&cx.session.content(page), sel.target, bounds)
                                                .map(|(target, bounds)| Selection { page, target, bounds });
                                        }
                                        Err(e) => cx.events.push(CanvasEvent::Error(e.to_string())),
                                    }
                                }
                                Handle::Move => {}
                            }
                        }
                    } else if self.drag.is_none() && self.editing.is_none() {
                        self.selection_toolbar(ui, cx, sel, r);
                    }
                }
            }

            Tool::Read | Tool::Highlight | Tool::Underline | Tool::Strikeout | Tool::Whiteout | Tool::Crop => {
                if response.clicked() && tool == Tool::Read {
                    self.text_selection = None;
                }
                if response.drag_started_by(egui::PointerButton::Primary)
                    && let Some(from) = drag_origin
                {
                    self.drag = Some(Drag::Area { page, from, to: from });
                }
                let mut released = None;
                if let Some(Drag::Area { page: drag_page, from, to }) = &mut self.drag
                    && *drag_page == page
                {
                    if let Some(p) = pointer {
                        let v = map.view(p);
                        *to = (v.0.clamp(0.0, page_w), v.1.clamp(0.0, page_h));
                    }
                    if response.drag_stopped() {
                        released = Some((*from, *to));
                    }
                    let (from, to) = (*from, *to);
                    match tool {
                        Tool::Whiteout => {
                            painter.rect(map.rect(PageRect::from_points(from, to)), 0.0, Color32::from_white_alpha(230), Stroke::new(1.0, ACCENT), StrokeKind::Inside);
                        }
                        Tool::Crop => self.crop = Some((page, PageRect::from_points(from, to))),
                        _ => {
                            let (rects, text) = content::select_text(&cx.session.doc, page, from, to);
                            if tool == Tool::Read {
                                self.text_selection = Some((page, rects, text));
                            } else {
                                for r in &rects {
                                    painter.rect_filled(map.rect(*r), 1.0, color32(cx.settings.highlight).gamma_multiply(0.45));
                                }
                                if rects.is_empty() {
                                    painter.rect_stroke(map.rect(PageRect::from_points(from, to)), 0.0, Stroke::new(1.0, ACCENT), StrokeKind::Inside);
                                }
                            }
                        }
                    }
                }
                if let Some((from, to)) = released {
                    self.drag = None;
                    let area = PageRect::from_points(from, to);
                    let result = match tool {
                        Tool::Whiteout if area.width() > 2.0 && area.height() > 2.0 => {
                            Some(cx.session.change(|d| content::add_box(d, page, area, [255, 255, 255])))
                        }
                        Tool::Highlight | Tool::Underline | Tool::Strikeout => {
                            let (mut rects, _) = content::select_text(&cx.session.doc, page, from, to);
                            // Scanned pages have no text: mark the dragged box.
                            if rects.is_empty() && area.width() > 4.0 && area.height() > 4.0 {
                                rects.push(area);
                            }
                            let (subtype, color) = match tool {
                                Tool::Highlight => (pdfium::ANNOT_HIGHLIGHT, cx.settings.highlight),
                                Tool::Underline => (pdfium::ANNOT_UNDERLINE, cx.settings.pen),
                                _ => (pdfium::ANNOT_STRIKEOUT, [217, 45, 60]),
                            };
                            (!rects.is_empty())
                                .then(|| cx.session.change(|d| content::add_markup(d, page, subtype, &rects, color)))
                        }
                        _ => None,
                    };
                    if let Some(Err(e)) = result {
                        cx.events.push(CanvasEvent::Error(e.to_string()));
                    }
                }
                // The crop frame dims everything that will be cut off.
                if tool == Tool::Crop
                    && let Some((crop_page, r)) = self.crop
                    && crop_page == page
                {
                    let keep = map.rect(r);
                    let dim = Color32::from_black_alpha(110);
                    painter.rect_filled(Rect::from_min_max(rect.min, pos2(rect.right(), keep.top())), 0.0, dim);
                    painter.rect_filled(Rect::from_min_max(pos2(rect.left(), keep.bottom()), rect.max), 0.0, dim);
                    painter.rect_filled(Rect::from_min_max(pos2(rect.left(), keep.top()), keep.left_bottom()), 0.0, dim);
                    painter.rect_filled(Rect::from_min_max(keep.right_top(), pos2(rect.right(), keep.bottom())), 0.0, dim);
                    painter.rect_stroke(keep, 0.0, Stroke::new(1.5, ACCENT), StrokeKind::Outside);
                }
            }

            Tool::AddText => {
                if response.clicked()
                    && let Some(p) = pointer
                {
                    if self.editing.is_some() {
                        self.commit_editing(cx.session, &mut cx.events);
                    } else {
                        self.start_new_text(cx, page, map.view(p));
                    }
                }
            }

            Tool::Draw => {
                if response.drag_started_by(egui::PointerButton::Primary)
                    && let Some(from) = drag_origin
                {
                    self.drag = Some(Drag::Stroke { page, points: vec![from] });
                }
                let mut released = None;
                if let Some(Drag::Stroke { page: drag_page, points }) = &mut self.drag
                    && *drag_page == page
                {
                    if let Some(p) = pointer {
                        let v = map.view(p);
                        if points.last().is_none_or(|l| (l.0 - v.0).hypot(l.1 - v.1) > 0.6) {
                            points.push(v);
                        }
                    }
                    let line: Vec<Pos2> = points.iter().map(|&p| map.pos(p)).collect();
                    painter.add(Shape::line(line, Stroke::new(cx.settings.pen_width * map.scale, color32(cx.settings.pen))));
                    if response.drag_stopped() {
                        released = Some(points.clone());
                    }
                }
                if let Some(points) = released {
                    self.drag = None;
                    let (color, width) = (cx.settings.pen, cx.settings.pen_width);
                    if let Err(e) = cx.session.change(|d| content::add_stroke(d, page, &points, color, width)) {
                        cx.events.push(CanvasEvent::Error(e.to_string()));
                    }
                }
            }

            Tool::Image => {
                if let Some(picture) = &self.pending_picture {
                    let aspect = picture.height as f32 / picture.width.max(1) as f32;
                    let width = (picture.width as f32 * 0.75).min(page_w * 0.5);
                    let size = vec2(width, width * aspect) * map.scale;
                    if let Some(p) = hover {
                        painter.rect_stroke(Rect::from_center_size(p, size), 2.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
                    }
                    if response.clicked()
                        && let Some(p) = pointer
                    {
                        let c = map.view(p);
                        let half = (width / 2.0, width * aspect / 2.0);
                        let area = PageRect { x0: c.0 - half.0, y0: c.1 - half.1, x1: c.0 + half.0, y1: c.1 + half.1 };
                        let picture = self.pending_picture.take().unwrap();
                        self.place_and_select(cx, page, area, |d| images::place(d, page, area, &picture));
                    }
                }
            }

            Tool::Sign => {
                if let Some((signature, texture)) = cx.signature {
                    let width = 160.0f32.min(page_w * 0.4);
                    let height = width * signature.height() as f32 / signature.width().max(1) as f32;
                    if let Some(p) = hover {
                        let ghost = Rect::from_center_size(p, vec2(width, height) * map.scale);
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        painter.image(texture, ghost, uv, Color32::from_white_alpha(180));
                        painter.rect_stroke(ghost, 2.0, Stroke::new(1.0, ACCENT), StrokeKind::Outside);
                    }
                    if response.clicked()
                        && let Some(p) = pointer
                    {
                        let c = map.view(p);
                        let area = PageRect { x0: c.0 - width / 2.0, y0: c.1 - height / 2.0, x1: c.0 + width / 2.0, y1: c.1 + height / 2.0 };
                        let signature = signature.clone();
                        self.place_and_select(cx, page, area, |d| {
                            images::place_signature(d, page, c, width, &signature).map(|_| ())
                        });
                    }
                }
            }
        }
    }

    /// Adds a picture, then switches to the select tool with it selected so it
    /// can be nudged and resized straight away.
    fn place_and_select(
        &mut self,
        cx: &mut CanvasContext,
        page: usize,
        area: PageRect,
        f: impl FnOnce(&mut folio::document::Document) -> anyhow::Result<()>,
    ) {
        match cx.session.change(f) {
            Ok(()) => {
                let content = cx.session.content(page);
                self.selection = find_again(&content, Target::Object(0), area)
                    .map(|(target, bounds)| Selection { page, target, bounds });
                cx.events.push(CanvasEvent::ToolChanged(Tool::Select));
            }
            Err(e) => cx.events.push(CanvasEvent::Error(e.to_string())),
        }
    }

    fn selection_toolbar(&mut self, ui: &mut Ui, cx: &mut CanvasContext, sel: Selection, r: Rect) {
        let above = r.top() - 46.0 > ui.clip_rect().top();
        let at = if above { r.left_top() - vec2(0.0, 46.0) } else { r.left_bottom() + vec2(0.0, 10.0) };
        if !ui.clip_rect().expand(20.0).intersects(r) {
            return;
        }
        let mut delete = false;
        let mut edit = None;
        egui::Area::new(egui::Id::unique("selection-toolbar"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(4)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if let Target::Line(i) = sel.target
                            && theme::icon_button(ui, icon::PENCIL_SIMPLE, "Edit text (double click)", true).clicked()
                        {
                            edit = Some(i);
                        }
                        if theme::icon_button(ui, icon::TRASH, "Delete (Del)", true).clicked() {
                            delete = true;
                        }
                    });
                });
            });
        if delete {
            self.delete_selection(cx.session, &mut cx.events);
        }
        if let Some(i) = edit {
            self.start_edit(cx, sel.page, i);
        }
    }

    /// The floating text box and its formatting bar.
    fn editor_overlay(&mut self, ui: &mut Ui, cx: &mut CanvasContext, viewport: Rect, tops: &[f32], content_size: Vec2) {
        let Some(e) = &mut self.editing else { return };
        // The click that opened the box must not also count as a click outside.
        let just_opened = e.needs_focus;
        let scale = self.scale;
        let (page_w, _) = cx.session.page_size(e.page);
        let origin = pos2(
            viewport.left() + content_size.x / 2.0 - page_w * scale / 2.0 - self.offset.x,
            viewport.top() + tops.get(e.page).copied().unwrap_or(0.0) - self.offset.y,
        );
        let map = Map { origin, scale };
        let r = map.rect(e.area);
        let multiline = matches!(e.kind, EditKind::Paragraph(..) | EditKind::New(..));
        let font_px = (e.size * scale * 0.93).clamp(8.0, 96.0);
        let width = if matches!(e.kind, EditKind::Paragraph(..)) {
            r.width() + 14.0
        } else {
            (r.width() + 60.0).max(220.0)
        };

        let mut commit = false;
        let mut cancel = false;
        let mut delete = false;
        let color = color32(e.color);
        let dark_text = e.color.iter().map(|&c| c as u32).sum::<u32>() < 600;

        let text_area = egui::Area::new(egui::Id::unique("text-editor"))
            .order(egui::Order::Foreground)
            .fixed_pos(r.min - vec2(7.0, 4.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::NONE
                    .fill(if dark_text { Color32::WHITE } else { Color32::from_gray(60) })
                    .stroke(Stroke::new(1.5, ACCENT))
                    .corner_radius(4.0)
                    .inner_margin(egui::Margin::symmetric(6, 2))
                    .shadow(theme::shadow())
                    .show(ui, |ui| {
                        let edit = if multiline {
                            egui::TextEdit::multiline(&mut e.text).desired_rows(1)
                        } else {
                            egui::TextEdit::singleline(&mut e.text)
                        };
                        let hint = if matches!(e.kind, EditKind::New(..)) { "Type here…" } else { "" };
                        let response = ui.add(
                            edit.frame(egui::Frame::NONE)
                                .font(FontId::proportional(font_px))
                                .text_color(color)
                                .hint_text(hint)
                                .desired_width(width),
                        );
                        // A new floating box is first laid out invisibly, so
                        // keep asking until the focus sticks.
                        if e.needs_focus {
                            if ui.memory(|m| m.has_focus(response.id)) {
                                e.needs_focus = false;
                            } else {
                                response.request_focus();
                                ui.ctx().request_repaint();
                            }
                        }
                        if !multiline && response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            commit = true;
                        }
                    });
            });

        let bar_height = 48.0;
        let bar_pos = if r.top() - bar_height - 6.0 > viewport.top() {
            pos2(r.left() - 7.0, r.top() - bar_height - 6.0)
        } else {
            pos2(r.left() - 7.0, text_area.response.rect.bottom() + 8.0)
        };
        let bar = egui::Area::new(egui::Id::unique("text-format-bar"))
            .order(egui::Order::Foreground)
            .fixed_pos(bar_pos)
            .constrain_to(viewport)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let base = e.font.unwrap_or_else(|| match &e.kind {
                            EditKind::Line(l) => fonts::match_name(&l.font_name),
                            EditKind::Paragraph(lines, m) => fonts::match_name(&lines[m[0]].font_name),
                            EditKind::New(..) => FontChoice::default(),
                        });
                        let label = if e.font.is_some() { base.family.label() } else { "Original font" };
                        egui::ComboBox::from_id_salt("edit-font").selected_text(label).width(130.0).show_ui(ui, |ui| {
                            if !matches!(e.kind, EditKind::New(..))
                                && ui.selectable_label(e.font.is_none(), "Original font").clicked()
                            {
                                e.font = None;
                            }
                            for f in Family::ALL {
                                if ui.selectable_label(e.font.is_some_and(|c| c.family == f), f.label()).clicked() {
                                    e.font = Some(FontChoice { family: f, ..base });
                                }
                            }
                        });
                        ui.add(egui::DragValue::new(&mut e.size).range(4.0..=200.0).speed(0.25).suffix(" pt"));
                        let bold = e.font.is_some_and(|f| f.bold);
                        if ui.selectable_label(bold, icon::TEXT_B).on_hover_text("Bold").clicked() {
                            e.font = Some(FontChoice { bold: !base.bold, ..base });
                        }
                        let italic = e.font.is_some_and(|f| f.italic);
                        if ui.selectable_label(italic, icon::TEXT_ITALIC).on_hover_text("Italic").clicked() {
                            e.font = Some(FontChoice { italic: !base.italic, ..base });
                        }
                        ui.color_edit_button_srgb(&mut e.color);
                        ui.separator();
                        if theme::icon_button(ui, icon::CHECK, if multiline { "Apply" } else { "Apply (Enter)" }, true).clicked() {
                            commit = true;
                        }
                        if !matches!(e.kind, EditKind::New(..))
                            && theme::icon_button(ui, icon::TRASH, "Delete this text", true).clicked()
                        {
                            delete = true;
                        }
                        if theme::icon_button(ui, icon::X, "Cancel (Esc)", true).clicked() {
                            cancel = true;
                        }
                    });
                });
            });

        // A click anywhere else on the page applies the text.
        let clicked_outside = !just_opened
            && ui.input(|i| i.pointer.any_pressed())
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| {
                viewport.contains(p)
                    && !text_area.response.rect.contains(p)
                    && !bar.response.rect.contains(p)
            });
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            cancel = true;
        }
        if cancel {
            self.editing = None;
        } else if delete {
            if let Some(e) = &mut self.editing {
                e.text.clear();
            }
            self.commit_editing(cx.session, &mut cx.events);
        } else if commit || clicked_outside {
            self.commit_editing(cx.session, &mut cx.events);
        }
    }
}
