//! Obsidian Slate + Launch Blue egui design system, system font loader, vector icons,
//! segmented controls, telemetry widgets, live fan curve graph, and glowing 24-zone RGB canvas.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Frame, Layout, Margin, Painter, Pos2, Rect, Response, RichText, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::hardware::FanCurvePoint;
use crate::keyboard_rgb::ZONE_24_KEYCODES;

// ---------------------------------------------------------------------------
// Semantic Design Tokens (Obsidian Slate + Launch Blue Hardware Control Center)
// ---------------------------------------------------------------------------

pub const BG_WINDOW: Color32 = Color32::from_rgb(0x0B, 0x0E, 0x14);
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(0x0F, 0x13, 0x1C);
pub const BG_CARD: Color32 = Color32::from_rgb(0x15, 0x1A, 0x26);
pub const BG_CARD_ELEVATED: Color32 = Color32::from_rgb(0x19, 0x20, 0x2E);
pub const BG_INPUT: Color32 = Color32::from_rgb(0x0E, 0x12, 0x1B);
pub const BG_CONTROL: Color32 = Color32::from_rgb(0x1E, 0x25, 0x36);
pub const BG_CONTROL_HOVER: Color32 = Color32::from_rgb(0x27, 0x30, 0x45);

pub const BORDER_CARD: Color32 = Color32::from_rgb(0x22, 0x2A, 0x3C);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x33, 0x3F, 0x58);

pub const ACCENT: Color32 = Color32::from_rgb(0x38, 0xBD, 0xF8);
pub const ACCENT_BTN: Color32 = Color32::from_rgb(0x25, 0x63, 0xEB);
pub const ACCENT_BTN_HOVER: Color32 = Color32::from_rgb(0x3B, 0x82, 0xF6);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(0xF8, 0xFA, 0xFC);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(0xCB, 0xD5, 0xE1);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(0x8E, 0x9B, 0xB0);

pub const COLOR_SUCCESS: Color32 = Color32::from_rgb(0x22, 0xC5, 0x5E);
pub const COLOR_WARN: Color32 = Color32::from_rgb(0xF5, 0x9E, 0x0B);
pub const COLOR_DANGER: Color32 = Color32::from_rgb(0xEF, 0x44, 0x44);
pub const COLOR_ORANGE: Color32 = Color32::from_rgb(0xF9, 0x73, 0x16);
pub const COLOR_PURPLE: Color32 = Color32::from_rgb(0xA8, 0x55, 0xF7);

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

pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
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
    if temp_c >= 85.0 {
        COLOR_DANGER
    } else if temp_c >= 70.0 {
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
    } else if pct <= 40 {
        COLOR_WARN
    } else {
        ACCENT
    }
}

// ---------------------------------------------------------------------------
// System Font Loader + Theme Application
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
    visuals.window_fill = BG_CARD_ELEVATED;
    visuals.panel_fill = BG_WINDOW;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = Color32::from_rgb(0x13, 0x18, 0x24);
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.popup_shadow.color = Color32::from_rgba_unmultiplied(0, 0, 0, 140);

    visuals.selection.bg_fill = with_alpha(ACCENT_BTN, 210);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);

    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.weak_bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_CARD);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_SECONDARY);

    visuals.widgets.inactive.bg_fill = BG_CONTROL;
    visuals.widgets.inactive.weak_bg_fill = BG_CONTROL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER_STRONG);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);

    visuals.widgets.hovered.bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.2_f32, TEXT_PRIMARY);

    visuals.widgets.active.bg_fill = ACCENT_BTN;
    visuals.widgets.active.weak_bg_fill = ACCENT_BTN;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.corner_radius = CornerRadius::same(7);
    visuals.widgets.active.fg_stroke = Stroke::new(1.4_f32, Color32::WHITE);

    visuals.widgets.open.bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_CONTROL_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.open.corner_radius = CornerRadius::same(7);

    visuals.slider_trailing_fill = true;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(11.0, 6.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.scroll = egui::style::ScrollStyle::thin();
    style.interaction.tooltip_delay = 0.25;
    ctx.set_style(style);
}

// ---------------------------------------------------------------------------
// Crisp Monochrome Vector Icons (1.65px uniform stroke, no emojis)
// ---------------------------------------------------------------------------

