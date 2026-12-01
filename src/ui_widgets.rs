//! Reusable egui Fluent dark theme, monochrome vector icons, toggle switch, meter bar, cards, and 24-zone RGB canvas.

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, Painter, Pos2, Rect, Response,
    Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::keyboard_rgb::ZONE_24_KEYCODES;

pub const BG_WINDOW: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(0x1A, 0x1A, 0x1A);
pub const BG_CARD: Color32 = Color32::from_rgb(0x2B, 0x2B, 0x2B);
pub const BG_CARD_DARK: Color32 = Color32::from_rgb(0x26, 0x26, 0x26);
pub const BORDER_CARD: Color32 = Color32::from_rgb(0x38, 0x38, 0x38);
pub const ACCENT: Color32 = Color32::from_rgb(0x4C, 0xC2, 0xFF);
pub const ACCENT_BTN: Color32 = Color32::from_rgb(0x00, 0x78, 0xD4);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xF3, 0xF3, 0xF3);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0xA6, 0xA6, 0xA6);

pub fn apply_fluent_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_WINDOW;
    visuals.panel_fill = BG_WINDOW;
    visuals.extreme_bg_color = Color32::from_rgb(0x18, 0x18, 0x18);
    visuals.faint_bg_color = BG_CARD_DARK;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.selection.bg_fill = ACCENT_BTN;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_CARD);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(0x33, 0x33, 0x33);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x45, 0x45, 0x45));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x3E, 0x3E, 0x3E);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = ACCENT_BTN;
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    ctx.set_style(style);
}

