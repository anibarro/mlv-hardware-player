//! The look of the window: colours, type and the few controls egui lacks.
//!
//! Everything is a neutral grey, because a tinted interface changes how the
//! colours of the picture next to it are seen. Red marks the position only.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Mesh, Pos2, Rect, Response, Sense, Shadow, Shape,
    Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use std::ops::RangeInclusive;
use std::sync::Arc;

pub const ACCENT: Color32 = Color32::from_rgb(0xff, 0x5d, 0x4d);
pub const WARNING: Color32 = Color32::from_rgb(0xf2, 0xb8, 0x4b);
pub const PANEL: Color32 = Color32::from_gray(24);
pub const TEXT: Color32 = Color32::from_gray(232);
pub const DIM: Color32 = Color32::from_gray(158);
const FLOATING: Color32 = Color32::from_rgba_premultiplied(21, 21, 21, 232);
const EDGE: Color32 = Color32::from_rgba_premultiplied(24, 24, 24, 24);
const FIELD: Color32 = Color32::from_gray(38);

/// Glyphs of the Phosphor icon font.
pub mod icon {
    pub const PLAY: &str = "\u{e3d0}";
    pub const PAUSE: &str = "\u{e39e}";
    pub const PREVIOUS: &str = "\u{e5a4}";
    pub const NEXT: &str = "\u{e5a6}";
    pub const STEP_BACK: &str = "\u{e138}";
    pub const STEP_FORWARD: &str = "\u{e13a}";
    pub const REPEAT: &str = "\u{e3f6}";
    pub const SOUND: &str = "\u{e44a}";
    pub const MUTED: &str = "\u{e45a}";
    pub const OPEN: &str = "\u{e256}";
    pub const INFO: &str = "\u{e2ce}";
    pub const ADJUST: &str = "\u{e434}";
    pub const FULL_SCREEN: &str = "\u{e1d0}";
    pub const LEAVE_FULL_SCREEN: &str = "\u{e1ce}";
    pub const WARNING: &str = "\u{e4e0}";
}

fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mut add = |name: &str, data: &'static [u8]| {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(data)));
    };
    add("Inter", include_bytes!("../assets/fonts/Inter-Regular.ttf"));
    add("Inter SemiBold", include_bytes!("../assets/fonts/Inter-SemiBold.ttf"));
    add("Phosphor", include_bytes!("../assets/fonts/Phosphor-Regular.ttf"));
    add("Phosphor Fill", include_bytes!("../assets/fonts/Phosphor-Fill.ttf"));
    // The built-in fonts stay behind ours for characters that Inter lacks.
    let rest = fonts.families[&FontFamily::Proportional].clone();
    let with = |first: &str| std::iter::once(first.to_owned()).chain(rest.iter().cloned()).collect::<Vec<_>>();
    fonts.families.insert(FontFamily::Proportional, with("Inter"));
    fonts.families.insert(FontFamily::Name("semibold".into()), with("Inter SemiBold"));
    fonts.families.insert(FontFamily::Name("icons".into()), vec!["Phosphor".into(), "Phosphor Fill".into()]);
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        use egui::TextStyle::{Body, Button, Heading, Small};
        for (style, size) in [(Body, 13.0), (Button, 13.0), (Small, 11.5)] {
            s.text_styles.insert(style, FontId::proportional(size));
        }
        s.text_styles.insert(Heading, semibold(14.0));
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(12.0, 5.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.menu_margin = egui::Margin::same(6);
        s.interaction.selectable_labels = false;

        let v = &mut s.visuals;
        v.panel_fill = PANEL;
        v.window_fill = Color32::from_gray(32);
        v.window_stroke = Stroke::new(1.0, Color32::from_gray(56));
        v.menu_corner_radius = CornerRadius::same(10);
        v.popup_shadow = shadow();
        v.extreme_bg_color = Color32::from_gray(16);
        v.selection.bg_fill = Color32::from_gray(78);
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke.color = TEXT;
        w.noninteractive.bg_stroke.color = Color32::from_gray(44);
        for (w, fill, text) in [
            (&mut w.inactive, FIELD, TEXT),
            (&mut w.hovered, Color32::from_gray(52), Color32::WHITE),
            (&mut w.active, Color32::from_gray(66), Color32::WHITE),
            (&mut w.open, Color32::from_gray(52), Color32::WHITE),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::NONE;
            w.fg_stroke.color = text;
            w.expansion = 0.0;
            w.corner_radius = CornerRadius::same(7);
        }
    });
}

fn shadow() -> Shadow {
    Shadow { offset: [0, 6], blur: 24, spread: 0, color: Color32::from_black_alpha(110) }
}