pub fn paint_vector_icon(p: &Painter, rect: Rect, name: &str, color: Color32) {
    let s = rect.width().min(rect.height());
    let ox = rect.center().x - s * 0.5;
    let oy = rect.center().y - s * 0.5;
    let pt = |x: f32, y: f32| Pos2::new(ox + s * x, oy + s * y);
    let r = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pt(x, y), Vec2::new(s * w, s * h));
    let stroke = Stroke::new(1.65_f32, color);

    match name {
        "home" => {
            p.line_segment([pt(0.14, 0.48), pt(0.50, 0.16)], stroke);
            p.line_segment([pt(0.50, 0.16), pt(0.86, 0.48)], stroke);
            p.rect_stroke(r(0.24, 0.46, 0.52, 0.38), CornerRadius::same(2), stroke, StrokeKind::Inside);
        }
        "battery" => {
            p.rect_stroke(r(0.10, 0.26, 0.70, 0.48), CornerRadius::same(3), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.87, 0.39), pt(0.87, 0.61)], Stroke::new(2.0_f32, color));
            p.rect_filled(r(0.22, 0.38, 0.36, 0.24), CornerRadius::same(1), with_alpha(color, 180));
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
            p.rect_stroke(r(0.08, 0.24, 0.84, 0.52), CornerRadius::same(3), stroke, StrokeKind::Inside);
            for x in [0.24, 0.41, 0.59, 0.76] {
                p.circle_filled(pt(x, 0.42), 1.25, color);
            }
            p.line_segment([pt(0.28, 0.60), pt(0.72, 0.60)], stroke);
        }
        "sliders" => {
            for (y, knob) in [(0.26, 0.34), (0.50, 0.68), (0.74, 0.44)] {
                p.line_segment([pt(0.12, y), pt(0.88, y)], stroke);
                p.circle_filled(pt(knob, y), 2.8, BG_CARD);
                p.circle_stroke(pt(knob, y), 2.8, stroke);
            }
        }
        "info" => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.37, stroke);
            p.line_segment([pt(0.50, 0.46), pt(0.50, 0.70)], stroke);
            p.circle_filled(pt(0.50, 0.32), 1.35, color);
        }
        "gauge" => {
            p.circle_stroke(pt(0.50, 0.54), s * 0.35, stroke);
            p.line_segment([pt(0.50, 0.54), pt(0.71, 0.33)], stroke);
            p.circle_filled(pt(0.50, 0.54), 1.8, color);
        }
        "chip" => {
            p.rect_stroke(r(0.26, 0.26, 0.48, 0.48), CornerRadius::same(3), stroke, StrokeKind::Inside);
            p.rect_filled(r(0.39, 0.39, 0.22, 0.22), CornerRadius::same(1), with_alpha(color, 150));
            for t in [0.38, 0.62] {
                p.line_segment([pt(t, 0.10), pt(t, 0.24)], stroke);
                p.line_segment([pt(t, 0.76), pt(t, 0.90)], stroke);
                p.line_segment([pt(0.10, t), pt(0.24, t)], stroke);
                p.line_segment([pt(0.76, t), pt(0.90, t)], stroke);
            }
        }
        "gpu" => {
            p.rect_stroke(r(0.10, 0.26, 0.80, 0.48), CornerRadius::same(3), stroke, StrokeKind::Inside);
            p.circle_stroke(pt(0.35, 0.50), s * 0.12, stroke);
            p.circle_stroke(pt(0.66, 0.50), s * 0.12, stroke);
        }
        "memory" => {
            p.rect_stroke(r(0.12, 0.24, 0.76, 0.44), CornerRadius::same(2), stroke, StrokeKind::Inside);
            for x in [0.28, 0.50, 0.72] {
                p.line_segment([pt(x, 0.36), pt(x, 0.54)], stroke);
                p.line_segment([pt(x, 0.68), pt(x, 0.82)], stroke);
            }
        }
        "display" => {
            p.rect_stroke(r(0.10, 0.16, 0.80, 0.54), CornerRadius::same(3), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.34, 0.84), pt(0.66, 0.84)], stroke);
            p.line_segment([pt(0.50, 0.70), pt(0.50, 0.84)], stroke);
        }
        "lock" => {
            p.rect_stroke(r(0.22, 0.46, 0.56, 0.38), CornerRadius::same(3), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.34, 0.46), pt(0.34, 0.26)], stroke);
            p.line_segment([pt(0.66, 0.46), pt(0.66, 0.26)], stroke);
            p.line_segment([pt(0.34, 0.26), pt(0.66, 0.26)], stroke);
        }
        "touchpad" => {
            p.rect_stroke(r(0.14, 0.18, 0.72, 0.64), CornerRadius::same(3), stroke, StrokeKind::Inside);
            p.line_segment([pt(0.14, 0.64), pt(0.86, 0.64)], stroke);
            p.line_segment([pt(0.50, 0.64), pt(0.50, 0.82)], stroke);
        }
        "winkey" => {
            p.rect_stroke(r(0.16, 0.16, 0.28, 0.28), CornerRadius::same(1), stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.56, 0.16, 0.28, 0.28), CornerRadius::same(1), stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.16, 0.56, 0.28, 0.28), CornerRadius::same(1), stroke, StrokeKind::Inside);
            p.rect_stroke(r(0.56, 0.56, 0.28, 0.28), CornerRadius::same(1), stroke, StrokeKind::Inside);
        }
        "camera" => {
            p.rect_stroke(r(0.12, 0.28, 0.76, 0.50), CornerRadius::same(3), stroke, StrokeKind::Inside);
            p.circle_stroke(pt(0.50, 0.53), s * 0.14, stroke);
        }
        "mic" => {
            p.rect_stroke(r(0.36, 0.14, 0.28, 0.42), CornerRadius::same(6), stroke, StrokeKind::Inside);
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
            p.line_segment([pt(0.50, 0.14), pt(0.50, 0.48)], Stroke::new(1.8_f32, color));
        }
        "shield" => {
            let pts = [
                pt(0.50, 0.12),
                pt(0.82, 0.26),
                pt(0.78, 0.58),
                pt(0.50, 0.88),
                pt(0.22, 0.58),
                pt(0.18, 0.26),
                pt(0.50, 0.12),
            ];
            for win in pts.windows(2) {
                p.line_segment([win[0], win[1]], stroke);
            }
        }
        _ => {
            p.circle_stroke(pt(0.50, 0.50), s * 0.30, stroke);
        }
    }
}