pub fn paint_vector_icon(p: &Painter, rect: Rect, name: &str, color: Color32) {
    let s = rect.width().min(rect.height());
    let ox = rect.center().x - s * 0.5;
    let oy = rect.center().y - s * 0.5;
    let pt = |x: f32, y: f32| Pos2::new(ox + s * x, oy + s * y);
    let r = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pt(x, y), Vec2::new(s * w, s * h));
    let stroke = Stroke::new(1.5_f32, color);

    match name {
        "home" => {
            p.line_segment([pt(0.15, 0.48), pt(0.50, 0.16)], stroke);
            p.line_segment([pt(0.50, 0.16), pt(0.85, 0.48)], stroke);
            p.rect_stroke(r(0.24, 0.46, 0.52, 0.38), CornerRadius::same(2), stroke, StrokeKind::Inside);
        }
        "battery" => {
            p.rect_stroke(r(0.12, 0.28, 0.68, 0.44), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.86, 0.40), pt(0.86, 0.60)], stroke);
            p.line_segment([pt(0.28, 0.50), pt(0.54, 0.50)], stroke);
        }
        "actions" => {
            let pts = [
                pt(0.56, 0.14),
                pt(0.26, 0.54),
                pt(0.50, 0.54),
                pt(0.44, 0.86),
                pt(0.74, 0.46),
                pt(0.50, 0.46),
            ];
            for win in pts.windows(2) {
                p.line_segment([win[0], win[1]], stroke);
            }
        }
        "keyboard" => {
            p.rect_stroke(r(0.10, 0.25, 0.80, 0.50), CornerRadius::same(2), stroke, StrokeKind::Inside);
            for x in [0.26, 0.42, 0.58, 0.74] {
                p.circle_filled(pt(x, 0.42), 1.1, color);
            }
            p.line_segment([pt(0.30, 0.60), pt(0.70, 0.60)], stroke);
        }
        "sliders" => {
            for (y, knob) in [(0.28, 0.35), (0.50, 0.68), (0.72, 0.45)] {
                p.line_segment([pt(0.14, y), pt(0.86, y)], stroke);
                p.circle_filled(pt(knob, y), 2.3, BG_WINDOW);
                p.circle_stroke(pt(knob, y), 2.3, stroke);
            }
        }
        "info" => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.36, stroke);
            p.line_segment([pt(0.50, 0.46), pt(0.50, 0.70)], stroke);
            p.circle_filled(pt(0.50, 0.32), 1.2, color);
        }
        "gauge" => {
            p.circle_stroke(pt(0.50, 0.54), s * 0.34, stroke);
            p.line_segment([pt(0.50, 0.54), pt(0.70, 0.34)], stroke);
        }
        "chip" => {
            p.rect_stroke(r(0.26, 0.26, 0.48, 0.48), CornerRadius::same(2), stroke, StrokeKind::Inside);
            for t in [0.38, 0.62] {
                p.line_segment([pt(t, 0.12), pt(t, 0.24)], stroke);
                p.line_segment([pt(t, 0.76), pt(t, 0.88)], stroke);
                p.line_segment([pt(0.12, t), pt(0.24, t)], stroke);
                p.line_segment([pt(0.76, t), pt(0.88, t)], stroke);
            }
        }
        "gpu" => {
            p.rect_stroke(r(0.12, 0.28, 0.76, 0.44), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.circle_stroke(pt(0.36, 0.50), s * 0.11, stroke);
            p.circle_stroke(pt(0.66, 0.50), s * 0.11, stroke);
        }
        "display" => {
            p.rect_stroke(r(0.12, 0.18, 0.76, 0.52), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.34, 0.84), pt(0.66, 0.84)], stroke);
            p.line_segment([pt(0.50, 0.70), pt(0.50, 0.84)], stroke);
        }
        "lock" => {
            p.rect_stroke(r(0.24, 0.46, 0.52, 0.38), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.35, 0.46), pt(0.35, 0.28)], stroke);
            p.line_segment([pt(0.65, 0.46), pt(0.65, 0.28)], stroke);
            p.line_segment([pt(0.35, 0.28), pt(0.65, 0.28)], stroke);
        }
        "touchpad" => {
            p.rect_stroke(r(0.14, 0.20, 0.72, 0.60), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.14, 0.64), pt(0.86, 0.64)], stroke);
            p.line_segment([pt(0.50, 0.64), pt(0.50, 0.80)], stroke);
        }
        "winkey" => {
            p.rect_stroke(r(0.18, 0.18, 0.27, 0.27), CornerRadius::ZERO, stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.55, 0.18, 0.27, 0.27), CornerRadius::ZERO, stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.18, 0.55, 0.27, 0.27), CornerRadius::ZERO, stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.55, 0.55, 0.27, 0.27), CornerRadius::ZERO, stroke, StrokeKind::Inside);
        }
        "camera" => {
            p.rect_stroke(r(0.14, 0.28, 0.72, 0.50), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.circle_stroke(pt(0.50, 0.53), s * 0.14, stroke);
        }
        "mic" => {
            p.rect_stroke(r(0.38, 0.14, 0.24, 0.42), CornerRadius::same(4), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.28, 0.56), pt(0.72, 0.56)], stroke);
            p.line_segment([pt(0.50, 0.56), pt(0.50, 0.84)], stroke);
        }
        "speaker" => {
            p.rect_stroke(r(0.14, 0.36, 0.22, 0.28), CornerRadius::same(1), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.36, 0.36), pt(0.58, 0.20)], stroke);
            p.line_segment([pt(0.58, 0.20), pt(0.58, 0.80)], stroke);
            p.line_segment([pt(0.58, 0.80), pt(0.36, 0.64)], stroke);
            p.line_segment([pt(0.72, 0.36), pt(0.72, 0.64)], stroke);
            p.line_segment([pt(0.84, 0.26), pt(0.84, 0.74)], stroke);
        }
        "sun" => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.20, stroke);
            for (x1, y1, x2, y2) in [
                (0.50, 0.12, 0.50, 0.22),
                (0.50, 0.78, 0.50, 0.88),
                (0.12, 0.50, 0.22, 0.50),
                (0.78, 0.50, 0.88, 0.50),
                (0.23, 0.23, 0.30, 0.30),
                (0.70, 0.70, 0.77, 0.77),
                (0.77, 0.23, 0.70, 0.30),
                (0.30, 0.70, 0.23, 0.77),
            ] {
                p.line_segment([pt(x1, y1), pt(x2, y2)], stroke);
            }
        }
        "fan" => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.36, stroke);
            p.circle_stroke(pt(0.50, 0.50), s * 0.10, stroke);
            p.line_segment([pt(0.50, 0.18), pt(0.50, 0.40)], stroke);
            p.line_segment([pt(0.50, 0.60), pt(0.50, 0.82)], stroke);
        }
        _ => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.30, stroke);
        }
    }
}

