//! Pure Rust egui desktop GUI & KDE system tray for LenovoLegionToolkit-LOQ.

mod actions;
mod custom;
mod dashboard;
mod keyboard;
mod tray;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, Layout, RichText, Stroke, TextureHandle, Vec2,
};

use llt_loq::VERSION;
use llt_loq::config::{
    AutomationRule, AutostartMode, OsdPosition, RuleTrigger, Settings, get_autostart_mode,
    load_rgb_profile, save_rgb_profile, set_autostart_mode,
};
use llt_loq::hardware::{
    BatteryInfo, DisplayInfo, DisplayMode, FanCurvePoint, GPU_OC_CORE_MAX, GPU_OC_CORE_MIN,
    GPU_OC_MEM_MAX, GPU_OC_MEM_MIN, GPU_WORKING_MODES, GpuInfo, GpuOcInfo, GpuState,
    HardwareToggles, MachineInfo, POWER_MODES, SysfsPaths, SystemMetrics, WmiLimit,
    fan_pwm_to_rpm, fan_rpm_to_pwm, gpu_mode_label, kill_dgpu_processes, power_mode_label,
    read_battery, read_brightness_percent,
    read_display_info, read_fan_curve, read_fan_fullspeed, read_fan_max_rpm, read_flip_to_start,
    read_gpu_info_ex, read_gpu_oc_info, read_gpu_working_mode, read_machine_info, read_mic_muted,
    read_power_mode, read_speaker_state, read_system_metrics, read_toggles, read_wmi_limits,
    reset_fan_curve_defaults, set_battery_mode, set_brightness_percent, set_custom_limits,
    set_display_scale, set_fan_curve, set_fan_fullspeed, set_flip_to_start, set_gpu_oc,
    set_gpu_working_mode, set_mic_muted, set_power_mode, set_refresh_rate_and_persist,
    set_resolution, set_speaker_muted, set_speaker_volume, set_toggle, turn_off_screen,
};
use llt_loq::keyboard_rgb::{
    CLOCKWISE_MODES, DIRECTIONS, SpectrumEffectLayer, SpectrumEffectType, ZONE_24_KEYCODES,
    apply_effects, find_spectrum_hidraw, get_brightness, get_profile, get_zone_states,
    reset_profile_default, set_brightness, set_profile,
};
use llt_loq::osd::{OsdKind, OsdNotification, trigger_osd};
use llt_loq::ui_widgets::{
    ACCENT, BG_INPUT, BG_SIDEBAR, BG_WINDOW, BORDER_CARD, COLOR_DANGER, COLOR_SUCCESS, COLOR_WARN,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, apply_fluent_theme, battery_color, fan_curve_chart,
    kv_group_row, nav_button, paint_vector_icon, panel_frame, power_mode_color, primary_button,
    progress_bar, rgb_24zone_canvas, row_divider, section_label, segmented_bar, setting_row,
    settings_group, status_indicator, telemetry_kv, text_mono, text_muted, text_semibold,
    thermal_color, toggle_switch,
};

const LOGO_PNG: &[u8] = include_bytes!("../../../assets/logo.png");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Dashboard,
    Battery,
    Actions,
    Keyboard,
    Custom,
    About,
}

impl Page {
    const TOP: [(Self, &'static str, &'static str); 5] = [
        (Self::Dashboard, "home", "Dashboard"),
        (Self::Battery, "battery", "Battery"),
        (Self::Actions, "actions", "Actions"),
        (Self::Keyboard, "keyboard", "Keyboard"),
        (Self::Custom, "sliders", "Custom"),
    ];

    fn from_arg(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "dashboard" => Some(Self::Dashboard),
            "battery" => Some(Self::Battery),
            "actions" => Some(Self::Actions),
            "keyboard" | "rgb" => Some(Self::Keyboard),
            "custom" => Some(Self::Custom),
            "about" => Some(Self::About),
            _ => None,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Battery => "Battery",
            Self::Actions => "Actions",
            Self::Keyboard => "Keyboard",
            Self::Custom => "Custom Mode",
            Self::About => "About",
        }
    }
}

type AudioSnapshot = (Option<bool>, Option<(u8, bool)>);