pub fn icon_badge(ui: &mut Ui, icon: &str, tint: Color32, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(
            rect,
            CornerRadius::same(8),
            with_alpha(tint, 26),
            Stroke::new(1.0_f32, with_alpha(tint, 65)),
            StrokeKind::Inside,
        );
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(size * 0.56));
        paint_vector_icon(p, icon_rect, icon, tint);
    }
}

// ---------------------------------------------------------------------------
// Navigation, Headers, Pills, and Segmented Controls
// ---------------------------------------------------------------------------

pub fn nav_button(ui: &mut Ui, icon: &str, label: &str, active: bool) -> Response {
    let w = ui.available_width().max(150.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 38.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let bg = if active {
            with_alpha(ACCENT, 26)
        } else if resp.hovered() {
            BG_CONTROL
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if active {
            Stroke::new(1.0_f32, with_alpha(ACCENT, 85))
        } else {
            Stroke::NONE
        };
        p.rect(rect, CornerRadius::same(8), bg, stroke, StrokeKind::Inside);

        if active {
            let bar = Rect::from_min_size(
                Pos2::new(rect.left() + 3.0, rect.top() + 8.0),
                Vec2::new(3.0, rect.height() - 16.0),
            );
            p.rect_filled(bar, CornerRadius::same(2), ACCENT);
        }

        let icon_col = if active {
            ACCENT
        } else if resp.hovered() {
            TEXT_PRIMARY
        } else {
            TEXT_MUTED
        };
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 22.0, rect.center().y),
            Vec2::splat(17.0),
        );
        paint_vector_icon(p, icon_rect, icon, icon_col);

        let txt_col = if active || resp.hovered() { TEXT_PRIMARY } else { TEXT_SECONDARY };
        let font = if active {
            FontId::new(13.0, semibold_family())
        } else {
            FontId::proportional(13.0)
        };
        p.text(
            Pos2::new(rect.left() + 40.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            txt_col,
        );
    }
    resp
}