pub fn nav_button(ui: &mut Ui, icon: &str, label: &str, active: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(76.0, 52.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bg = if active {
            Color32::from_rgb(0x2B, 0x2B, 0x2B)
        } else if resp.hovered() {
            Color32::from_rgb(0x25, 0x25, 0x25)
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if active { Stroke::new(1.0_f32, ACCENT) } else { Stroke::NONE };
        p.rect(rect, CornerRadius::same(6), bg, stroke, StrokeKind::Inside);
        if active {
            let bar = Rect::from_min_size(Pos2::new(rect.left() + 2.0, rect.top() + 14.0), Vec2::new(3.0, 24.0));
            p.rect_filled(bar, CornerRadius::same(2), ACCENT);
        }
        let col = if active { ACCENT } else { Color32::from_rgb(0xBD, 0xBD, 0xBD) };
        let icon_rect = Rect::from_center_size(Pos2::new(rect.center().x, rect.top() + 19.0), Vec2::splat(19.0));
        paint_vector_icon(p, icon_rect, icon, col);
        p.text(
            Pos2::new(rect.center().x, rect.bottom() - 11.0),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(11.0),
            if active { TEXT_PRIMARY } else { TEXT_MUTED },
        );
    }
    resp
}

pub fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(14, 9))
}

pub fn sensor_card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD_DARK)
        .stroke(Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 10))
}

pub fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.2, color);
}

pub fn toggle_switch(ui: &mut Ui, on: &mut bool) -> Response {
    let desired = Vec2::new(44.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
        let p = ui.painter();
        let radius = rect.height() * 0.5;
        let bg = if *on { ACCENT } else { Color32::from_rgb(0x20, 0x20, 0x20) };
        let border = if *on { ACCENT } else { Color32::from_rgb(0x8C, 0x8C, 0x8C) };
        p.rect(rect, CornerRadius::same(radius as u8), bg, Stroke::new(1.3_f32, border), StrokeKind::Inside);

        let cx = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let thumb_col = if *on { Color32::from_rgb(0x14, 0x14, 0x14) } else { Color32::from_rgb(0xD6, 0xD6, 0xD6) };
        p.circle_filled(Pos2::new(cx, rect.center().y), 6.2, thumb_col);
    }
    resp
}

pub fn meter_row(ui: &mut Ui, label: &str, value: &str, frac: Option<f32>) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(label).size(11.5).color(TEXT_MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let bar_w = 54.0;
            let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 5.0), Sense::hover());
            if let Some(f) = frac {
                let p = ui.painter();
                p.rect_filled(bar_rect, CornerRadius::same(3), Color32::from_rgb(0x3D, 0x3D, 0x3D));
                let fill_w = (bar_rect.width() * f.clamp(0.0, 1.0)).max(0.0);
                if fill_w > 0.5 {
                    let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
                    p.rect_filled(fill_rect, CornerRadius::same(3), ACCENT);
                }
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(value).size(11.5).strong().color(TEXT_PRIMARY));
        });
    });
}

/// Fluent control card with deterministic left/right column widths so right controls never clip or overlap.
pub fn control_card(
    ui: &mut Ui,
    icon: Option<&str>,
    title: &str,
    subtitle: &str,
    right_w: f32,
    add_right: impl FnOnce(&mut Ui),
) {
    let avail = ui.available_width();
    // 28px horizontal inner margin + 2px frame stroke + 2px safety avoids ScrollArea stair-stepping.
    let inner_w = (avail - 32.0).max(200.0);
    let r_w = right_w.min((inner_w * 0.62).max(80.0));
    let l_w = (inner_w - r_w - 10.0).max(100.0);

    card_frame().show(ui, |ui| {
        ui.set_width(inner_w);
        ui.set_max_width(inner_w);
        ui.set_min_height(38.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.allocate_ui_with_layout(
                Vec2::new(l_w, 38.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let text_w = if let Some(ic) = icon {
                        let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                        paint_vector_icon(ui.painter(), icon_rect, ic, Color32::from_rgb(0xD0, 0xD0, 0xD0));
                        (l_w - 28.0).max(70.0)
                    } else {
                        l_w
                    };
                    ui.vertical(|ui| {
                        ui.set_width(text_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(egui::Label::new(egui::RichText::new(title).size(13.0).strong().color(TEXT_PRIMARY)).wrap());
                        ui.add(egui::Label::new(egui::RichText::new(subtitle).size(11.0).color(TEXT_MUTED)).wrap());
                    });
                },
            );
            ui.allocate_ui_with_layout(
                Vec2::new(r_w, 38.0),
                Layout::right_to_left(Align::Center),
                add_right,
            );
        });
    });
}

