//! Native KDE Plasma Breeze Dark design system for egui:
//! neutral charcoal surfaces, monochrome vector icons, hairline-divided setting groups,
//! flat segmented bars, clean progress meters, live fan curve chart, and 24-zone RGB deck.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Layout, Margin, Painter, Pos2, Rect, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::hardware::{FanCurvePoint, fan_pwm_to_rpm};
use crate::keyboard_rgb::ZONE_24_KEYCODES;

// ---------------------------------------------------------------------------
// Native KDE Plasma Breeze Dark Palette (Neutral Charcoal, Single Accent)
// ---------------------------------------------------------------------------

pub const BG_WINDOW: Color32 = Color32::from_rgb(0x1B, 0x1E, 0x20);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(0x20, 0x23, 0x26);
pub const BG_CARD: Color32 = Color32::from_rgb(0x23, 0x26, 0x29);
pub const BG_INPUT: Color32 = Color32::from_rgb(0x18, 0x1A, 0x1C);
pub const BG_CONTROL: Color32 = Color32::from_rgb(0x2A, 0x2E, 0x32);
pub const BG_CONTROL_HOVER: Color32 = Color32::from_rgb(0x32, 0x37, 0x3C);

pub const BORDER_CARD: Color32 = Color32::from_rgb(0x31, 0x36, 0x3B);
pub const BORDER_CONTROL: Color32 = Color32::from_rgb(0x41, 0x47, 0x4E);

pub const ACCENT: Color32 = Color32::from_rgb(0x3D, 0xAE, 0xE9);
pub const ACCENT_FILL: Color32 = Color32::from_rgb(0x29, 0x80, 0xB9);
pub const ACCENT_SUBTLE: Color32 = Color32::from_rgb(0x25, 0x36, 0x42);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xEF, 0xF0, 0xF1);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xBD, 0xC3, 0xC7);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x8A, 0x92, 0x9A);

pub const COLOR_SUCCESS: Color32 = Color32::from_rgb(0x27, 0xAE, 0x60);
pub const COLOR_WARN: Color32 = Color32::from_rgb(0xFD, 0xBC, 0x4B);
pub const COLOR_DANGER: Color32 = Color32::from_rgb(0xDA, 0x44, 0x53);
pub const COLOR_ORANGE: Color32 = Color32::from_rgb(0xF6, 0x74, 0x00);
pub const COLOR_PURPLE: Color32 = Color32::from_rgb(0x9B, 0x59, 0xB6);

pub fn semibold_family() -> FontFamily {
    FontFamily::Name(Arc::from("semibold"))
}

pub fn text_semibold(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(FontId::new(size, semibold_family())).color(color)
}

pub fn text_mono(text: impl Into<String>, size: f32, color: Color32) -> RichText {
    RichText::new(text).font(FontId::new(size, FontFamily::Monospace)).color(color)
}

pub fn text_muted(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).size(size).color(TEXT_MUTED)
}

pub fn power_mode_color(mode: &str) -> Color32 {
    match mode {
        "low-power" => ACCENT,
        "balanced" => TEXT_SECONDARY,
        "performance" => COLOR_DANGER,
        "max-power" => COLOR_ORANGE,
        "custom" => COLOR_PURPLE,
        _ => ACCENT,
    }
}

pub fn thermal_color(temp_c: f64) -> Color32 {
    if temp_c >= 86.0 {
        COLOR_DANGER
    } else if temp_c >= 74.0 {
        COLOR_WARN
    } else {
        ACCENT
    }
}

pub fn battery_color(pct: i64, ac_online: bool) -> Color32 {
    if ac_online {
        COLOR_SUCCESS
    } else if pct <= 20 {
        COLOR_DANGER
    } else if pct <= 35 {
        COLOR_WARN
    } else {
        ACCENT
    }
}

// ---------------------------------------------------------------------------
// System Font Loader + Native Breeze Theme
// ---------------------------------------------------------------------------