pub fn section_header(ui: &mut Ui, title: &str, subtitle: Option<&str>) {
    ui.horizontal(|ui| {
        ui.label(text_semibold(title, 15.0, TEXT_PRIMARY));
        if let Some(sub) = subtitle {
            ui.add_space(4.0);
            ui.label(text_muted(sub, 11.5));
        }
    });
}

pub fn pill_badge(ui: &mut Ui, text: &str, dot_color: Option<Color32>, accent: Color32) {
    let galley = ui.painter().layout_no_wrap(
        text.to_owned(),
        FontId::new(11.5, semibold_family()),
        TEXT_PRIMARY,
    );
    let pad_x = 10.0;
    let dot_w = if dot_color.is_some() { 13.0 } else { 0.0 };
    let w = (galley.size().x + pad_x * 2.0 + dot_w).ceil();
    let h = 24.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(
            rect,
            CornerRadius::same(12),
            with_alpha(accent, 26),
            Stroke::new(1.0_f32, with_alpha(accent, 85)),
            StrokeKind::Inside,
        );
        if let Some(dot) = dot_color {
            p.circle_filled(Pos2::new(rect.left() + pad_x + 3.0, rect.center().y), 3.3, dot);
        }
        let text_pos = Pos2::new(
            rect.left() + pad_x + dot_w,
            rect.center().y - galley.size().y * 0.5,
        );
        p.galley(text_pos, galley, TEXT_PRIMARY);
    }
}

/// Interactive tactile segmented pill selector for Power Mode, Battery Mode, and Refresh Rate.
/// Always renders strictly left-to-right at exact tight content width (never stretches in RTL layouts).
pub fn segmented_pills<K: Copy + PartialEq>(
    ui: &mut Ui,
    options: &[(K, &str, Color32)],
    current: K,
) -> Option<K> {
    let pad_outer = 3.0;
    let gap = 3.0;
    let pad_x = 10.0;
    let dot_space = 13.0;
    let seg_h = 28.0;

    let mut items = Vec::with_capacity(options.len());
    let mut inner_w = 0.0_f32;
    for (idx, &(key, label, dot_col)) in options.iter().enumerate() {
        let active = key == current;
        let galley = ui.painter().layout_no_wrap(
            label.to_owned(),
            if active {
                FontId::new(12.0, semibold_family())
            } else {
                FontId::proportional(12.0)
            },
            if active { TEXT_PRIMARY } else { TEXT_MUTED },
        );
        let seg_w = (galley.size().x + pad_x * 2.0 + dot_space).max(62.0).ceil();
        if idx > 0 {
            inner_w += gap;
        }
        inner_w += seg_w;
        items.push((key, dot_col, active, galley, seg_w));
    }

    let total_w = inner_w + pad_outer * 2.0;
    let total_h = seg_h + pad_outer * 2.0;
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::hover());

    if ui.is_rect_visible(track_rect) {
        ui.painter().rect(
            track_rect,
            CornerRadius::same(9),
            BG_INPUT,
            Stroke::new(1.0_f32, BORDER_CARD),
            StrokeKind::Inside,
        );
    }

    let mut clicked = None;
    let mut cursor_x = track_rect.left() + pad_outer;
    for (idx, (key, dot_col, active, galley, seg_w)) in items.into_iter().enumerate() {
        let seg_rect = Rect::from_min_size(
            Pos2::new(cursor_x, track_rect.top() + pad_outer),
            Vec2::new(seg_w, seg_h),
        );
        cursor_x += seg_w + gap;

        let id = ui.id().with(("seg_pill", track_rect.min.x as i32, track_rect.min.y as i32, idx));
        let resp = ui
            .interact(seg_rect, id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);

        if ui.is_rect_visible(seg_rect) {
            let p = ui.painter();
            let bg = if active {
                with_alpha(dot_col, 34)
            } else if resp.hovered() {
                BG_CONTROL
            } else {
                Color32::TRANSPARENT
            };
            let stroke = if active {
                Stroke::new(1.0_f32, with_alpha(dot_col, 145))
            } else {
                Stroke::NONE
            };
            p.rect(seg_rect, CornerRadius::same(7), bg, stroke, StrokeKind::Inside);

            let dot_pos = Pos2::new(seg_rect.left() + pad_x + 3.0, seg_rect.center().y);
            p.circle_filled(
                dot_pos,
                if active { 3.5 } else { 2.8 },
                if active { dot_col } else { with_alpha(dot_col, 150) },
            );

            let text_pos = Pos2::new(
                seg_rect.left() + pad_x + dot_space,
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

// ---------------------------------------------------------------------------
// Cards, Telemetry Bars, Toggle Switch, and Primary CTA Button
// ---------------------------------------------------------------------------

pub fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(14, 10))
}

pub fn sensor_card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD_ELEVATED)
        .stroke(Stroke::new(1.0_f32, BORDER_CARD))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(14, 12))
}