/// Background of everything that lies over the picture.
pub fn floating() -> egui::Frame {
    egui::Frame::NONE.fill(FLOATING).stroke(Stroke::new(1.0, EDGE)).corner_radius(14).shadow(shadow())
}

/// Outline for keyboard users.
fn focus_ring(ui: &Ui, r: &Response, rect: Rect, radius: f32) {
    if r.has_focus() {
        ui.painter().rect_stroke(rect, radius, Stroke::new(1.5, Color32::from_gray(200)), StrokeKind::Inside);
    }
}

pub fn icon_button(ui: &mut Ui, icon: &str, name: &str, on: bool, size: Vec2) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, name));
    let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.1);
    let press = if r.is_pointer_button_down_on() { 14.0 } else { 0.0 };
    let fill = if on { 34.0 } else { 0.0 } + 24.0 * hot + press;
    ui.painter().rect_filled(rect, 9.0, Color32::from_white_alpha(fill as u8));
    let color = if on || r.hovered() { Color32::WHITE } else { Color32::from_gray(205) };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, icons(20.0), color);
    focus_ring(ui, &r, rect, 9.0);
    r.on_hover_text(name)
}

/// The round play button.
pub fn play_button(ui: &mut Ui, playing: bool, size: f32) -> Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, if playing { "Pause" } else { "Play" }));
    let hot = ui.ctx().animate_bool_with_time(r.id, r.hovered(), 0.1);
    ui.painter().circle_filled(rect.center(), size * 0.5, Color32::from_gray(232 + (23.0 * hot) as u8));
    let icon = if playing { icon::PAUSE } else { icon::PLAY };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, icons(size * 0.5), Color32::from_gray(18));
    focus_ring(ui, &r, rect.expand(3.0), size);
    r.on_hover_text("Play or pause (Space)")
}

/// White button for the one thing to do next.
pub fn main_button(ui: &mut Ui, text: &str) -> Response {
    let text = egui::RichText::new(text).font(semibold(14.0)).color(Color32::from_gray(18));
    ui.add(egui::Button::new(text).fill(Color32::from_gray(238)).corner_radius(10).min_size(vec2(132.0, 40.0)))
}

/// Paint of a slider's line.
pub enum Line<'a> {
    /// Filled from here to the handle.
    From(f32),
    /// Colours from left to right.
    Colors(&'a [Color32]),
}

/// A thin slider over 0..=1. Returns the position it is dragged to.
pub fn slider(ui: &mut Ui, name: &str, width: f32, at: f32, line: Line) -> (Response, Option<f32>) {
    let (rect, r) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click_and_drag());
    let enabled = ui.is_enabled();
    r.widget_info(|| WidgetInfo::slider(enabled, at as f64, name));
    let knob = 6.0;
    let bar = Rect::from_center_size(rect.center(), vec2(width - 2.0 * knob, 3.0));
    let x = |t: f32| bar.left() + bar.width() * t.clamp(0.0, 1.0);
    let p = ui.painter();
    match line {
        Line::From(start) => {
            p.rect_filled(bar, 1.5, Color32::from_white_alpha(38));
            let (a, b) = (x(start.min(at)), x(start.max(at)));
            p.rect_filled(Rect::from_x_y_ranges(a..=b, bar.y_range()), 1.5, Color32::from_gray(205));
        }
        Line::Colors(c) => {
            let mut m = Mesh::default();
            for (i, color) in c.iter().enumerate() {
                let x = x(i as f32 / (c.len() - 1) as f32);
                m.colored_vertex(pos2(x, bar.top()), *color);
                m.colored_vertex(pos2(x, bar.bottom()), *color);
                if let Some(i) = (2 * i as u32).checked_sub(2) {
                    m.add_triangle(i, i + 1, i + 2);
                    m.add_triangle(i + 1, i + 2, i + 3);
                }
            }
            p.add(Shape::mesh(m));
        }
    }
    let grow = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.dragged(), 0.1);
    p.circle(pos2(x(at), bar.center().y), knob - 0.5 + grow, Color32::from_gray(240), Stroke::new(2.0, PANEL));
    focus_ring(ui, &r, rect, 6.0);
    let to = r.interact_pointer_pos().filter(|_| r.dragged() || r.clicked()).map(|p: Pos2| ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0));
    (r, to)
}

pub struct Value<'a> {
    pub name: &'a str,
    pub range: RangeInclusive<f32>,
    /// Where a double-click goes, and where the line is filled from.
    pub reset: f32,
    pub step: f32,
    pub suffix: &'a str,
    pub colors: Option<&'a [Color32]>,
}

const LABEL: f32 = 100.0;
const NUMBER: f32 = 56.0;