fn read_first_existing_font(candidates: &[&str]) -> Option<Vec<u8>> {
    for path in candidates {
        if let Ok(bytes) = fs::read(path)
            && !bytes.is_empty()
        {
            return Some(bytes);
        }
    }
    None
}

pub fn install_custom_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let regular_bytes = read_first_existing_font(&[
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ]);

    let semibold_bytes = read_first_existing_font(&[
        "/usr/share/fonts/google-noto/NotoSans-SemiBold.ttf",
        "/usr/share/fonts/noto/NotoSans-SemiBold.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
        "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
    ]);

    let mono_bytes = read_first_existing_font(&[
        "/usr/share/fonts/google-noto/NotoSansMono-Medium.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Medium.ttf",
        "/usr/share/fonts/adwaita-mono-fonts/AdwaitaMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ]);

    if let Some(bytes) = regular_bytes {
        fonts.font_data.insert("ui_regular".to_owned(), Arc::new(FontData::from_owned(bytes)));
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Proportional) {
            fam.insert(0, "ui_regular".to_owned());
        }
    }

    let mut semi_list = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(bytes) = semibold_bytes {
        fonts.font_data.insert("ui_semibold".to_owned(), Arc::new(FontData::from_owned(bytes)));
        semi_list.insert(0, "ui_semibold".to_owned());
    }
    fonts.families.insert(semibold_family(), semi_list);

    if let Some(bytes) = mono_bytes {
        fonts.font_data.insert("ui_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
        if let Some(fam) = fonts.families.get_mut(&FontFamily::Monospace) {
            fam.insert(0, "ui_mono".to_owned());
        }
    }

    ctx.set_fonts(fonts);
}

pub fn apply_fluent_theme(ctx: &egui::Context) {
    install_custom_fonts(ctx);

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_CARD;
    visuals.panel_fill = BG_WINDOW;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = Color32::from_rgb(0x1F, 0x22, 0x25);
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_CONTROL);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.popup_shadow.color = Color32::from_rgba_unmultiplied(0, 0, 0, 110);

    visuals.selection.bg_fill = ACCENT_FILL;
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);

    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.weak_bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_CARD);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(5);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);

    visuals.widgets.inactive.bg_fill = BG_CONTROL;
    visuals.widgets.inactive.weak_bg_fill = BG_CONTROL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_CONTROL);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(4);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.hovered.bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(4);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.1_f32, TEXT_PRIMARY);

    visuals.widgets.active.bg_fill = ACCENT_FILL;
    visuals.widgets.active.weak_bg_fill = ACCENT_FILL;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.corner_radius = CornerRadius::same(4);
    visuals.widgets.active.fg_stroke = Stroke::new(1.2_f32, Color32::WHITE);

    visuals.widgets.open.bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.open.corner_radius = CornerRadius::same(4);

    visuals.slider_trailing_fill = true;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.interact_size.y = 26.0;
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.interaction.tooltip_delay = 0.25;
    ctx.set_style(style);
}

// ---------------------------------------------------------------------------
// Clean Monochrome Vector Icons (KDE Breeze style, 1.5px stroke)
// ---------------------------------------------------------------------------