pub fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

pub fn toggle_switch(ui: &mut Ui, on: &mut bool) -> Response {
    let desired = Vec2::new(42.0, 22.0);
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
            ACCENT_BTN_HOVER
        } else if resp.hovered() {
            BG_CONTROL_HOVER
        } else {
            BG_INPUT
        };
        let border = if *on {
            ACCENT
        } else if resp.hovered() {
            TEXT_MUTED
        } else {
            BORDER_STRONG
        };
        p.rect(
            rect,
            CornerRadius::same(radius as u8),
            bg,
            Stroke::new(1.2_f32, border),
            StrokeKind::Inside,
        );

        let cx = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let thumb_col = if *on { Color32::WHITE } else { TEXT_SECONDARY };
        p.circle_filled(Pos2::new(cx, rect.center().y), 6.5, thumb_col);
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
        let clamped = frac.clamp(0.0, 1.0);
        let fill_w = rect.width() * clamped;
        if fill_w > 1.0 {
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
            p.rect_filled(fill_rect, CornerRadius::same(r), color);
        }
    }
}

pub fn meter_row(ui: &mut Ui, label: &str, value: &str, frac: Option<f32>) {
    meter_row_colored(ui, label, value, frac, ACCENT);
}

pub fn meter_row_colored(
    ui: &mut Ui,
    label: &str,
    value: &str,
    frac: Option<f32>,
    bar_color: Color32,
) {
    ui.horizontal(|ui| {
        ui.label(text_muted(label, 11.5));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(f) = frac {
                let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(46.0, 4.5), Sense::hover());
                let p = ui.painter();
                p.rect_filled(bar_rect, CornerRadius::same(3), BG_INPUT);
                let fill_w = (bar_rect.width() * f.clamp(0.0, 1.0)).max(0.0);
                if fill_w > 0.5 {
                    let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
                    p.rect_filled(fill_rect, CornerRadius::same(3), bar_color);
                }
                ui.add_space(6.0);
            }
            ui.label(text_mono(value, 11.5, TEXT_PRIMARY));
        });
    });
}

/// Control card with tinted icon badge, crisp semibold title, readable subtitle, and deterministic layout width.
pub fn control_card(
    ui: &mut Ui,
    icon: Option<&str>,
    title: &str,
    subtitle: &str,
    right_w: f32,
    add_right: impl FnOnce(&mut Ui),
) {
    control_card_tinted(ui, icon, ACCENT, title, subtitle, right_w, add_right);
}

pub fn control_card_tinted(
    ui: &mut Ui,
    icon: Option<&str>,
    tint: Color32,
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
        ui.set_min_height(42.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.allocate_ui_with_layout(
                Vec2::new(l_w, 42.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let text_w = if let Some(ic) = icon {
                        icon_badge(ui, ic, tint, 32.0);
                        (l_w - 42.0).max(70.0)
                    } else {
                        l_w
                    };
                    ui.vertical(|ui| {
                        ui.set_width(text_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(egui::Label::new(text_semibold(title, 13.0, TEXT_PRIMARY)).wrap());
                        ui.add(egui::Label::new(text_muted(subtitle, 11.5)).wrap());
                    });
                },
            );
            ui.allocate_ui_with_layout(
                Vec2::new(r_w, 42.0),
                Layout::right_to_left(Align::Center),
                add_right,
            );
        });
    });
}