struct ActionOutcome {
    ok: bool,
    msg: String,
    display_update: Option<Option<DisplayInfo>>,
    audio_update: Option<AudioSnapshot>,
    daemon_status_update: Option<String>,
    rgb_zones_update: Option<BTreeMap<u16, [u8; 3]>>,
    rgb_profile_update: Option<u8>,
    rgb_brightness_update: Option<u8>,
    refresh_custom: bool,
    clear_wmi_dirty: bool,
    reload_settings: bool,
}

impl ActionOutcome {
    fn simple(ok: bool, msg: String) -> Self {
        Self {
            ok,
            msg,
            display_update: None,
            audio_update: None,
            daemon_status_update: None,
            rgb_zones_update: None,
            rgb_profile_update: None,
            rgb_brightness_update: None,
            refresh_custom: false,
            clear_wmi_dirty: false,
            reload_settings: false,
        }
    }
}

fn query_daemon_status() -> String {
    Command::new("systemctl")
        .args(["--user", "is-active", "llt-loq-daemon.service"])
        .output()
        .ok()
        .map(|o| {
            let s = String::from_utf8_lossy(&o.stdout).trim().to_owned();
            if s.is_empty() { "inactive".to_owned() } else { s }
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

fn decode_logo() -> Option<(Vec<u8>, u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(LOGO_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let rgba = img.into_raw();
    // ksni StatusNotifierItem expects ARGB32 network byte order.
    let mut argb = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        argb.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
    }
    Some((rgba, w, h, argb))
}

fn fmt_watts(w: f64, decimals: usize) -> String {
    if w.abs() < 0.05 {
        format!("{:.decimals$} W", 0.0)
    } else {
        format!("{w:+.decimals$} W")
    }
}

struct TelemetrySnapshot {
    power_mode: String,
    power_choices: Vec<String>,
    gpu_working_mode: Option<&'static str>,
    metrics: SystemMetrics,
    battery: BatteryInfo,
    toggles: HardwareToggles,
    flip_to_start: Option<bool>,
    brightness_pct: Option<u8>,
}

struct StartupBundle {
    display: Option<DisplayInfo>,
    mic_muted: Option<bool>,
    speaker: Option<(u8, bool)>,
    daemon_status: String,
    rgb_status: String,
    rgb_dev: Option<PathBuf>,
    rgb_brightness: Option<u8>,
    rgb_profile: Option<u8>,
    rgb_zones: BTreeMap<u16, [u8; 3]>,
}

type ActionTask = (Box<dyn FnOnce() -> ActionOutcome + Send>, egui::Context);

struct LltApp {
    paths: SysfsPaths,
    settings: Settings,
    machine: MachineInfo,
    page: Page,
    has_loaded: bool,
    status_text: String,
    status_ok: bool,

    last_poll: Instant,
    power_mode: String,
    power_choices: Vec<String>,
    gpu_working_mode: String,
    metrics: SystemMetrics,
    battery: BatteryInfo,
    toggles: HardwareToggles,
    flip_to_start: Option<bool>,
    mic_muted: Option<bool>,
    speaker_vol: Option<u8>,
    speaker_muted: Option<bool>,
    brightness_pct: Option<u8>,
    brightness_dragging: bool,
    display: Option<DisplayInfo>,
    last_bat_ac: Option<bool>,
    min_bat_w: Option<f64>,
    max_bat_w: Option<f64>,
    on_battery_since: Option<Instant>,

    telemetry_rx: Receiver<TelemetrySnapshot>,
    telemetry_tx: Sender<TelemetrySnapshot>,
    telemetry_polling: bool,

    gpu: GpuInfo,
    gpu_rx: Receiver<(GpuInfo, bool)>,
    gpu_tx: Sender<(GpuInfo, bool)>,
    gpu_polling: bool,
    gpu_poll_tick: u32,
    gpu_next_poll: Instant,
    show_dgpu_modal: bool,

    init_rx: Receiver<StartupBundle>,
    init_tx: Sender<StartupBundle>,

    action_rx: Receiver<ActionOutcome>,
    action_req_tx: Sender<ActionTask>,

    autostart: AutostartMode,
    daemon_status: String,
    rule_name: String,
    rule_trigger_kind: u8,
    rule_trigger_val: String,
    rule_bat_thresh: u8,
    rule_start_hhmm: String,
    rule_end_hhmm: String,
    rule_power: String,
    rule_hz: u32,
    rule_bright: i32,
    rule_rgb: i32,
    rule_rgb_prof: u8,
    rule_bat_mode: String,
    rule_max_fan: u8,
    rule_mic_mute: u8,
    rule_spk_mute: u8,
    rule_revert: bool,

    rgb_dev: Option<PathBuf>,
    rgb_status: String,
    rgb_brightness: u8,
    rgb_profile: u8,
    rgb_effect: SpectrumEffectType,
    rgb_speed: u8,
    rgb_direction: u8,
    rgb_clockwise: u8,
    rgb_colors: Vec<[u8; 3]>,
    rgb_layers: Vec<SpectrumEffectLayer>,
    rgb_zone_colors: BTreeMap<u16, [u8; 3]>,
    rgb_rx: Receiver<BTreeMap<u16, [u8; 3]>>,
    rgb_tx: Sender<BTreeMap<u16, [u8; 3]>>,
    rgb_polling: bool,
    rgb_selected: BTreeSet<u16>,
    rgb_drag_state: Option<bool>,
    last_rgb_poll: Instant,

    wmi_limits: Vec<WmiLimit>,
    wmi_values: BTreeMap<String, i64>,
    wmi_dirty: BTreeSet<String>,
    preset_name: String,
    selected_preset: String,
    fan_curve: Vec<FanCurvePoint>,
    fan_max_rpm: i64,
    fan_reset_mode: String,
    max_fan: Option<bool>,
    gpu_oc: GpuOcInfo,
    gpu_oc_core_mhz: i32,
    gpu_oc_mem_mhz: i32,

    logo_tex: Option<TextureHandle>,
    logo_rgba: Option<(Vec<u8>, u32, u32)>,
}

impl LltApp {
    fn new(initial_page: Page, logo_rgba: Option<(Vec<u8>, u32, u32)>) -> Self {
        let paths = SysfsPaths::default();
        let settings = Settings::load(None);
        let gpu_oc_core_mhz = settings.gpu_oc_core_mhz.clamp(GPU_OC_CORE_MIN, GPU_OC_CORE_MAX);
        let gpu_oc_mem_mhz = settings.gpu_oc_mem_mhz.clamp(GPU_OC_MEM_MIN, GPU_OC_MEM_MAX);
        let machine = read_machine_info(&paths);
        let (telemetry_tx, telemetry_rx) = mpsc::channel();
        let (gpu_tx, gpu_rx) = mpsc::channel();
        let (init_tx, init_rx) = mpsc::channel();
        let (rgb_tx, rgb_rx) = mpsc::channel();
        let (action_tx, action_rx) = mpsc::channel();
        let (action_req_tx, action_req_rx) = mpsc::channel::<ActionTask>();
        // Single FIFO worker thread guarantees rapid UI clicks execute strictly in click order.
        thread::spawn(move || {
            for (work, ctx) in action_req_rx {
                let outcome = work();
                let _ = action_tx.send(outcome);
                ctx.request_repaint();
            }
        });
        let rgb_selected: BTreeSet<u16> = ZONE_24_KEYCODES.into_iter().collect();

        Self {
            paths,
            settings,
            machine,
            page: initial_page,
            has_loaded: false,
            status_text: "Ready".to_owned(),
            status_ok: true,
            last_poll: Instant::now() - Duration::from_secs(10),
            power_mode: "balanced".to_owned(),
            power_choices: POWER_MODES.iter().map(|&s| s.to_owned()).collect(),
            gpu_working_mode: "hybrid-auto".to_owned(),
            metrics: SystemMetrics::default(),
            battery: BatteryInfo::default(),
            toggles: HardwareToggles::default(),
            flip_to_start: None,
            mic_muted: None,
            speaker_vol: None,
            speaker_muted: None,
            brightness_pct: None,
            brightness_dragging: false,
            display: None,
            last_bat_ac: None,
            min_bat_w: None,
            max_bat_w: None,
            on_battery_since: None,
            telemetry_rx,
            telemetry_tx,
            telemetry_polling: false,
            gpu: GpuInfo::default(),
            gpu_rx,
            gpu_tx,
            gpu_polling: false,
            gpu_poll_tick: 0,
            gpu_next_poll: Instant::now() - Duration::from_secs(1),
            show_dgpu_modal: false,
            init_rx,
            init_tx,
            action_rx,
            action_req_tx,
            autostart: get_autostart_mode(None),
            daemon_status: "checking...".to_owned(),
            rule_name: String::new(),
            rule_trigger_kind: 0,
            rule_trigger_val: String::new(),
            rule_bat_thresh: 25,
            rule_start_hhmm: "22:00".to_owned(),
            rule_end_hhmm: "06:00".to_owned(),
            rule_power: String::new(),
            rule_hz: 0,
            rule_bright: -1,
            rule_rgb: -1,
            rule_rgb_prof: 0,
            rule_bat_mode: String::new(),
            rule_max_fan: 0,
            rule_mic_mute: 0,
            rule_spk_mute: 0,
            rule_revert: true,
            rgb_dev: None,
            rgb_status: "Checking HID device...".to_owned(),
            rgb_brightness: 5,
            rgb_profile: 1,
            rgb_effect: SpectrumEffectType::Always,
            rgb_speed: 2,
            rgb_direction: 4,
            rgb_clockwise: 1,
            rgb_colors: vec![[76, 194, 255]],
            rgb_layers: Vec::new(),
            rgb_zone_colors: BTreeMap::new(),
            rgb_rx,
            rgb_tx,
            rgb_polling: false,
            rgb_selected,
            rgb_drag_state: None,
            last_rgb_poll: Instant::now(),
            wmi_limits: Vec::new(),
            wmi_values: BTreeMap::new(),
            wmi_dirty: BTreeSet::new(),
            preset_name: String::new(),
            selected_preset: String::new(),
            fan_curve: Vec::new(),
            fan_max_rpm: 10_000,
            fan_reset_mode: "balanced".to_owned(),
            max_fan: None,
            gpu_oc: GpuOcInfo::default(),
            gpu_oc_core_mhz,
            gpu_oc_mem_mhz,
            logo_tex: None,
            logo_rgba,
        }
    }

    fn run_bg_action(
        &mut self,
        ctx: &egui::Context,
        pending_msg: &str,
        work: impl FnOnce() -> ActionOutcome + Send + 'static,
    ) {
        self.status_ok = true;
        self.status_text = pending_msg.to_owned();
        let _ = self.action_req_tx.send((Box::new(work), ctx.clone()));
    }

    fn set_status(&mut self, msg: impl Into<String>, ok: bool) {
        self.status_ok = ok;
        self.status_text = format!("{}{}", if ok { "OK: " } else { "Error: " }, msg.into());
    }

    /// Reloads latest settings.json from disk before mutating and saving, preventing a stale GUI
    /// window from overwriting Tray or CLI changes (e.g. refresh rate persistence).
    fn update_settings_on_disk(&mut self, ok_msg: &str, mutate: impl FnOnce(&mut Settings)) {
        let mut latest = Settings::load(None);
        mutate(&mut latest);
        match latest.save(None) {
            Ok(_) => {
                self.settings = latest;
                self.set_status(ok_msg, true);
            }
            Err(e) => self.set_status(e, false),
        }
    }

    fn spawn_async_bundle_refresh(&self, ctx: &egui::Context) {
        let tx = self.init_tx.clone();
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let display = read_display_info();
            let mic_muted = read_mic_muted();
            let speaker = read_speaker_state();
            let daemon_status = query_daemon_status();
            let st = find_spectrum_hidraw();
            let rgb_dev = st.hidraw_path.filter(|_| st.readable_writable);
            let (rgb_brightness, rgb_profile, rgb_zones) = if let Some(ref dev) = rgb_dev {
                (
                    get_brightness(dev).ok().map(|b| b.min(9)),
                    get_profile(dev).ok(),
                    get_zone_states(dev).unwrap_or_default(),
                )
            } else {
                (None, None, BTreeMap::new())
            };
            let _ = tx.send(StartupBundle {
                display,
                mic_muted,
                speaker,
                daemon_status,
                rgb_status: st.reason,
                rgb_dev,
                rgb_brightness,
                rgb_profile,
                rgb_zones,
            });
            ctx_c.request_repaint();
        });
    }

    fn refresh_all(&mut self, ctx: &egui::Context) {
        // Fast sysfs reads run inline; slow subprocess/HID probes run off the UI thread so Frame 1 is instant.
        self.refresh_telemetry(ctx, true);
        self.brightness_pct = read_brightness_percent(&self.paths);
        self.refresh_custom_page();
        self.autostart = get_autostart_mode(None);
        self.spawn_async_bundle_refresh(ctx);
    }

    fn refresh_telemetry(&mut self, ctx: &egui::Context, force_pmon: bool) {
        self.last_poll = Instant::now();
        if !self.telemetry_polling {
            self.telemetry_polling = true;
            let tx = self.telemetry_tx.clone();
            let paths = self.paths.clone();
            let ctx_clone = ctx.clone();
            thread::spawn(move || {
                let (power_mode, power_choices) = read_power_mode(&paths);
                let snap = TelemetrySnapshot {
                    power_mode,
                    power_choices,
                    gpu_working_mode: read_gpu_working_mode(&paths),
                    metrics: read_system_metrics(&paths),
                    battery: read_battery(&paths),
                    toggles: read_toggles(&paths),
                    flip_to_start: read_flip_to_start(&paths),
                    brightness_pct: read_brightness_percent(&paths),
                };
                let _ = tx.send(snap);
                ctx_clone.request_repaint();
            });
        }

        let gpu_due = force_pmon || self.show_dgpu_modal || Instant::now() >= self.gpu_next_poll;
        if !self.gpu_polling && gpu_due {
            self.gpu_polling = true;
            let include_pmon =
                force_pmon || self.gpu_poll_tick % 4 == 0 || self.show_dgpu_modal;
            self.gpu_poll_tick = self.gpu_poll_tick.wrapping_add(1);
            let tx = self.gpu_tx.clone();
            let paths = self.paths.clone();
            let ctx_clone = ctx.clone();
            thread::spawn(move || {
                let info = read_gpu_info_ex(&paths, include_pmon);
                let _ = tx.send((info, include_pmon));
                ctx_clone.request_repaint();
            });
        }
    }

    fn refresh_custom_page(&mut self) {
        self.settings = Settings::load(None);
        self.wmi_limits = read_wmi_limits(&self.paths);
        for lim in &self.wmi_limits {
            if !self.wmi_dirty.contains(lim.key) {
                let v = lim
                    .current
                    .filter(|c| (*c >= lim.min_value) && (*c <= lim.max_value))
                    .unwrap_or(lim.default_value);
                self.wmi_values.insert(lim.key.to_owned(), v);
            }
        }
        if (self.selected_preset.is_empty() || !self.settings.custom_presets.contains_key(&self.selected_preset))
            && let Some(first) = self.settings.custom_presets.keys().next()
        {
            self.selected_preset.clone_from(first);
        } else if self.settings.custom_presets.is_empty() {
            self.selected_preset.clear();
        }
        self.fan_curve = read_fan_curve(&self.paths);
        self.fan_max_rpm = read_fan_max_rpm(&self.paths);
        self.max_fan = read_fan_fullspeed(&self.paths);
        self.gpu_oc = read_gpu_oc_info(&self.paths);
        if self.gpu_oc.enabled && self.gpu_oc.offsets_live {
            self.gpu_oc_core_mhz = self.gpu_oc.core_offset_mhz.clamp(GPU_OC_CORE_MIN, GPU_OC_CORE_MAX);
            self.gpu_oc_mem_mhz = self.gpu_oc.mem_offset_mhz.clamp(GPU_OC_MEM_MIN, GPU_OC_MEM_MAX);
        } else {
            self.gpu_oc_core_mhz = self.settings.gpu_oc_core_mhz.clamp(GPU_OC_CORE_MIN, GPU_OC_CORE_MAX);
            self.gpu_oc_mem_mhz = self.settings.gpu_oc_mem_mhz.clamp(GPU_OC_MEM_MIN, GPU_OC_MEM_MAX);
        }
    }

    fn poll_rgb_zones_async(&mut self, ctx: &egui::Context) {
        if self.rgb_polling || self.rgb_brightness == 0 {
            return;
        }
        let Some(dev) = self.rgb_dev.clone() else {
            return;
        };
        self.rgb_polling = true;
        let tx = self.rgb_tx.clone();
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let zones = get_zone_states(&dev).unwrap_or_default();
            let _ = tx.send(zones);
            ctx_c.request_repaint();
        });
    }

    fn available_hz(&self) -> Vec<u32> {
        let mut rates: Vec<u32> = self
            .display
            .as_ref()
            .map(|d| d.same_res_modes.iter().map(DisplayMode::rounded_hz).collect())
            .unwrap_or_default();
        rates.sort_unstable_by(|a, b| b.cmp(a));
        rates.dedup();
        if rates.is_empty() {
            vec![144, 60]
        } else {
            rates
        }
    }

    fn apply_hz(&mut self, hz: u32, ctx: &egui::Context) {
        let paths = self.paths.clone();
        self.run_bg_action(ctx, &format!("Switching refresh rate to {hz} Hz..."), move || {
            let (ok, msg) = set_refresh_rate_and_persist(hz, &paths);
            ActionOutcome {
                ok,
                msg,
                display_update: Some(read_display_info()),
                reload_settings: ok,
                ..ActionOutcome::simple(ok, String::new())
            }
        });
    }

    fn run_quick_action(&mut self, preset: &'static str, ctx: &egui::Context) {
        let sync_quiet = self.settings.sync_quiet_power_saver;
        let rgb_dev = self.rgb_dev.clone();
        let paths = self.paths.clone();
        self.run_bg_action(ctx, "Running Quick Action...", move || {
            let mut results: Vec<(bool, String)> = Vec::new();
            let mut rgb_br_upd = None;
            match preset {
                "battery_saver" => {
                    results.push(set_power_mode("low-power", sync_quiet));
                    results.push(set_refresh_rate_and_persist(60, &paths));
                    if let Some(ref dev) = rgb_dev {
                        match set_brightness(dev, 0) {
                            Ok(()) => {
                                rgb_br_upd = Some(0);
                                results.push((true, "RGB Off".to_owned()));
                            }
                            Err(e) => results.push((false, format!("RGB: {e}"))),
                        }
                    }
                }
                "balanced" => {
                    results.push(set_power_mode("balanced", sync_quiet));
                    results.push(set_refresh_rate_and_persist(144, &paths));
                }
                "gaming" => {
                    results.push(set_power_mode("performance", sync_quiet));
                    results.push(set_refresh_rate_and_persist(144, &paths));
                    results.push(set_toggle("winkey", false));
                }
                _ => {}
            }
            let all_ok = !results.is_empty() && results.iter().all(|(ok, _)| *ok);
            let summary = results
                .iter()
                .map(|(_, m)| m.as_str())
                .collect::<Vec<_>>()
                .join(" | ");
            ActionOutcome {
                ok: all_ok,
                msg: if summary.is_empty() { "Done".to_owned() } else { summary },
                display_update: Some(read_display_info()),
                rgb_brightness_update: rgb_br_upd,
                reload_settings: true,
                ..ActionOutcome::simple(all_ok, String::new())
            }
        });
    }

    fn current_rgb_layer(&self) -> SpectrumEffectLayer {
        let colors = if self.rgb_effect.supports_color_mode() {
            self.rgb_colors.clone()
        } else {
            Vec::new()
        };
        let keys: Vec<u16> = if self.rgb_selected.is_empty() {
            ZONE_24_KEYCODES.to_vec()
        } else {
            self.rgb_selected.iter().copied().collect()
        };
        let mut layer = SpectrumEffectLayer::new(self.rgb_effect, colors, self.rgb_speed, keys);
        layer.direction = self.rgb_direction;
        layer.clockwise = self.rgb_clockwise;
        layer
    }

    fn save_settings(&mut self) {
        let snapshot = self.settings.clone();
        self.update_settings_on_disk("Action settings saved", move |latest| {
            // Preserve custom_presets & GPU OC offsets modified elsewhere; update Actions fields cleanly.
            latest.automation_enabled = snapshot.automation_enabled;
            latest.persist_refresh_rate = snapshot.persist_refresh_rate;
            latest.ac_refresh_rate_hz = snapshot.ac_refresh_rate_hz;
            latest.battery_refresh_rate_hz = snapshot.battery_refresh_rate_hz;
            latest.sync_quiet_power_saver = snapshot.sync_quiet_power_saver;
            latest.auto_power_mode = snapshot.auto_power_mode;
            latest.ac_power_mode = snapshot.ac_power_mode;
            latest.battery_power_mode = snapshot.battery_power_mode;
            latest.minimize_to_tray = snapshot.minimize_to_tray;
            latest.notify_power_mode = snapshot.notify_power_mode;
            latest.osd_position = snapshot.osd_position;
            latest.osd_duration_ms = snapshot.osd_duration_ms;
            latest.rules = snapshot.rules;
        });
    }

}