pub fn paint_vector_icon(p: &Painter, rect: Rect, name: &str, color: Color32) {
    let s = rect.width().min(rect.height());
    let ox = rect.center().x - s * 0.5;
    let oy = rect.center().y - s * 0.5;
    let pt = |x: f32, y: f32| Pos2::new(ox + s * x, oy + s * y);
    let r = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pt(x, y), Vec2::new(s * w, s * h));
    let stroke = Stroke::new(1.5_f32, color);

    match name {
        "home" => {
            p.line_segment([pt(0.14, 0.48), pt(0.50, 0.16)], stroke);
            p.line_segment([pt(0.50, 0.16), pt(0.86, 0.48)], stroke);
            p.rect_stroke(r(0.24, 0.46, 0.52, 0.38), CornerRadius::same(1), stroke, StrokeKind::Inside);
        }
        "battery" => {
            p.rect_stroke(r(0.10, 0.26, 0.70, 0.48), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.87, 0.39), pt(0.87, 0.61)], Stroke::new(1.8_f32, color));
            p.line_segment([pt(0.26, 0.50), pt(0.56, 0.50)], stroke);
        }
        "actions" => {
            let pts = [
                pt(0.56, 0.12),
                pt(0.24, 0.54),
                pt(0.50, 0.54),
                pt(0.44, 0.88),
                pt(0.76, 0.46),
                pt(0.50, 0.46),
                pt(0.56, 0.12),
            ];
            for win in pts.windows(2) {
                p.line_segment([win[0], win[1]], stroke);
            }
        }
        "keyboard" => {
            p.rect_stroke(r(0.08, 0.24, 0.84, 0.52), CornerRadius::same(2), stroke, StrokeKind::Inside);
            for x in [0.24, 0.41, 0.59, 0.76] {
                p.circle_filled(pt(x, 0.42), 1.15, color);
            }
            p.line_segment([pt(0.28, 0.60), pt(0.72, 0.60)], stroke);
        }
        "sliders" => {
            for (y, knob) in [(0.26, 0.34), (0.50, 0.68), (0.74, 0.44)] {
                p.line_segment([pt(0.12, y), pt(0.88, y)], stroke);
                p.circle_filled(pt(knob, y), 2.5, BG_CARD);
                p.circle_stroke(pt(knob, y), 2.5, stroke);
            }
        }
        "info" => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.37, stroke);
            p.line_segment([pt(0.50, 0.46), pt(0.50, 0.70)], stroke);
            p.circle_filled(pt(0.50, 0.32), 1.2, color);
        }
        "gauge" => {
            p.circle_stroke(pt(0.50, 0.54), s * 0.35, stroke);
            p.line_segment([pt(0.50, 0.54), pt(0.71, 0.33)], stroke);
            p.circle_filled(pt(0.50, 0.54), 1.6, color);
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
            p.rect_stroke(r(0.10, 0.26, 0.80, 0.48), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.circle_stroke(pt(0.35, 0.50), s * 0.12, stroke);
            p.circle_stroke(pt(0.66, 0.50), s * 0.12, stroke);
        }
        "display" => {
            p.rect_stroke(r(0.10, 0.16, 0.80, 0.54), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.34, 0.84), pt(0.66, 0.84)], stroke);
            p.line_segment([pt(0.50, 0.70), pt(0.50, 0.84)], stroke);
        }
        "lock" => {
            p.rect_stroke(r(0.22, 0.46, 0.56, 0.38), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.34, 0.46), pt(0.34, 0.26)], stroke);
            p.line_segment([pt(0.66, 0.46), pt(0.66, 0.26)], stroke);
            p.line_segment([pt(0.34, 0.26), pt(0.66, 0.26)], stroke);
        }
        "touchpad" => {
            p.rect_stroke(r(0.14, 0.18, 0.72, 0.64), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.14, 0.64), pt(0.86, 0.64)], stroke);
            p.line_segment([pt(0.50, 0.64), pt(0.50, 0.82)], stroke);
        }
        "winkey" => {
            p.rect_stroke(r(0.16, 0.16, 0.28, 0.28), CornerRadius::ZERO, stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.56, 0.16, 0.28, 0.28), CornerRadius::ZERO, stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.16, 0.56, 0.28, 0.28), CornerRadius::ZERO, stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.56, 0.56, 0.28, 0.28), CornerRadius::ZERO, stroke, StrokeKind::Inside);
        }
        "camera" => {
            p.rect_stroke(r(0.12, 0.28, 0.76, 0.50), CornerRadius::same(2), stroke, StrokeKind::Inside);
            p.circle_stroke(pt(0.50, 0.53), s * 0.14, stroke);
        }
        "mic" => {
            p.rect_stroke(r(0.36, 0.14, 0.28, 0.42), CornerRadius::same(5), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.26, 0.56), pt(0.74, 0.56)], stroke);
            p.line_segment([pt(0.50, 0.56), pt(0.50, 0.84)], stroke);
            p.line_segment([pt(0.36, 0.84), pt(0.64, 0.84)], stroke);
        }
        "speaker" => {
            p.rect_stroke(r(0.12, 0.36, 0.22, 0.28), CornerRadius::same(1), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.34, 0.36), pt(0.56, 0.20)], stroke);
            p.line_segment([pt(0.56, 0.20), pt(0.56, 0.80)], stroke);
            p.line_segment([pt(0.56, 0.80), pt(0.34, 0.64)], stroke);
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
            p.circle_stroke(pt(0.50, 0.50), s * 0.37, stroke);
            p.circle_stroke(pt(0.50, 0.50), s * 0.10, stroke);
            p.line_segment([pt(0.50, 0.16), pt(0.50, 0.40)], stroke);
            p.line_segment([pt(0.50, 0.60), pt(0.50, 0.84)], stroke);
            p.line_segment([pt(0.16, 0.50), pt(0.40, 0.50)], stroke);
            p.line_segment([pt(0.60, 0.50), pt(0.84, 0.50)], stroke);
        }
        "power" => {
            p.circle_stroke(pt(0.50, 0.54), s * 0.30, stroke);
            p.line_segment([pt(0.50, 0.14), pt(0.50, 0.48)], Stroke::new(1.6_f32, color));
        }
        _ => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.30, stroke);
        }
    }
}