pub fn kv_row_card(ui: &mut Ui, title: &str, subtitle: &str, value: &str) {
    control_card(ui, None, title, subtitle, 240.0, |ui| {
        ui.label(egui::RichText::new(value).size(13.5).strong().color(TEXT_PRIMARY));
    });
}

pub fn primary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(egui::RichText::new(text).color(Color32::WHITE).strong())
        .fill(ACCENT_BTN)
        .stroke(Stroke::new(1.0_f32, ACCENT))
}

pub fn rgb_24zone_canvas(
    ui: &mut Ui,
    colors: &BTreeMap<u16, [u8; 3]>,
    selected: &mut BTreeSet<u16>,
    drag_state: &mut Option<bool>,
) {
    let avail_w = ui.available_width().max(300.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 200.0), Sense::click_and_drag());

    let pad_x = 14.0;
    let pad_top = 14.0;
    let pad_bot = 24.0;
    let gap = 4.0;
    let inner_w = (rect.width() - pad_x * 2.0 - gap * 23.0).max(24.0);
    let bar_w = inner_w / 24.0;
    let bar_h = (rect.height() - pad_top - pad_bot).max(40.0);

    let zone_at = |x: f32| -> Option<u16> {
        let rel = x - (rect.left() + pad_x);
        let total = rect.width() - pad_x * 2.0;
        if rel < 0.0 || rel > total {
            return None;
        }
        let idx = ((rel / total) * 24.0).floor() as i32;
        Some((idx + 1).clamp(1, 24) as u16)
    };

    if resp.drag_started() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos()
            && let Some(z) = zone_at(pos.x)
        {
            let target_sel = !selected.contains(&z);
            *drag_state = Some(target_sel);
            if target_sel {
                selected.insert(z);
            } else {
                selected.remove(&z);
            }
        }
    } else if resp.dragged() {
        if let Some(target_sel) = *drag_state
            && let Some(pos) = resp.interact_pointer_pos()
            && let Some(z) = zone_at(pos.x)
        {
            if target_sel {
                selected.insert(z);
            } else {
                selected.remove(&z);
            }
        }
    } else if resp.drag_stopped() {
        *drag_state = None;
    }

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(
            rect,
            CornerRadius::same(10),
            Color32::from_rgb(0x1A, 0x1A, 0x1A),
            Stroke::new(1.0_f32, Color32::from_rgb(0x3A, 0x3A, 0x3A)),
            StrokeKind::Inside,
        );

        for (i, &z) in ZONE_24_KEYCODES.iter().enumerate() {
            let x = rect.left() + pad_x + (i as f32) * (bar_w + gap);
            let bar = Rect::from_min_size(Pos2::new(x, rect.top() + pad_top), Vec2::new(bar_w, bar_h));
            let [r, g, b] = colors.get(&z).copied().unwrap_or([42, 42, 48]);
            let is_sel = selected.contains(&z);
            let fill = Color32::from_rgb(r.max(28), g.max(28), b.max(32));
            let border = if is_sel {
                Stroke::new(1.6_f32, Color32::WHITE)
            } else {
                Stroke::new(1.0_f32, Color32::from_rgb(0x38, 0x38, 0x38))
            };
            p.rect(bar, CornerRadius::same(4), fill, border, StrokeKind::Inside);

            for row_i in 1..6 {
                let ry = bar.top() + bar.height() * (row_i as f32 / 6.0);
                p.line_segment(
                    [Pos2::new(bar.left() + 2.0, ry), Pos2::new(bar.right() - 2.0, ry)],
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 0, 0, 65)),
                );
            }

            let txt_col = if is_sel { Color32::from_rgb(0xE5, 0xE5, 0xE5) } else { Color32::from_rgb(0x76, 0x76, 0x76) };
            p.text(
                Pos2::new(bar.center().x, bar.bottom() + 11.0),
                egui::Align2::CENTER_CENTER,
                z.to_string(),
                egui::FontId::proportional(10.0),
                txt_col,
            );
        }
    }
}