pub fn kv_row_card(ui: &mut Ui, title: &str, subtitle: &str, value: &str) {
    control_card(ui, None, title, subtitle, 240.0, |ui| {
        ui.label(text_mono(value, 13.0, TEXT_PRIMARY));
    });
}

pub fn metric_tile_card(ui: &mut Ui, icon: &str, tint: Color32, label: &str, value: &str, sub: &str) {
    let inner_w = (ui.available_width() - 32.0).max(160.0);
    card_frame().show(ui, |ui| {
        ui.set_width(inner_w);
        ui.set_min_height(64.0);
        ui.horizontal(|ui| {
            icon_badge(ui, icon, tint, 30.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(text_muted(label, 11.5));
                ui.label(text_mono(value, 15.5, TEXT_PRIMARY));
                ui.label(text_muted(sub, 11.0));
            });
        });
    });
}

pub fn primary_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(text_semibold(text, 12.5, Color32::WHITE))
        .fill(ACCENT_BTN)
        .stroke(Stroke::new(1.0_f32, ACCENT_BTN_HOVER))
        .corner_radius(CornerRadius::same(7))
}

pub fn danger_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(text_semibold(text, 12.0, Color32::from_rgb(0xFC, 0xA5, 0xA5)))
        .fill(with_alpha(COLOR_DANGER, 28))
        .stroke(Stroke::new(1.0_f32, with_alpha(COLOR_DANGER, 110)))
        .corner_radius(CornerRadius::same(7))
}

// ---------------------------------------------------------------------------
// Live 10-Point Fan Curve Chart (Custom Mode)
// ---------------------------------------------------------------------------

pub fn fan_curve_chart(ui: &mut Ui, points: &[FanCurvePoint], fan_max_rpm: i64) {
    let avail_w = ui.available_width().max(320.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 196.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let p = ui.painter();
    p.rect(
        rect,
        CornerRadius::same(10),
        BG_INPUT,
        Stroke::new(1.0_f32, BORDER_CARD),
        StrokeKind::Inside,
    );

    let pad_left = 54.0;
    let pad_right = 18.0;
    let pad_top = 26.0;
    let pad_bottom = 26.0;
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + pad_left, rect.top() + pad_top),
        Pos2::new(rect.right() - pad_right, rect.bottom() - pad_bottom),
    );

    // Subtle grid + Y-axis (PWM % / RPM) + X-axis (Temp °C)
    let grid_stroke = Stroke::new(1.0_f32, with_alpha(BORDER_STRONG, 90));
    let max_rpm = fan_max_rpm.max(1);
    for step in 0..=4 {
        let frac = step as f32 / 4.0;
        let y = plot.bottom() - frac * plot.height();
        p.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], grid_stroke);
        let rpm_lbl = ((max_rpm as f32) * frac).round() as i64;
        let lbl = if rpm_lbl == 0 {
            "0 RPM".to_owned()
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

    // Legend top-right
    let legend_y = rect.top() + 13.0;
    p.circle_filled(Pos2::new(plot.right() - 142.0, legend_y), 3.5, ACCENT);
    p.text(
        Pos2::new(plot.right() - 134.0, legend_y),
        Align2::LEFT_CENTER,
        "Fan 1 (CPU)",
        FontId::proportional(11.0),
        TEXT_SECONDARY,
    );
    p.circle_filled(Pos2::new(plot.right() - 62.0, legend_y), 3.5, COLOR_PURPLE);
    p.text(
        Pos2::new(plot.right() - 54.0, legend_y),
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
        let ty = (pwm.clamp(0, 255) as f32) / 255.0;
        Pos2::new(plot.left() + tx * plot.width(), plot.bottom() - ty * plot.height())
    };

    let fan1_pts: Vec<Pos2> = points.iter().map(|pt| to_pos(pt.temp_c, pt.fan1_rpm)).collect();
    let fan2_pts: Vec<Pos2> = points
        .iter()
        .map(|pt| to_pos(pt.gpu_temp_c.unwrap_or(pt.temp_c), pt.fan2_rpm))
        .collect();

    // Subtle translucent area fill under Fan 1 curve
    if fan1_pts.len() >= 2 {
        let mut poly = Vec::with_capacity(fan1_pts.len() + 2);
        poly.push(Pos2::new(fan1_pts[0].x, plot.bottom()));
        poly.extend_from_slice(&fan1_pts);
        if let Some(last) = fan1_pts.last() {
            poly.push(Pos2::new(last.x, plot.bottom()));
        }
        p.add(Shape::convex_polygon(poly, with_alpha(ACCENT, 18), Stroke::NONE));
    }

    if fan2_pts.len() >= 2 {
        p.add(Shape::line(fan2_pts.clone(), Stroke::new(2.0_f32, COLOR_PURPLE)));
    }
    if fan1_pts.len() >= 2 {
        p.add(Shape::line(fan1_pts.clone(), Stroke::new(2.2_f32, ACCENT)));
    }

    for pt in &fan2_pts {
        p.circle_filled(*pt, 3.2, BG_INPUT);
        p.circle_stroke(*pt, 3.2, Stroke::new(1.8_f32, COLOR_PURPLE));
    }
    for pt in &fan1_pts {
        p.circle_filled(*pt, 3.6, BG_INPUT);
        p.circle_stroke(*pt, 3.6, Stroke::new(2.0_f32, ACCENT));
    }
}