// ---------------------------------------------------------------------------
// Native Sidebar Nav Item, Section Label, and Hairline-Grouped Panels
// ---------------------------------------------------------------------------

pub fn nav_button(ui: &mut Ui, icon: &str, label: &str, active: bool) -> Response {
    let w = ui.available_width().max(140.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bg = if active {
            ACCENT_SUBTLE
        } else if resp.hovered() {
            BG_CONTROL
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if active {
            Stroke::new(1.0_f32, Color32::from_rgb(0x2F, 0x5E, 0x7A))
        } else {
            Stroke::NONE
        };
        p.rect(rect, CornerRadius::same(5), bg, stroke, StrokeKind::Inside);

        if active {
            let bar = Rect::from_min_size(
                Pos2::new(rect.left() + 2.0, rect.top() + 7.0),
                Vec2::new(2.5, rect.height() - 14.0),
            );
            p.rect_filled(bar, CornerRadius::same(1), ACCENT);
        }

        let icon_col = if active { ACCENT } else { TEXT_SECONDARY };
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 20.0, rect.center().y),
            Vec2::splat(16.0),
        );
        paint_vector_icon(p, icon_rect, icon, icon_col);

        let txt_col = if active || resp.hovered() { TEXT_PRIMARY } else { TEXT_SECONDARY };
        let font = if active {
            FontId::new(13.0, semibold_family())
        } else {
            FontId::proportional(13.0)
        };
        p.text(
            Pos2::new(rect.left() + 37.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            txt_col,
        );
    }
    resp
}

pub fn section_label(ui: &mut Ui, title: &str) {
    ui.label(text_semibold(title, 13.0, TEXT_SECONDARY));
}

pub fn panel_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(14, 10))
}

/// Unified native settings group container (like KDE System Settings / macOS Settings):
/// crisp 1px outer border, zero inner vertical bloat, child rows separated by `row_divider(ui)`.
pub fn settings_group(ui: &mut Ui, add_rows: impl FnOnce(&mut Ui, f32)) {
    let avail = ui.available_width();
    let inner_w = (avail - 4.0).max(220.0);
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::ZERO)
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 0.0;
            add_rows(ui, inner_w);
        });
}

/// Crisp 1px horizontal hairline divider between rows inside a `settings_group`.
pub fn row_divider(ui: &mut Ui, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().line_segment(
            [Pos2::new(rect.left() + 14.0, rect.center().y), Pos2::new(rect.right() - 14.0, rect.center().y)],
            Stroke::new(1.0_f32, BORDER_CARD),
        );
    }
}