impl eframe::App for LltApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.logo_tex.is_none()
            && let Some((rgba, w, h)) = self.logo_rgba.take()
        {
            let img = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            self.logo_tex = Some(ctx.load_texture("llt-logo", img, egui::TextureOptions::LINEAR));
        }

        while let Ok(bundle) = self.init_rx.try_recv() {
            self.display = bundle.display;
            self.mic_muted = bundle.mic_muted;
            if let Some((vol, muted)) = bundle.speaker {
                self.speaker_vol = Some(vol.min(100));
                self.speaker_muted = Some(muted);
            }
            self.daemon_status = bundle.daemon_status;
            self.rgb_status = bundle.rgb_status;
            self.rgb_dev = bundle.rgb_dev;
            if let Some(b) = bundle.rgb_brightness {
                self.rgb_brightness = b;
            }
            if let Some(p) = bundle.rgb_profile {
                self.rgb_profile = p;
            }
            if !bundle.rgb_zones.is_empty() {
                self.rgb_zone_colors = bundle.rgb_zones;
            }
        }

        while let Ok(outcome) = self.action_rx.try_recv() {
            if outcome.clear_wmi_dirty {
                self.wmi_dirty.clear();
            }
            if outcome.reload_settings {
                self.settings = Settings::load(None);
            }
            if let Some(disp) = outcome.display_update {
                self.display = disp;
            }
            if let Some((mic, spk)) = outcome.audio_update {
                self.mic_muted = mic;
                if let Some((vol, muted)) = spk {
                    self.speaker_vol = Some(vol.min(100));
                    self.speaker_muted = Some(muted);
                } else {
                    self.speaker_vol = None;
                    self.speaker_muted = None;
                }
            }
            if let Some(st) = outcome.daemon_status_update {
                self.daemon_status = st;
            }
            if let Some(br) = outcome.rgb_brightness_update {
                self.rgb_brightness = br;
            }
            if let Some(prof) = outcome.rgb_profile_update {
                self.rgb_profile = prof;
            }
            if let Some(zones) = outcome.rgb_zones_update
                && !zones.is_empty()
            {
                self.rgb_zone_colors = zones;
            }
            if outcome.refresh_custom {
                self.refresh_custom_page();
            }
            self.set_status(outcome.msg, outcome.ok);
            self.refresh_telemetry(ctx, false);
        }

        while let Ok(snap) = self.telemetry_rx.try_recv() {
            self.power_mode = snap.power_mode;
            self.power_choices = snap.power_choices;
            if let Some(gm) = snap.gpu_working_mode {
                gm.clone_into(&mut self.gpu_working_mode);
            }
            self.metrics = snap.metrics;
            if self.last_bat_ac.is_some_and(|prev| prev != snap.battery.ac_online) {
                self.min_bat_w = None;
                self.max_bat_w = None;
            }
            self.last_bat_ac = Some(snap.battery.ac_online);
            self.battery = snap.battery;
            self.toggles = snap.toggles;
            self.flip_to_start = snap.flip_to_start;
            if !self.brightness_dragging {
                self.brightness_pct = snap.brightness_pct;
            }
            if self.battery.ac_online {
                self.on_battery_since = None;
            } else if self.on_battery_since.is_none() {
                self.on_battery_since = Some(Instant::now());
            }
            if let Some(w) = self.battery.power_w {
                self.min_bat_w = Some(self.min_bat_w.map_or(w, |m| m.min(w)));
                self.max_bat_w = Some(self.max_bat_w.map_or(w, |m| m.max(w)));
            }
            self.telemetry_polling = false;
        }

        while let Ok((mut info, included_pmon)) = self.gpu_rx.try_recv() {
            if !included_pmon && info.state == GpuState::Active {
                info.process_entries = std::mem::take(&mut self.gpu.process_entries);
            }
            let backoff = if info.state == GpuState::Active
                && info.util_percent.unwrap_or(0) == 0
                && !self.show_dgpu_modal
            {
                Duration::from_secs(15)
            } else {
                Duration::from_millis(2500)
            };
            self.gpu_next_poll = Instant::now() + backoff;
            self.gpu = info;
            self.gpu_polling = false;
        }

        while let Ok(zones) = self.rgb_rx.try_recv() {
            if !zones.is_empty() {
                self.rgb_zone_colors = zones;
            }
            self.rgb_polling = false;
        }

        if !self.has_loaded {
            self.has_loaded = true;
            self.refresh_all(ctx);
        }

        if self.last_poll.elapsed() >= Duration::from_millis(2500) {
            self.refresh_telemetry(ctx, false);
        }
        if self.page == Page::Keyboard && self.last_rgb_poll.elapsed() >= Duration::from_millis(250) {
            self.last_rgb_poll = Instant::now();
            self.poll_rgb_zones_async(ctx);
        }

        let next_wakeup = if self.page == Page::Keyboard && self.rgb_dev.is_some() && self.rgb_brightness > 0 {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(2500)
        };
        ctx.request_repaint_after(next_wakeup);

        // Native KDE Breeze Left Navigation Sidebar (clean, no duplicate status box)
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(184.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_CARD))
                    .inner_margin(egui::Margin::symmetric(10, 12)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(ref tex) = self.logo_tex {
                        ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(24.0)));
                    }
                    ui.label(text_semibold("Legion Toolkit", 13.5, TEXT_PRIMARY));
                });
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);

                ui.spacing_mut().item_spacing.y = 3.0;
                for (p, icon, label) in Page::TOP {
                    if nav_button(ui, icon, label, self.page == p).clicked() {
                        self.page = p;
                        match p {
                            Page::Actions => {
                                self.settings = Settings::load(None);
                                self.autostart = get_autostart_mode(None);
                                self.spawn_async_bundle_refresh(ctx);
                            }
                            Page::Keyboard => self.spawn_async_bundle_refresh(ctx),
                            Page::Custom => self.refresh_custom_page(),
                            _ => {}
                        }
                    }
                }

                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    if nav_button(ui, "info", "About", self.page == Page::About).clicked() {
                        self.page = Page::About;
                    }
                });
            });

        // Subtle Native Bottom Status Bar
        egui::TopBottomPanel::bottom("status_bar")
            .exact_height(26.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_SIDEBAR)
                    .stroke(Stroke::new(1.0_f32, BORDER_CARD))
                    .inner_margin(egui::Margin::symmetric(16, 4)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let st_col = if self.status_ok { TEXT_MUTED } else { COLOR_DANGER };
                    ui.label(RichText::new(&self.status_text).size(11.5).color(st_col));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(format!("v{VERSION}-loq"), 11.0, TEXT_MUTED));
                        ui.label(text_muted("·", 11.0));
                        let d_col = if self.daemon_status == "active" { TEXT_MUTED } else { COLOR_WARN };
                        ui.label(text_mono(format!("daemon: {}", self.daemon_status), 11.0, d_col));
                    });
                });
            });

        // Main Content Canvas
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG_WINDOW).inner_margin(egui::Margin::symmetric(20, 14)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(text_semibold(self.page.title(), 19.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&self.machine.model, 11.5, TEXT_MUTED));
                    });
                });
                ui.add_space(10.0);

                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.page {
                    Page::Dashboard => self.draw_dashboard(ui, ctx),
                    Page::Battery => self.draw_battery(ui, ctx),
                    Page::Actions => self.draw_actions(ui, ctx),
                    Page::Keyboard => self.draw_keyboard(ui, ctx),
                    Page::Custom => self.draw_custom(ui, ctx),
                    Page::About => self.draw_about(ui),
                });
            });

        self.draw_dgpu_modal(ctx);
    }
}

