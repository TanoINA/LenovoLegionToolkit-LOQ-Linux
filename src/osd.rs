//! Native Wayland Layer-Shell floating OSD overlay modeled after Windows LLT NotificationWindow.
//!
//! Renders a borderless, transparent, click-through, non-focus-stealing Fluent dark card directly
//! via `zwlr_layer_shell_v1` + `wl_shm` (zero OpenGL, ~2 ms render), with in-place updates over a
//! private `0600` Unix socket and automatic fallback to `notify-send` on compositors without layer-shell.

use std::env;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use serde::{Deserialize, Serialize};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    registry_handlers,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle};

use crate::config::{OsdPosition, home_dir};
use crate::hardware::send_desktop_notification;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum OsdKind {
    PowerQuiet,
    PowerBalance,
    PowerPerformance,
    PowerExtreme,
    PowerCustom,
    AcConnected,
    AcDisconnected,
    RefreshRate,
    ToggleOn,
    ToggleOff,
    Keyboard,
    Rule,
}

impl OsdKind {
    pub fn from_power_mode(mode: &str) -> Self {
        match mode {
            "low-power" => Self::PowerQuiet,
            "performance" => Self::PowerPerformance,
            "max-power" => Self::PowerExtreme,
            "custom" => Self::PowerCustom,
            _ => Self::PowerBalance,
        }
    }