/// Clean native setting row inside a `settings_group`: monochrome icon (no box), title + short description, right control.
pub fn setting_row(
    ui: &mut Ui,
    group_w: f32,
    icon: Option<&str>,
    title: &str,
    subtitle: &str,
    right_w: f32,
    add_right: impl FnOnce(&mut Ui),
) {
    let pad_x = 14.0;
    let inner_w = (group_w - pad_x * 2.0).max(180.0);
    let r_w = right_w.min((inner_w - 190.0).max(60.0));
    let l_w = (inner_w - r_w - 10.0).max(90.0);

    Frame::new()
        .inner_margin(Margin::symmetric(pad_x as i8, 9))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.set_min_height(34.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(l_w, 34.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let text_w = if let Some(ic) = icon {
                            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(17.0), Sense::hover());
                            paint_vector_icon(ui.painter(), icon_rect, ic, TEXT_SECONDARY);
                            (l_w - 27.0).max(70.0)
                        } else {
                            l_w
                        };
                        ui.vertical(|ui| {
                            ui.set_width(text_w);
                            ui.spacing_mut().item_spacing.y = 1.5;
                            ui.add(egui::Label::new(text_semibold(title, 13.0, TEXT_PRIMARY)).wrap());
                            if !subtitle.is_empty() {
                                ui.add(egui::Label::new(text_muted(subtitle, 11.5)).wrap());
                            }
                        });
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(r_w, 34.0),
                    Layout::right_to_left(Align::Center),
                    add_right,
                );
            });
        });
}

/// Simple flat key-value row inside a `settings_group` (for Battery telemetry & About specs).
pub fn kv_group_row(ui: &mut Ui, group_w: f32, label: &str, subtitle: &str, value: &str) {
    setting_row(ui, group_w, None, label, subtitle, 230.0, |ui| {
        ui.label(text_mono(value, 12.5, TEXT_PRIMARY));
    });
}

// ---------------------------------------------------------------------------
// Native Flat Segmented Bar, Toggle Switch, Status Dot, and Progress Bar
// ---------------------------------------------------------------------------

/// Flat native Qt/KDE segmented button strip — exact tight width, strictly left-to-right, no neon glow.
pub fn segmented_bar<K: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    options: &[(K, &str, Option<Color32>)],
    current: K,
) -> Option<K> {
    let pad_outer = 2.0;
    let gap = 2.0;
    let pad_x = 10.0;
    let seg_h = 26.0;

    let mut items = Vec::with_capacity(options.len());
    let mut inner_w = 0.0_f32;
    for (idx, &(key, label, dot_opt)) in options.iter().enumerate() {
        let active = key == current;
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            if active {
                FontId::new(12.0, semibold_family())
            } else {
                FontId::proportional(12.0)
            },
            if active { TEXT_PRIMARY } else { TEXT_SECONDARY },
        );
        let dot_w = if dot_opt.is_some() { 11.0 } else { 0.0 };
        let seg_w = (galley.size().x + pad_x * 2.0 + dot_w).max(52.0).ceil();
        if idx > 0 {
            inner_w += gap;
        }
        inner_w += seg_w;
        items.push((key, dot_opt, active, galley, dot_w, seg_w));
    }

    let total_w = inner_w + pad_outer * 2.0;
    let total_h = seg_h + pad_outer * 2.0;
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(5),
            BG_INPUT,
            Stroke::new(1.0_f32, BORDER_CONTROL),
            StrokeKind::Inside,
        );
    }

    let base_id = ui.id().with(("seg_bar", id_salt));
    let mut clicked = None;
    let mut cursor_x = track_rect.left() + pad_outer;
    for (idx, (key, dot_opt, active, galley, dot_w, seg_w)) in items.into_iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cursor_x, track_rect.top() + pad_outer),
            Vec2::new(seg_w, seg_h),
        );
        cursor_x += seg_w + gap;

        let id = base_id.with(idx);
        let resp = ui
            .interact(seg_rect, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);

        if ui.is_rect_visible(seg_rect) {
            let p = ui.painter();
            let bg = if active {
                BG_CONTROL_HOVER
            } else if resp.hovered() {
                BG_CONTROL
            } else {
                Color32::TRANSPARENT
            };
            let stroke = if active {
                Stroke::new(1.0_f32, ACCENT)
            } else {
                Stroke::NONE
            };
            p.rect(seg_rect, CornerRadius::same(4), bg, stroke, StrokeKind::Inside);

            if let Some(dot) = dot_opt {
                let dot_pos = Pos2::new(seg_rect.left() + pad_x + 2.5, seg_rect.center().y);
                p.circle_filled(dot_pos, 3.0, dot);
            }

            let text_pos = Pos2::new(
                seg_rect.left() + pad_x + dot_w,
                seg_rect.center().y - galley.size().y * 0.5,
            );
            p.galley(text_pos, galley, TEXT_PRIMARY);
        }

        if resp.clicked() && !active {
            clicked = Some(key);
        }
    }

    clicked
}