fn run_window(initial_page: Page) -> eframe::Result {
    let decoded = decode_logo();
    let (logo_rgba, win_icon) = match decoded {
        Some((rgba, w, h, _)) => (
            Some((rgba.clone(), w, h)),
            Some(egui::IconData { rgba, width: w, height: h }),
        ),
        None => (None, None),
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("llt-loq")
        .with_title(format!("Lenovo Legion Toolkit {VERSION}-loq"))
        .with_inner_size([1280.0, 860.0])
        .with_min_inner_size([1020.0, 660.0]);
    if let Some(icon) = win_icon {
        viewport = viewport.with_icon(icon);
    }

    let opts = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "llt-loq",
        opts,
        Box::new(move |cc| {
            apply_fluent_theme(&cc.egui_ctx);
            Ok(Box::new(LltApp::new(initial_page, logo_rgba)))
        }),
    )
}


fn main() -> eframe::Result {
    let args: Vec<String> = env::args().collect();
    let window_mode = args.iter().any(|a| a == "--window");
    let minimized = args.iter().any(|a| a == "--minimized");
    let page_arg = args
        .windows(2)
        .find(|w| w[0] == "--page")
        .map(|w| w[1].as_str());

    if window_mode {
        let page = page_arg.and_then(Page::from_arg).unwrap_or(Page::Dashboard);
        return run_window(page);
    }

    tray::run_tray_supervisor(minimized, page_arg);
    Ok(())
}