// ---------------------------------------------------------------------------
// Glowing 24-Zone Keyboard Deck Visualizer
// ---------------------------------------------------------------------------

pub fn rgb_24zone_canvas(
    ui: &mut Ui,
    colors: &BTreeMap<u16, [u8; 3]>,
    selected: &mut BTreeSet<u16>,
    drag_state: &mut Option<bool>,
) {
    let avail_w = ui.available_width().max(300.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 214.0), Sense::click_and_drag());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);

    let pad_x = 16.0;
    let pad_top = 18.0;
    let pad_bot = 28.0;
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
        // Recessed brushed obsidian chassis frame
        p.rect(
            rect,
            CornerRadius::same(12),
            Color32::from_rgb(0x0B, 0x0E, 0x15),
            Stroke::new(1.0_f32, BORDER_STRONG),
            StrokeKind::Inside,
        );
        // Subtle top bevel highlight
        p.line_segment(
            [Pos2::new(rect.left() + 14.0, rect.top() + 1.5), Pos2::new(rect.right() - 14.0, rect.top() + 1.5)],
            Stroke::new(1.0_f32, with_alpha(TEXT_SECONDARY, 30)),
        );

        for (i, &z) in ZONE_24_KEYCODES.iter().enumerate() {
            let x = rect.left() + pad_x + (i as f32) * (bar_w + gap);
            let bar = Rect::from_min_size(Pos2::new(x, rect.top() + pad_top), Vec2::new(bar_w, bar_h));
            let [r, g, b] = colors.get(&z).copied().unwrap_or([28, 34, 48]);
            let is_sel = selected.contains(&z);
            let is_hov = hovered_zone == Some(z);
            let is_lit = r > 18 || g > 18 || b > 18;

            // Soft underglow halo behind lit zones
            if is_lit {
                let glow_rect = bar.expand2(Vec2::new(2.0, 3.0));
                p.rect_filled(
                    glow_rect,
                    CornerRadius::same(7),
                    Color32::from_rgba_unmultiplied(r, g, b, 34),
                );
            }

            let fill = Color32::from_rgb(r.max(24), g.max(28), b.max(38));
            let border = if is_sel {
                Stroke::new(1.8_f32, Color32::WHITE)
            } else if is_hov {
                Stroke::new(1.3_f32, ACCENT)
            } else {
                Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(255, 255, 255, 22))
            };
            p.rect(bar, CornerRadius::same(5), fill, border, StrokeKind::Inside);

            // Realistic dark keycap silhouettes overlaid onto each LED column (6 laptop key rows)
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
                    CornerRadius::same(3),
                    Color32::from_rgba_unmultiplied(8, 10, 16, 138),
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
                Pos2::new(bar.center().x, bar.bottom() + 13.0),
                Align2::CENTER_CENTER,
                format!("{z:02}"),
                FontId::new(9.5, FontFamily::Monospace),
                txt_col,
            );
        }
    }
}