pub fn status_indicator(ui: &mut Ui, dot_col: Color32, text: &str) {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::new(12.0, semibold_family()),
        TEXT_PRIMARY,
    );
    let w = (galley.size().x + 14.0).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 20.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.circle_filled(Pos2::new(rect.left() + 4.0, rect.center().y), 3.3, dot_col);
        p.galley(
            Pos2::new(rect.left() + 13.0, rect.center().y - galley.size().y * 0.5),
            galley,
            TEXT_PRIMARY,
        );
    }
}

pub fn toggle_switch(ui: &mut Ui, on: &mut bool) -> Response {
    let desired = Vec2::new(38.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
        let p = ui.painter();
        let radius = rect.height() * 0.5;
        let bg = if *on {
            ACCENT_FILL
        } else if resp.hovered() {
            BG_CONTROL
        } else {
            BG_INPUT
        };
        let border = if *on {
            ACCENT
        } else if resp.hovered() {
            TEXT_MUTED
        } else {
            BORDER_CONTROL
        };
        p.rect(
            rect,
            CornerRadius::same(radius as u8),
            bg,
            Stroke::new(1.0_f32, border),
            StrokeKind::Inside,
        );

        let cx = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let thumb_col = if *on { TEXT_PRIMARY } else { TEXT_SECONDARY };
        p.circle_filled(Pos2::new(cx, rect.center().y), 6.0, thumb_col);
    }
    resp
}

pub fn progress_bar(ui: &mut Ui, frac: f32, color: Color32, height: f32) {
    let avail = ui.available_width().max(40.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail, height), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let r = (height * 0.5).ceil() as u8;
        p.rect_filled(rect, CornerRadius::same(r), BG_INPUT);
        let fill_w = rect.width() * frac.clamp(0.0, 1.0);
        if fill_w > 1.0 {
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
            p.rect_filled(fill_rect, CornerRadius::same(r), color);
        }
    }
}

pub fn telemetry_kv(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(text_muted(label, 11.5));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(text_mono(value, 11.5, TEXT_PRIMARY));
        });
    });
}

pub fn primary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(text_semibold(text, 12.5, Color32::WHITE))
        .fill(ACCENT_FILL)
        .stroke(Stroke::new(1.0_f32, ACCENT))
        .corner_radius(CornerRadius::same(4))
}

// ---------------------------------------------------------------------------
// Live 10-Point Fan Curve Chart (Clean Breeze Engineering Style)
// ---------------------------------------------------------------------------