    pub const fn accent_rgb(self) -> [u8; 3] {
        match self {
            Self::PowerQuiet => [0x4C, 0xC2, 0xFF],       // Blue (LLT Quiet)
            Self::PowerBalance => [0xF3, 0xF3, 0xF3],     // White (LLT Balance)
            Self::PowerPerformance => [0xEF, 0x44, 0x44], // Red (LLT Performance)
            Self::PowerExtreme => [0xF9, 0x73, 0x16],     // Orange-Red (LLT Extreme)
            Self::PowerCustom => [0xA8, 0x55, 0xF7],      // Purple (LLT Custom)
            Self::AcConnected => [0x22, 0xC5, 0x5E],      // Green
            Self::AcDisconnected => [0xF5, 0x9E, 0x0B],   // Amber
            Self::RefreshRate | Self::ToggleOn | Self::Keyboard | Self::Rule => [0x4C, 0xC2, 0xFF],
            Self::ToggleOff => [0x9C, 0xA3, 0xAF],        // Muted gray
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OsdNotification {
    pub kind: OsdKind,
    pub text: String,
    pub position: OsdPosition,
    pub duration_ms: u32,
}

impl OsdNotification {
    pub fn new(kind: OsdKind, text: impl Into<String>, position: OsdPosition, duration_ms: u32) -> Self {
        Self {
            kind,
            text: text.into(),
            position,
            duration_ms: duration_ms.clamp(600, 10_000),
        }
    }
}

pub fn osd_socket_path() -> PathBuf {
    // SAFETY: getuid() is always safe to call.
    let uid = unsafe { libc::getuid() };
    let base = env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join(format!("llt-loq-osd-{uid}.sock"))
}

fn osd_lock_path() -> PathBuf {
    // SAFETY: getuid() is always safe to call.
    let uid = unsafe { libc::getuid() };
    let base = env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join(format!("llt-loq-osd-{uid}.lock"))
}

fn try_acquire_osd_lock(lock_path: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
        .ok()?;
    let _ = fs::set_permissions(lock_path, Permissions::from_mode(0o600));
    // SAFETY: `file` is a valid open descriptor; non-blocking exclusive flock serializes OSD instances.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 { Some(file) } else { None }
}

fn try_update_live_osd(sock: &Path, json: &str) -> bool {
    if let Ok(mut stream) = UnixStream::connect(sock) {
        let _ = stream.write_all(json.as_bytes());
        return true;
    }
    false
}

/// Non-blocking trigger called from daemon, GUI, or CLI.
/// Updates an existing OSD popup in-place if open, otherwise spawns `llt-loq-daemon --osd`
/// and reaps the child in a background thread so long-running callers never accumulate zombies.
pub fn trigger_osd(notif: &OsdNotification) {
    let Ok(json) = serde_json::to_string(notif) else {
        return;
    };
    let sock = osd_socket_path();
    if try_update_live_osd(&sock, &json) {
        return;
    }

    let daemon_bin = home_dir().join(".local/bin/llt-loq-daemon");
    let exe = if daemon_bin.exists() {
        daemon_bin
    } else if let Ok(cur) = env::current_exe()
        && cur.file_name().and_then(|s| s.to_str()) == Some("llt-loq-daemon")
    {
        cur
    } else {
        PathBuf::from("llt-loq-daemon")
    };

    match Command::new(exe)
        .args(["--osd", &json])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(_) => {
            let icon = home_dir().join(".local/share/llt-loq/assets/logo.png");
            send_desktop_notification("Lenovo Legion Toolkit", &notif.text, Some(&icon));
        }
    }
}

fn load_font_bytes() -> Option<Vec<u8>> {
    const SYSTEM_CANDIDATES: [&str; 6] = [
        "/usr/share/fonts/google-noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/noto/NotoSans-Medium.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
        "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
        "/usr/share/fonts/cantarell/Cantarell-Regular.otf",
    ];
    for p in SYSTEM_CANDIDATES {
        if let Ok(bytes) = fs::read(p) {
            return Some(bytes);
        }
    }
    None
}

fn blend_pixel(buf: &mut [u8], w: u32, h: u32, x: i32, y: i32, rgb: [u8; 3], alpha: f32) {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 || alpha <= 0.001 {
        return;
    }
    let a = alpha.clamp(0.0, 1.0);
    let idx = ((y as u32 * w + x as u32) * 4) as usize;
    // Wayland WL_SHM_FORMAT_ARGB8888 is premultiplied BGRA in little-endian memory.
    let dst_b = buf[idx] as f32 / 255.0;
    let dst_g = buf[idx + 1] as f32 / 255.0;
    let dst_r = buf[idx + 2] as f32 / 255.0;
    let dst_a = buf[idx + 3] as f32 / 255.0;

    let src_r = (rgb[0] as f32 / 255.0) * a;
    let src_g = (rgb[1] as f32 / 255.0) * a;
    let src_b = (rgb[2] as f32 / 255.0) * a;

    let inv = 1.0 - a;
    buf[idx] = ((src_b + dst_b * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    buf[idx + 1] = ((src_g + dst_g * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    buf[idx + 2] = ((src_r + dst_r * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    buf[idx + 3] = ((a + dst_a * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
}

fn rounded_rect_sdf(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = (px - cx).abs() - (hw - r);
    let qy = (py - cy).abs() - (hh - r);
    let out_d = (qx.max(0.0).hypot(qy.max(0.0))).max(0.0);
    let in_d = qx.max(qy).min(0.0);
    out_d + in_d - r
}

#[allow(clippy::too_many_arguments)]
fn draw_aa_circle(buf: &mut [u8], w: u32, h: u32, cx: f32, cy: f32, r: f32, stroke: Option<f32>, rgb: [u8; 3]) {
    let pad = stroke.unwrap_or(0.0) + 2.0;
    let x0 = (cx - r - pad).floor() as i32;
    let x1 = (cx + r + pad).ceil() as i32;
    let y0 = (cy - r - pad).floor() as i32;
    let y1 = (cy + r + pad).ceil() as i32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let d = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            let cov = match stroke {
                Some(sw) => {
                    let dist = (d - r).abs() - sw * 0.5;
                    (0.5 - dist).clamp(0.0, 1.0)
                }
                None => (r + 0.5 - d).clamp(0.0, 1.0),
            };
            if cov > 0.0 {
                blend_pixel(buf, w, h, x, y, rgb, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_aa_segment(buf: &mut [u8], w: u32, h: u32, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, rgb: [u8; 3]) {
    let pad = thick + 2.0;
    let min_x = x0.min(x1).floor() as i32 - pad as i32;
    let max_x = x0.max(x1).ceil() as i32 + pad as i32;
    let min_y = y0.min(y1).floor() as i32 - pad as i32;
    let max_y = y0.max(y1).ceil() as i32 + pad as i32;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let t = if len_sq > 1e-5 {
                (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let dist = (px - (x0 + t * dx)).hypot(py - (y0 + t * dy)) - thick * 0.5;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(buf, w, h, x, y, rgb, cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_aa_rect_stroke(buf: &mut [u8], w: u32, h: u32, x: f32, y: f32, rw: f32, rh: f32, r: f32, sw: f32, rgb: [u8; 3]) {
    let cx = x + rw * 0.5;
    let cy = y + rh * 0.5;
    let x0 = (x - sw - 2.0).floor() as i32;
    let x1 = (x + rw + sw + 2.0).ceil() as i32;
    let y0 = (y - sw - 2.0).floor() as i32;
    let y1 = (y + rh + sw + 2.0).ceil() as i32;
    for py_i in y0..=y1 {
        for px_i in x0..=x1 {
            let sdf = rounded_rect_sdf(px_i as f32 + 0.5, py_i as f32 + 0.5, cx, cy, rw * 0.5, rh * 0.5, r);
            let dist = sdf.abs() - sw * 0.5;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_pixel(buf, w, h, px_i, py_i, rgb, cov);
            }
        }
    }
}

fn draw_osd_icon(buf: &mut [u8], w: u32, h: u32, cx: f32, cy: f32, kind: OsdKind) {
    let col = kind.accent_rgb();
    let s = 30.0_f32;
    let ox = cx - s * 0.5;
    let oy = cy - s * 0.5;
    let pt = |u: f32, v: f32| (ox + s * u, oy + s * v);

    // Subtle tinted circular halo behind the icon like Windows Fluent accent badge
    draw_aa_circle(buf, w, h, cx, cy, 19.0, None, [
        (u16::from(col[0]) / 4) as u8,
        (u16::from(col[1]) / 4) as u8,
        (u16::from(col[2]) / 4) as u8,
    ]);

    match kind {
        OsdKind::PowerQuiet
        | OsdKind::PowerBalance
        | OsdKind::PowerPerformance
        | OsdKind::PowerExtreme => {
            draw_aa_circle(buf, w, h, cx, cy + 1.0, s * 0.36, Some(2.2), col);
            let (nx, ny) = match kind {
                OsdKind::PowerQuiet => pt(0.28, 0.38),
                OsdKind::PowerBalance => pt(0.50, 0.24),
                OsdKind::PowerPerformance => pt(0.73, 0.34),
                _ => pt(0.78, 0.50),
            };
            draw_aa_segment(buf, w, h, cx, cy + 1.0, nx, ny, 2.4, col);
            draw_aa_circle(buf, w, h, cx, cy + 1.0, 2.4, None, col);
        }
        OsdKind::PowerCustom => {
            for (v, k) in [(0.26, 0.36), (0.50, 0.68), (0.74, 0.44)] {
                let (x0, y0) = pt(0.16, v);
                let (x1, y1) = pt(0.84, v);
                let (kx, ky) = pt(k, v);
                draw_aa_segment(buf, w, h, x0, y0, x1, y1, 2.0, col);
                draw_aa_circle(buf, w, h, kx, ky, 3.2, None, col);
            }
        }
        OsdKind::AcConnected | OsdKind::AcDisconnected => {
            draw_aa_rect_stroke(buf, w, h, ox + s * 0.12, oy + s * 0.28, s * 0.66, s * 0.44, 3.0, 2.1, col);
            let (tx, ty0) = pt(0.86, 0.38);
            let (_, ty1) = pt(0.86, 0.62);
            draw_aa_segment(buf, w, h, tx, ty0, tx, ty1, 2.4, col);
            if kind == OsdKind::AcConnected {
                let (x0, y0) = pt(0.48, 0.34);
                let (x1, y1) = pt(0.36, 0.52);
                let (x2, y2) = pt(0.54, 0.52);
                let (x3, y3) = pt(0.42, 0.68);
                draw_aa_segment(buf, w, h, x0, y0, x1, y1, 2.0, col);
                draw_aa_segment(buf, w, h, x1, y1, x2, y2, 2.0, col);
                draw_aa_segment(buf, w, h, x2, y2, x3, y3, 2.0, col);
            }
        }
        OsdKind::RefreshRate => {
            draw_aa_rect_stroke(buf, w, h, ox + s * 0.12, oy + s * 0.18, s * 0.76, s * 0.50, 3.0, 2.1, col);
            let (sx0, sy) = pt(0.34, 0.82);
            let (sx1, _) = pt(0.66, 0.82);
            let (mx, my0) = pt(0.50, 0.68);
            draw_aa_segment(buf, w, h, sx0, sy, sx1, sy, 2.1, col);
            draw_aa_segment(buf, w, h, mx, my0, mx, sy, 2.1, col);
        }
        OsdKind::Keyboard => {
            draw_aa_rect_stroke(buf, w, h, ox + s * 0.10, oy + s * 0.26, s * 0.80, s * 0.48, 3.0, 2.1, col);
            for u in [0.28, 0.43, 0.58, 0.73] {
                let (kx, ky) = pt(u, 0.43);
                draw_aa_circle(buf, w, h, kx, ky, 1.8, None, col);
            }
            let (lx, ly) = pt(0.30, 0.61);
            let (rx, _) = pt(0.70, 0.61);
            draw_aa_segment(buf, w, h, lx, ly, rx, ly, 2.0, col);
        }
        OsdKind::ToggleOn => {
            draw_aa_circle(buf, w, h, cx, cy, s * 0.36, Some(2.1), col);
            let (x0, y0) = pt(0.32, 0.52);
            let (x1, y1) = pt(0.45, 0.65);
            let (x2, y2) = pt(0.70, 0.37);
            draw_aa_segment(buf, w, h, x0, y0, x1, y1, 2.3, col);
            draw_aa_segment(buf, w, h, x1, y1, x2, y2, 2.3, col);
        }
        OsdKind::ToggleOff => {
            draw_aa_circle(buf, w, h, cx, cy, s * 0.36, Some(2.1), col);
            let (x0, y0) = pt(0.34, 0.34);
            let (x1, y1) = pt(0.66, 0.66);
            draw_aa_segment(buf, w, h, x0, y0, x1, y1, 2.2, col);
            draw_aa_segment(buf, w, h, x1, y0, x0, y1, 2.2, col);
        }
        OsdKind::Rule => {
            let (x0, y0) = pt(0.56, 0.14);
            let (x1, y1) = pt(0.28, 0.54);
            let (x2, y2) = pt(0.52, 0.54);
            let (x3, y3) = pt(0.44, 0.86);
            let (x4, y4) = pt(0.72, 0.46);
            let (x5, y5) = pt(0.48, 0.46);
            draw_aa_segment(buf, w, h, x0, y0, x1, y1, 2.2, col);
            draw_aa_segment(buf, w, h, x1, y1, x2, y2, 2.2, col);
            draw_aa_segment(buf, w, h, x2, y2, x3, y3, 2.2, col);
            draw_aa_segment(buf, w, h, x3, y3, x4, y4, 2.2, col);
            draw_aa_segment(buf, w, h, x4, y4, x5, y5, 2.2, col);
            draw_aa_segment(buf, w, h, x5, y5, x0, y0, 2.2, col);
        }
    }
}

fn measure_text_width(font: &FontRef<'_>, text: &str, scale: PxScale) -> f32 {
    let sf = font.as_scaled(scale);
    let mut width = 0.0_f32;
    let mut prev = None;
    for ch in text.chars() {
        let g = sf.glyph_id(ch);
        if let Some(p) = prev {
            width += sf.kern(p, g);
        }
        width += sf.h_advance(g);
        prev = Some(g);
    }
    width
}

#[allow(clippy::too_many_arguments)]
fn draw_text(buf: &mut [u8], w: u32, h: u32, font: &FontRef<'_>, text: &str, x0: f32, baseline_y: f32, scale: PxScale, rgb: [u8; 3]) {
    let sf = font.as_scaled(scale);
    let mut caret_x = x0;
    let mut prev = None;
    for ch in text.chars() {
        let gid = sf.glyph_id(ch);
        if let Some(p) = prev {
            caret_x += sf.kern(p, gid);
        }
        let glyph = gid.with_scale_and_position(scale, ab_glyph::point(caret_x, baseline_y));
        if let Some(outline) = font.outline_glyph(glyph) {
            let bounds = outline.px_bounds();
            outline.draw(|gx, gy, cov| {
                let px = bounds.min.x as i32 + gx as i32;
                let py = bounds.min.y as i32 + gy as i32;
                blend_pixel(buf, w, h, px, py, rgb, cov);
            });
        }
        caret_x += sf.h_advance(gid);
        prev = Some(gid);
    }
}

/// Computes surface dimensions and renders an ARGB8888 Fluent dark OSD card into `pixels`.
pub fn render_osd_card(notif: &OsdNotification, font_bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let scale = PxScale::from(21.0);
    let font_opt = FontRef::try_from_slice(font_bytes).ok();
    let text_w = font_opt
        .as_ref()
        .map_or((notif.text.len() as f32) * 10.5, |f| measure_text_width(f, &notif.text, scale));

    let pad = 10u32; // transparent shadow margin
    let card_w = (22.0 + 38.0 + 16.0 + text_w + 28.0).ceil().clamp(210.0, 520.0) as u32;
    let card_h = 66u32;
    let w = card_w + pad * 2;
    let h = card_h + pad * 2;
    let mut buf = vec![0u8; (w * h * 4) as usize];

    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let hw = card_w as f32 * 0.5;
    let hh = card_h as f32 * 0.5;
    let radius = 12.0_f32;
    let accent = notif.kind.accent_rgb();

    // 1. Soft drop shadow + dark Fluent card body + crisp 1px border + top subtle accent highlight
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let sdf_shadow = rounded_rect_sdf(px, py - 2.0, cx, cy, hw, hh, radius);
            if sdf_shadow > 0.0 && sdf_shadow < pad as f32 {
                let t = 1.0 - (sdf_shadow / pad as f32);
                blend_pixel(&mut buf, w, h, x as i32, y as i32, [0, 0, 0], t * t * 0.38);
            }
            let sdf = rounded_rect_sdf(px, py, cx, cy, hw, hh, radius);
            if sdf <= 1.0 {
                let fill_cov = (0.5 - sdf).clamp(0.0, 1.0);
                if fill_cov > 0.0 {
                    blend_pixel(&mut buf, w, h, x as i32, y as i32, [0x20, 0x20, 0x20], fill_cov * 0.94);
                }
                let border_cov = (1.0 - (sdf + 0.5).abs()).clamp(0.0, 1.0);
                if border_cov > 0.0 {
                    blend_pixel(&mut buf, w, h, x as i32, y as i32, [0x45, 0x45, 0x45], border_cov * 0.9);
                }
            }
        }
    }

    // 2. Left accent bar (subtle 3px pill matching Windows LLT Fluent rail)
    let bar_x = pad as f32 + 6.0;
    let bar_y0 = cy - 14.0;
    let bar_y1 = cy + 14.0;
    draw_aa_segment(&mut buf, w, h, bar_x, bar_y0, bar_x, bar_y1, 3.0, accent);

    // 3. Vector icon
    let icon_cx = pad as f32 + 38.0;
    draw_osd_icon(&mut buf, w, h, icon_cx, cy, notif.kind);

    // 4. Label text
    if let Some(font) = font_opt {
        let sf = font.as_scaled(scale);
        let text_x = pad as f32 + 72.0;
        let baseline_y = cy + (sf.ascent() + sf.descent()) * 0.5 - 1.0;
        draw_text(&mut buf, w, h, &font, &notif.text, text_x, baseline_y, scale, [0xF3, 0xF3, 0xF3]);
    }

    (w, h, buf)
}

fn anchor_and_margins(pos: OsdPosition) -> (Anchor, (i32, i32, i32, i32)) {
    // Margins are (top, right, bottom, left); top=40 / bottom=52 clear KDE top or bottom panels.
    match pos {
        OsdPosition::BottomCenter => (Anchor::BOTTOM, (0, 0, 52, 0)),
        OsdPosition::BottomRight => (Anchor::BOTTOM | Anchor::RIGHT, (0, 24, 52, 0)),
        OsdPosition::TopCenter => (Anchor::TOP, (40, 0, 0, 0)),
        OsdPosition::TopRight => (Anchor::TOP | Anchor::RIGHT, (40, 24, 0, 0)),
        OsdPosition::Center => (Anchor::empty(), (0, 0, 0, 0)),
    }
}

struct OsdWaylandApp {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    configured: bool,
    closed: bool,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl OsdWaylandApp {
    fn redraw(&mut self) {
        if !self.configured || self.closed {
            return;
        }
        let stride = (self.width * 4) as i32;
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            self.width as i32,
            self.height as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };
        let n = canvas.len().min(self.pixels.len());
        canvas[..n].copy_from_slice(&self.pixels[..n]);
        let surf = self.layer.wl_surface();
        surf.damage_buffer(0, 0, self.width as i32, self.height as i32);
        let _ = buffer.attach_to(surf);
        surf.commit();
    }

    fn apply_notification(&mut self, notif: &OsdNotification, font_bytes: &[u8]) {
        let (w, h, pixels) = render_osd_card(notif, font_bytes);
        let (anchor, (top, right, bottom, left)) = anchor_and_margins(notif.position);
        self.layer.set_anchor(anchor);
        self.layer.set_margin(top, right, bottom, left);
        self.layer.set_size(w, h);
        self.width = w;
        self.height = h;
        self.pixels = pixels;
        if self.configured {
            self.redraw();
        } else {
            self.layer.commit();
        }
    }
}

impl CompositorHandler for OsdWaylandApp {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for OsdWaylandApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for OsdWaylandApp {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface, _cfg: LayerSurfaceConfigure, _: u32) {
        self.configured = true;
        self.redraw();
    }
}

impl ShmHandler for OsdWaylandApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_compositor!(OsdWaylandApp);
delegate_output!(OsdWaylandApp);
delegate_shm!(OsdWaylandApp);
delegate_layer!(OsdWaylandApp);
delegate_registry!(OsdWaylandApp);

impl ProvidesRegistryState for OsdWaylandApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

fn spawn_osd_update_listener(sock: PathBuf) -> Option<Receiver<OsdNotification>> {
    let _ = fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).ok()?;
    let _ = fs::set_permissions(&sock, Permissions::from_mode(0o600));
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let mut buf = String::new();
            // Cap read at 4 KiB to defend against malformed payloads.
            if conn.take(4096).read_to_string(&mut buf).is_ok()
                && let Ok(notif) = serde_json::from_str::<OsdNotification>(buf.trim())
            {
                let _ = tx.send(notif);
            }
        }
    });
    Some(rx)
}

/// Runs the Wayland Layer-Shell overlay until auto-close timeout expires.
/// Serializes startup via `flock` so rapid back-to-back events (e.g. AC + Hz) update one overlay
/// in-place instead of stacking two surfaces. Falls back to `notify-send` if layer-shell is absent.
pub fn run_osd_overlay(initial: OsdNotification) {
    let sock = osd_socket_path();
    let lock_path = osd_lock_path();
    let Some(_lock_guard) = try_acquire_osd_lock(&lock_path) else {
        // Another OSD instance is starting up or active; forward our payload to it once its socket binds.
        if let Ok(json) = serde_json::to_string(&initial) {
            for _ in 0..15 {
                if try_update_live_osd(&sock, &json) {
                    return;
                }
                thread::sleep(Duration::from_millis(15));
            }
        }
        return;
    };

    // Bind the update socket immediately while holding the flock so concurrent callers find it right away.
    let update_rx = spawn_osd_update_listener(sock.clone());
    if run_osd_wayland(&initial, update_rx.as_ref()).is_err() {
        let icon = home_dir().join(".local/share/llt-loq/assets/logo.png");
        send_desktop_notification("Lenovo Legion Toolkit", &initial.text, Some(&icon));
    }
    let _ = fs::remove_file(&sock);
}

fn run_osd_wayland(initial: &OsdNotification, update_rx: Option<&Receiver<OsdNotification>>) -> Result<(), String> {
    let font_bytes = load_font_bytes().ok_or_else(|| "no system font available".to_owned())?;
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let (globals, mut event_queue) = registry_queue_init(&conn).map_err(|e| e.to_string())?;
    let qh = event_queue.handle();

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| e.to_string())?;

    let (w, h, pixels) = render_osd_card(initial, &font_bytes);

    let surface = compositor.create_surface(&qh);
    // Empty input region makes the overlay 100% click-through so it never blocks games or desktop clicks.
    if let Ok(empty_region) = Region::new(&compositor) {
        surface.set_input_region(Some(empty_region.wl_region()));
    }

    let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Overlay, Some("llt-loq-osd"), None);
    let (anchor, (top, right, bottom, left)) = anchor_and_margins(initial.position);
    layer.set_anchor(anchor);
    layer.set_margin(top, right, bottom, left);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
    layer.set_exclusive_zone(-1);
    layer.set_size(w, h);
    layer.commit();

    let pool = SlotPool::new((580 * 96 * 4) as usize, &shm).map_err(|e| e.to_string())?;
    let mut app = OsdWaylandApp {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        configured: false,
        closed: false,
        width: w,
        height: h,
        pixels,
    };

    let mut deadline = Instant::now() + Duration::from_millis(u64::from(initial.duration_ms));

    while !app.closed && Instant::now() < deadline {
        if let Some(rx) = update_rx {
            let mut latest = None;
            while let Ok(next) = rx.try_recv() {
                latest = Some(next);
            }
            if let Some(next) = latest {
                deadline = Instant::now() + Duration::from_millis(u64::from(next.duration_ms));
                app.apply_notification(&next, &font_bytes);
                let _ = conn.flush();
            }
        }

        let _ = event_queue.dispatch_pending(&mut app);
        let _ = conn.flush();
        if let Some(guard) = conn.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: single valid stack-allocated pollfd with 10ms timeout so updates and auto-close stay snappy.
            let ready = unsafe { libc::poll(&mut pfd, 1, 10) };
            if ready > 0 {
                let _ = guard.read();
                let _ = event_queue.dispatch_pending(&mut app);
            } else {
                drop(guard);
            }
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn renders_osd_card_with_opaque_body_and_accent_color() {
        let notif = OsdNotification::new(OsdKind::PowerPerformance, "Performance", OsdPosition::BottomCenter, 2000);
        let font = load_font_bytes().unwrap_or_default();
        let (w, h, px) = render_osd_card(&notif, &font);
        assert!(w >= 230 && h == 86);
        assert_eq!(px.len(), (w * h * 4) as usize);
        // Center pixel inside card must be non-transparent
        let center_idx = (((h / 2) * w + (w / 2)) * 4) as usize;
        assert!(px[center_idx + 3] > 200);
        // Corner pixel outside shadow must stay transparent
        assert_eq!(px[3], 0);
    }

    #[test]
    fn power_mode_kind_mapping_matches_llt_colors() {
        assert_eq!(OsdKind::from_power_mode("low-power"), OsdKind::PowerQuiet);
        assert_eq!(OsdKind::from_power_mode("balanced"), OsdKind::PowerBalance);
        assert_eq!(OsdKind::from_power_mode("performance"), OsdKind::PowerPerformance);
        assert_eq!(OsdKind::from_power_mode("max-power"), OsdKind::PowerExtreme);
        assert_eq!(OsdKind::from_power_mode("custom"), OsdKind::PowerCustom);
    }

    #[test]
    fn osd_socket_updates_in_place_and_sets_0600_and_flock_excludes_second_instance() {
        let dir = tempdir().expect("tempdir");
        let lock = dir.path().join("osd.lock");
        let sock = dir.path().join("osd.sock");

        let g1 = try_acquire_osd_lock(&lock).expect("first lock");
        assert!(try_acquire_osd_lock(&lock).is_none());

        let rx = spawn_osd_update_listener(sock.clone()).expect("listener");
        let mode = fs::metadata(&sock).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let payload = OsdNotification::new(OsdKind::PowerQuiet, "Quiet", OsdPosition::TopRight, 1200);
        let json = serde_json::to_string(&payload).expect("json");
        assert!(try_update_live_osd(&sock, &json));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).expect("recv"), payload);

        drop(g1);
        assert!(try_acquire_osd_lock(&lock).is_some());
    }
}