/// Name, slider and a number that can be typed over.
pub fn value(ui: &mut Ui, v: &mut f32, o: Value) {
    let (lo, hi) = (*o.range.start(), *o.range.end());
    let part = |v: f32| (v - lo) / (hi - lo);
    ui.horizontal(|ui| {
        label(ui, o.name);
        let width = ui.available_width() - NUMBER - ui.spacing().item_spacing.x;
        let line = o.colors.map_or(Line::From(part(o.reset)), Line::Colors);
        let (r, to) = slider(ui, o.name, width, part(*v), line);
        if r.double_clicked() {
            *v = o.reset;
        } else if let Some(t) = to {
            *v = ((lo + t * (hi - lo)) / o.step).round() * o.step;
        }
        r.on_hover_text("Double-click to reset");
        let decimals = if o.step < 1.0 { 2 } else { 0 };
        let changed = (*v - o.reset).abs() >= o.step * 0.5;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let w = &mut ui.visuals_mut().widgets;
            w.inactive.weak_bg_fill = Color32::TRANSPARENT;
            w.inactive.fg_stroke.color = if changed { Color32::WHITE } else { DIM };
            ui.spacing_mut().button_padding = vec2(4.0, 3.0);
            ui.spacing_mut().interact_size.x = 0.0;
            let number = egui::DragValue::new(v).range(o.range).speed(o.step).fixed_decimals(decimals).suffix(o.suffix);
            ui.add(number);
        });
    });
}

/// The name at the start of a row.
pub fn label(ui: &mut Ui, name: &str) {
    let (rect, _) = ui.allocate_exact_size(vec2(LABEL, 24.0), Sense::hover());
    let color = if ui.is_enabled() { Color32::from_gray(200) } else { DIM };
    ui.painter().text(rect.left_center(), Align2::LEFT_CENTER, name, FontId::proportional(13.0), color);
}

/// A switch without a name.
pub fn switch(ui: &mut Ui, on: &mut bool, name: &str) -> Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let (enabled, state) = (ui.is_enabled(), *on);
    r.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, enabled, state, name));
    let t = ui.ctx().animate_bool_with_time(r.id, *on, 0.12);
    let mix = |a: f32, b: f32| Color32::from_gray((a + (b - a) * t) as u8);
    let hot = if r.hovered() { 12.0 } else { 0.0 };
    let p = ui.painter();
    p.rect_filled(rect, 10.0, mix(58.0 + hot, 228.0 + hot));
    p.circle_filled(pos2(rect.left() + 10.0 + 14.0 * t, rect.center().y), 7.0, mix(170.0, 24.0));
    focus_ring(ui, &r, rect.expand(2.0), 12.0);
    r
}

/// A row with a name on the left, and a switch on the right.
/// `more` adds to the left of the switch.
pub fn switch_row(ui: &mut Ui, on: &mut bool, name: &str, note: &str, more: impl FnOnce(&mut Ui)) -> Response {
    ui.horizontal(|ui| {
        ui.set_min_height(28.0);
        let color = if ui.is_enabled() { Color32::from_gray(200) } else { DIM };
        ui.add(egui::Label::new(egui::RichText::new(name).color(color)));
        ui.add(egui::Label::new(egui::RichText::new(note).color(Color32::from_gray(125))).truncate());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let r = switch(ui, on, name);
            more(ui);
            r
        })
        .inner
    })
    .inner
}

/// A few choices side by side, filling the rest of the row.
pub fn choice<T: PartialEq + Copy>(ui: &mut Ui, now: &mut T, all: &[(T, &str)]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
    ui.painter().rect_filled(rect, 8.0, FIELD);
    let id = ui.next_auto_id();
    ui.skip_ahead_auto_ids(1);
    let w = (rect.width() - 4.0) / all.len() as f32;
    for (i, (v, name)) in all.iter().enumerate() {
        let part = Rect::from_min_size(rect.min + vec2(2.0 + i as f32 * w, 2.0), vec2(w, rect.height() - 4.0));
        let r = ui.interact(part, id.with(i), Sense::click());
        let (enabled, on) = (ui.is_enabled(), now == v);
        r.widget_info(|| WidgetInfo::selected(egui::Role::RadioButton, enabled, on, *name));
        if r.clicked() {
            *now = *v;
        }
        if on {
            ui.painter().rect_filled(part, 6.0, Color32::from_gray(78));
        }
        let color = if on || r.hovered() { Color32::WHITE } else { DIM };
        ui.painter().text(part.center(), Align2::CENTER_CENTER, name, FontId::proportional(12.5), color);
        focus_ring(ui, &r, part, 6.0);
    }
}

pub fn warning_icon(ui: &mut Ui) {
    ui.label(egui::RichText::new(icon::WARNING).font(icons(18.0)).color(WARNING));
}