pub fn fan_curve_chart(ui: &mut Ui, points: &[FanCurvePoint], fan_max_rpm: i64) {
    let avail_w = ui.available_width().max(320.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 188.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let p = ui.painter();
    p.rect(
        rect,
        CornerRadius::same(5),
        BG_INPUT,
        Stroke::new(1.0_f32, BORDER_CARD),
        StrokeKind::Inside,
    );

    let pad_left = 50.0;
    let pad_right = 16.0;
    let pad_top = 24.0;
    let pad_bottom = 24.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + pad_left, rect.top() + pad_top),
        Pos2::new(rect.right() - pad_right, rect.bottom() - pad_bottom),
    );

    let grid_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x28, 0x2C, 0x30));
    let max_rpm = fan_max_rpm.max(1);
    let peak_rpm = points
        .iter()
        .flat_map(|pt| [fan_pwm_to_rpm(pt.fan1_rpm, max_rpm), fan_pwm_to_rpm(pt.fan2_rpm, max_rpm)])
        .max()
        .unwrap_or(0);
    // legion_laptop reports 10000 RPM ceiling for 100-RPM scaling while LOQ fans peak ~5500 RPM;
    // keep the Y-axis zoomed to 6.0k RPM unless a point actually exceeds 6000 RPM.
    let display_max = if max_rpm >= 10_000 && peak_rpm <= 6000 {
        6000
    } else {
        max_rpm
    };
    for step in 0..=4 {
        let frac = step as f32 / 4.0;
        let y = plot.bottom() - frac * plot.height();
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], grid_stroke);
        let rpm_lbl = ((display_max as f32) * frac).round() as i64;
        let lbl = if rpm_lbl == 0 {
            "0".to_owned()
        } else {
            format!("{:.1}k", rpm_lbl as f32 / 1000.0)
        };
        p.text(
            Pos2::new(plot.left() - 8.0, y),
            Align2::RIGHT_CENTER,
            lbl,
            FontId::new(10.0, FontFamily::Monospace),
            TEXT_MUTED,
        );
    }

    for temp in [20, 40, 60, 80, 100] {
        let frac = (temp as f32) / 110.0;
        let x = plot.left() + frac * plot.width();
        p.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], grid_stroke);
        p.text(
            Pos2::new(x, plot.bottom() + 12.0),
            Align2::CENTER_CENTER,
            format!("{temp}°C"),
            FontId::new(10.0, FontFamily::Monospace),
            TEXT_MUTED,
        );
    }

    // Legend
    let legend_y = rect.top() + 12.0;
    p.circle_filled(Pos2::new(plot.right() - 138.0, legend_y), 3.0, ACCENT);
    p.text(
        Pos2::new(plot.right() - 130.0, legend_y),
        Align2::LEFT_CENTER,
        "Fan 1 (CPU)",
        FontId::proportional(11.0),
        TEXT_SECONDARY,
    );
    p.circle_filled(Pos2::new(plot.right() - 60.0, legend_y), 3.0, COLOR_PURPLE);
    p.text(
        Pos2::new(plot.right() - 52.0, legend_y),
        Align2::LEFT_CENTER,
        "Fan 2 (GPU)",
        FontId::proportional(11.0),
        TEXT_SECONDARY,
    );

    if points.is_empty() {
        p.text(
            plot.center(),
            Align2::CENTER_CENTER,
            "No EC fan curve points loaded",
            FontId::proportional(12.0),
            TEXT_MUTED,
        );
        return;
    }

    let to_pos = |temp: i64, pwm: i64| -> Pos2 {
        let tx = (temp.clamp(0, 110) as f32) / 110.0;
        let rpm = fan_pwm_to_rpm(pwm, max_rpm);
        let ty = ((rpm as f32) / (display_max as f32)).clamp(0.0, 1.0);
        Pos2::new(plot.left() + tx * plot.width(), plot.bottom() - ty * plot.height())
    };

    let fan1_pts: Vec<Pos2> = points.iter().map(|pt| to_pos(pt.temp_c, pt.fan1_rpm)).collect();
    let fan2_pts: Vec<Pos2> = points
        .iter()
        .map(|pt| to_pos(pt.gpu_temp_c.unwrap_or(pt.temp_c), pt.fan2_rpm))
        .collect();

    if fan2_pts.len() >= 2 {
        p.add(Shape::line(fan2_pts.clone(), Stroke::new(1.8_f32, COLOR_PURPLE)));
    }
    if fan1_pts.len() >= 2 {
        p.add(Shape::line(fan1_pts.clone(), Stroke::new(2.0_f32, ACCENT)));
    }

    for pt in &fan2_pts {
        p.circle_filled(*pt, 3.0, BG_INPUT);
        p.circle_stroke(*pt, 3.0, Stroke::new(1.6_f32, COLOR_PURPLE));
    }
    for pt in &fan1_pts {
        p.circle_filled(*pt, 3.3, BG_INPUT);
        p.circle_stroke(*pt, 3.3, Stroke::new(1.8_f32, ACCENT));
    }
}

// ---------------------------------------------------------------------------
// Clean 24-Zone Keyboard Deck Visualizer
// ---------------------------------------------------------------------------

pub fn rgb_24zone_canvas(
    ui: &mut Ui,
    colors: &BTreeMap<u16, [u8; 3]>,
    selected: &mut BTreeSet<u16>,
    drag_state: &mut Option<bool>,
) {
    let avail_w = ui.available_width().max(300.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 206.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let pad_x = 14.0;
    let pad_top = 14.0;
    let pad_bot = 26.0;
    let gap = 4.0;
    let inner_w = (rect.width() - pad_x * 2.0 - gap * 23.0).max(24.0);
    let bar_w = inner_w / 24.0;
    let bar_h = (rect.height() - pad_top - pad_bot).max(48.0);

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

    let hovered_zone = resp.hover_pos().and_then(|pos| zone_at(pos.x));

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(
            rect,
            CornerRadius::same(6),
            BG_INPUT,
            Stroke::new(1.0_f32, BORDER_CARD),
            StrokeKind::Inside,
        );

        for (i, &z) in ZONE_24_KEYCODES.iter().enumerate() {
            let x = rect.left() + pad_x + (i as f32) * (bar_w + gap);
            let bar = Rect::from_min_size(Pos2::new(x, rect.top() + pad_top), Vec2::new(bar_w, bar_h));
            let [r, g, b] = colors.get(&z).copied().unwrap_or([38, 42, 46]);
            let is_sel = selected.contains(&z);
            let is_hov = hovered_zone == Some(z);

            let fill = Color32::from_rgb(r.max(30), g.max(33), b.max(37));
            let border = if is_sel {
                Stroke::new(1.6_f32, TEXT_PRIMARY)
            } else if is_hov {
                Stroke::new(1.2_f32, ACCENT)
            } else {
                Stroke::new(1.0_f32, BORDER_CARD)
            };
            p.rect(bar, CornerRadius::same(4), fill, border, StrokeKind::Inside);

            // Keycap row segments
            let row_count = 6;
            let key_gap = 3.0;
            let row_h = (bar.height() - key_gap * (row_count as f32 + 1.0)) / (row_count as f32);
            for row_i in 0..row_count {
                let ky = bar.top() + key_gap + (row_i as f32) * (row_h + key_gap);
                let keycap = Rect::from_min_size(
                    Pos2::new(bar.left() + 2.5, ky),
                    Vec2::new((bar.width() - 5.0).max(4.0), row_h.max(6.0)),
                );
                p.rect_filled(
                    keycap,
                    CornerRadius::same(2),
                    Color32::from_rgba_unmultiplied(16, 18, 20, 130),
                );
            }

            let txt_col = if is_sel {
                TEXT_PRIMARY
            } else if is_hov {
                ACCENT
            } else {
                TEXT_MUTED
            };
            p.text(
                Pos2::new(bar.center().x, bar.bottom() + 12.0),
                Align2::CENTER_CENTER,
                format!("{z:02}"),
                FontId::new(9.5, FontFamily::Monospace),
                txt_col,
            );
        }
    }
}
