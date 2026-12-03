//! Pure Rust egui desktop GUI & KDE system tray for LenovoLegionToolkit-LOQ.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, Layout, RichText, Stroke, TextureHandle, Vec2,
};
use ksni::blocking::TrayMethods;

use llt_loq::VERSION;
use llt_loq::config::{
    AutomationRule, AutostartMode, OsdPosition, RuleTrigger, Settings, get_autostart_mode,
    load_rgb_profile, runtime_user_path, save_rgb_profile, set_autostart_mode,
};
use llt_loq::hardware::{
    BatteryInfo, DisplayInfo, DisplayMode, FanCurvePoint, GPU_OC_CORE_MAX, GPU_OC_CORE_MIN,
    GPU_OC_MEM_MAX, GPU_OC_MEM_MIN, GPU_WORKING_MODES, GpuInfo, GpuOcInfo, GpuState,
    HardwareToggles, MachineInfo, POWER_MODES, SysfsPaths, SystemMetrics, WmiLimit,
    gpu_mode_label, kill_dgpu_processes, power_mode_label, read_battery, read_brightness_percent,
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
    ACCENT, BG_INPUT, BG_SIDEBAR, BG_WINDOW, BORDER_CARD, COLOR_DANGER,
    COLOR_SUCCESS, COLOR_WARN, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY, apply_fluent_theme,
    battery_color, fan_curve_chart, kv_group_row, nav_button, paint_vector_icon, panel_frame,
    power_mode_color, primary_button, progress_bar, rgb_24zone_canvas, row_divider, section_label,
    segmented_bar, setting_row, settings_group, status_indicator, telemetry_kv, text_mono,
    text_muted, text_semibold, thermal_color, toggle_switch,
};

const LOGO_PNG: &[u8] = include_bytes!("../../assets/logo.png");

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

static STOP_SUPERVISOR: AtomicBool = AtomicBool::new(false);
static SUPERVISOR_SIG_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_supervisor_signal(_sig: libc::c_int) {
    STOP_SUPERVISOR.store(true, Ordering::SeqCst);
    let fd = SUPERVISOR_SIG_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = [1u8];
        // SAFETY: writing 1 byte to a non-blocking pipe fd is POSIX async-signal-safe.
        unsafe {
            let _ = libc::write(fd, b.as_ptr().cast(), 1);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SupervisorCmd {
    Show(Option<String>),
    Quit,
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

struct LltTray {
    tx: Sender<SupervisorCmd>,
    icon_argb: Vec<u8>,
    icon_w: i32,
    icon_h: i32,
}

impl LltTray {
    fn show(&self) {
        let _ = self.tx.send(SupervisorCmd::Show(None));
    }

    fn quit(&self) {
        STOP_SUPERVISOR.store(true, Ordering::SeqCst);
        let _ = self.tx.send(SupervisorCmd::Quit);
    }

    fn apply_power(&self, mode: &'static str) {
        thread::spawn(move || {
            let settings = Settings::load(None);
            let (ok, _) = set_power_mode(mode, settings.sync_quiet_power_saver);
            if ok && settings.notify_power_mode {
                trigger_osd(&OsdNotification::new(
                    OsdKind::from_power_mode(mode),
                    power_mode_label(mode),
                    settings.osd_position,
                    settings.osd_duration_ms,
                ));
            }
        });
    }

    fn apply_battery(&self, mode: &'static str, label: &'static str) {
        thread::spawn(move || {
            let settings = Settings::load(None);
            let (ok, _) = set_battery_mode(mode);
            if ok && settings.notify_power_mode {
                trigger_osd(&OsdNotification::new(
                    OsdKind::AcConnected,
                    format!("Battery: {label}"),
                    settings.osd_position,
                    settings.osd_duration_ms,
                ));
            }
        });
    }

    fn apply_hz(&self, hz: u32) {
        thread::spawn(move || {
            let (ok, _) = set_refresh_rate_and_persist(hz, &SysfsPaths::default());
            let settings = Settings::load(None);
            if ok && settings.notify_power_mode {
                trigger_osd(&OsdNotification::new(
                    OsdKind::RefreshRate,
                    format!("{hz} Hz"),
                    settings.osd_position,
                    settings.osd_duration_ms,
                ));
            }
        });
    }
}

impl ksni::Tray for LltTray {
    fn id(&self) -> String {
        "llt-loq".to_owned()
    }

    fn title(&self) -> String {
        "Lenovo Legion Toolkit (LOQ)".to_owned()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon {
            width: self.icon_w,
            height: self.icon_h,
            data: self.icon_argb.clone(),
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.show();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};
        vec![
            StandardItem {
                label: "Open Lenovo Legion Toolkit (LOQ)".to_owned(),
                activate: Box::new(|t: &mut Self| t.show()),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Power: Quiet".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("low-power")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Balance".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("balanced")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Performance".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("performance")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Extreme".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("max-power")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Custom".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("custom")),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Battery: Conservation (80%)".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_battery("conservation", "Conservation")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Battery: Normal".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_battery("normal", "Normal")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Battery: Rapid Charge".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_battery("rapid", "Rapid Charge")),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Refresh Rate: 144 Hz".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_hz(144)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Refresh Rate: 60 Hz".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_hz(60)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".to_owned(),
                activate: Box::new(|t: &mut Self| t.quit()),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn single_instance_socket_path() -> PathBuf {
    runtime_user_path("llt-loq", "sock")
}

fn parse_socket_cmd(raw: &str) -> SupervisorCmd {
    let trimmed = raw.trim();
    if trimmed == "quit" {
        return SupervisorCmd::Quit;
    }
    if let Some(page) = trimmed.strip_prefix("show:")
        && !page.is_empty()
    {
        return SupervisorCmd::Show(Some(page.to_owned()));
    }
    SupervisorCmd::Show(None)
}

fn try_notify_existing_instance(sock: &Path, page: Option<&str>) -> bool {
    if let Ok(mut stream) = UnixStream::connect(sock) {
        let msg = match page {
            Some(p) => format!("show:{p}\n"),
            None => "show\n".to_owned(),
        };
        let _ = stream.write_all(msg.as_bytes());
        return true;
    }
    false
}

fn spawn_single_instance_listener(sock: PathBuf, tx: Sender<SupervisorCmd>) -> bool {
    let _ = fs::remove_file(&sock);
    let Ok(listener) = UnixListener::bind(&sock) else {
        return false;
    };
    let _ = fs::set_permissions(&sock, Permissions::from_mode(0o600));
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let mut buf = [0u8; 64];
            let mut s = conn;
            let n = s.read(&mut buf).unwrap_or(0);
            let cmd = parse_socket_cmd(&String::from_utf8_lossy(&buf[..n]));
            let _ = tx.send(cmd);
        }
    });
    true
}

fn stop_window_child(slot: &mut Option<Child>) {
    let Some(mut child) = slot.take() else {
        return;
    };
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    // SAFETY: sending SIGTERM to our own spawned child PID.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    for _ in 0..20 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_window_child(page: Option<&str>) -> Option<Child> {
    let exe = env::current_exe().ok()?;
    let mut cmd = Command::new(exe);
    cmd.arg("--window");
    if let Some(p) = page {
        cmd.args(["--page", p]);
    }
    cmd.spawn().ok()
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
    min_bat_w: Option<f64>,
    max_bat_w: Option<f64>,
    on_battery_since: Option<Instant>,

    gpu: GpuInfo,
    gpu_rx: Receiver<(GpuInfo, bool)>,
    gpu_tx: Sender<(GpuInfo, bool)>,
    gpu_polling: bool,
    gpu_poll_tick: u32,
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
            min_bat_w: None,
            max_bat_w: None,
            on_battery_since: None,
            gpu: GpuInfo::default(),
            gpu_rx,
            gpu_tx,
            gpu_polling: false,
            gpu_poll_tick: 0,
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
        let (pm, choices) = read_power_mode(&self.paths);
        self.power_mode = pm;
        self.power_choices = choices;
        if let Some(gm) = read_gpu_working_mode(&self.paths) {
            gm.clone_into(&mut self.gpu_working_mode);
        }
        self.metrics = read_system_metrics(&self.paths);
        self.battery = read_battery(&self.paths);
        self.toggles = read_toggles(&self.paths);
        self.flip_to_start = read_flip_to_start(&self.paths);
        if !self.brightness_dragging {
            self.brightness_pct = read_brightness_percent(&self.paths);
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

        if !self.gpu_polling {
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

    fn draw_dashboard(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // 1. Clean 4-column hardware telemetry strip (calm Breeze panels, zero rainbow badges)
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.columns(4, |cols| {
            // CPU
            let cw0 = (cols[0].available_width() - 32.0).max(160.0);
            panel_frame().show(&mut cols[0], |ui| {
                ui.set_width(cw0);
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    ui.label(text_semibold("CPU", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let short_cpu = self
                            .metrics
                            .cpu_model
                            .replace("13th Gen Intel(R) Core(TM) ", "")
                            .replace("Intel(R) Core(TM) ", "");
                        ui.label(text_muted(short_cpu, 10.5));
                    });
                });
                ui.add_space(4.0);
                let cpu_t = self.metrics.cpu_temp_c;
                let cpu_col = cpu_t.map_or(TEXT_MUTED, thermal_color);
                let temp_hero = cpu_t.map_or_else(|| "—".to_owned(), |v| format!("{v:.0}°C"));
                let util_pct = self.metrics.cpu_util_percent.unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.label(text_mono(&temp_hero, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(format!("{util_pct}%"), 11.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, (cpu_t.unwrap_or(0.0) / 100.0) as f32, cpu_col, 3.0);
                ui.add_space(7.0);
                let clk = self.metrics.cpu_clock_ghz.map_or_else(|| "—".to_owned(), |v| format!("{v:.2} GHz"));
                let fan = self.metrics.fan1_rpm.map_or_else(|| "—".to_owned(), |v| format!("{v} RPM"));
                let util_s = self.metrics.cpu_util_percent.map_or_else(|| "—".to_owned(), |v| format!("{v}%"));
                telemetry_kv(ui, "Clock", &clk);
                telemetry_kv(ui, "Fan", &fan);
                telemetry_kv(ui, "Load", &util_s);
            });

            // GPU
            let cw1 = (cols[1].available_width() - 32.0).max(160.0);
            panel_frame().show(&mut cols[1], |ui| {
                ui.set_width(cw1);
                ui.set_min_height(142.0);
                let short_gpu = self.gpu.name.replace("NVIDIA ", "").replace("GeForce ", "").replace(" Laptop GPU", "");
                ui.horizontal(|ui| {
                    ui.label(text_semibold("GPU", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_muted(short_gpu, 10.5));
                    });
                });
                ui.add_space(4.0);
                let (hero_txt, sub_txt, bar_frac, bar_col, util_s, vram_s) = match self.gpu.state {
                    GpuState::Active => {
                        let u = self.gpu.util_percent.unwrap_or(0);
                        let t = self.gpu.temp_c.unwrap_or(0);
                        let tcol = thermal_color(f64::from(t));
                        let pow = self.gpu.power_w.map_or_else(|| "—".to_owned(), |w| format!("{w:.1}W"));
                        let c = self.gpu.clock_mhz.unwrap_or(0);
                        let vs = match (self.gpu.vram_used_mb, self.gpu.vram_total_mb) {
                            (Some(used), Some(tot)) if tot > 0 => {
                                format!("{:.1} / {:.0} GB", f64::from(used) / 1024.0, f64::from(tot) / 1024.0)
                            }
                            _ => "—".to_owned(),
                        };
                        (
                            format!("{t}°C"),
                            format!("{} · {c} MHz · {pow}", self.gpu.pstate),
                            t as f32 / 100.0,
                            tcol,
                            format!("{u}%"),
                            vs,
                        )
                    }
                    GpuState::Sleeping => (
                        "D3cold".to_owned(),
                        "0 W".to_owned(),
                        0.0,
                        COLOR_SUCCESS,
                        "0%".to_owned(),
                        "—".to_owned(),
                    ),
                    GpuState::Unavailable => (
                        "—".to_owned(),
                        "Unavailable".to_owned(),
                        0.0,
                        TEXT_MUTED,
                        "—".to_owned(),
                        "—".to_owned(),
                    ),
                };
                ui.horizontal(|ui| {
                    ui.label(text_mono(&hero_txt, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&sub_txt, 10.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, bar_frac, bar_col, 3.0);
                ui.add_space(7.0);
                telemetry_kv(ui, "Load", &util_s);
                telemetry_kv(ui, "VRAM", &vram_s);
                let gfan = self.metrics.fan2_rpm.map_or_else(|| "—".to_owned(), |v| format!("{v} RPM"));
                telemetry_kv(ui, "Fan", &gfan);
            });

            // Battery & PCH
            let cw2 = (cols[2].available_width() - 32.0).max(160.0);
            let bat_pct = self.battery.percent.unwrap_or(0);
            let bat_col = battery_color(bat_pct, self.battery.ac_online);
            panel_frame().show(&mut cols[2], |ui| {
                ui.set_width(cw2);
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    ui.label(text_semibold("Power", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_muted(if self.battery.ac_online { "AC" } else { "Battery" }, 10.5));
                    });
                });
                ui.add_space(4.0);
                let pct_hero = self.battery.percent.map_or_else(|| "—".to_owned(), |v| format!("{v}%"));
                let watt_s = self.battery.power_w.map_or_else(|| "0.0 W".to_owned(), |w| format!("{w:+.1} W"));
                ui.horizontal(|ui| {
                    ui.label(text_mono(&pct_hero, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&watt_s, 11.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, bat_pct as f32 / 100.0, bat_col, 3.0);
                ui.add_space(7.0);
                let charge_lbl = match self.battery.mode() {
                    "conservation" => "80% Limit",
                    "rapid" => "Rapid Charge",
                    _ => "Normal",
                };
                telemetry_kv(ui, "Status", &self.battery.status);
                telemetry_kv(ui, "Charge", charge_lbl);
                let pch = self.metrics.pch_temp_c.map_or_else(|| "—".to_owned(), |v| format!("{v:.0}°C"));
                telemetry_kv(ui, "PCH", &pch);
            });

            // Memory & Storage
            let cw3 = (cols[3].available_width() - 32.0).max(160.0);
            panel_frame().show(&mut cols[3], |ui| {
                ui.set_width(cw3);
                ui.set_min_height(142.0);
                ui.horizontal(|ui| {
                    ui.label(text_semibold("Memory & Disk", 12.5, TEXT_SECONDARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let tot = self.metrics.ram_total_gb.map_or_else(|| "—".to_owned(), |t| format!("{t:.0} GB"));
                        ui.label(text_muted(tot, 10.5));
                    });
                });
                ui.add_space(4.0);
                let (ram_hero, ram_pct, ram_f) = match (self.metrics.ram_used_gb, self.metrics.ram_total_gb) {
                    (Some(u), Some(t)) if t > 0.0 => (
                        format!("{u:.1} GB"),
                        format!("{:.0}%", (u / t) * 100.0),
                        (u / t) as f32,
                    ),
                    _ => ("—".to_owned(), String::new(), 0.0),
                };
                ui.horizontal(|ui| {
                    ui.label(text_mono(&ram_hero, 22.0, TEXT_PRIMARY));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(text_mono(&ram_pct, 11.5, TEXT_MUTED));
                    });
                });
                ui.add_space(4.0);
                progress_bar(ui, ram_f, if ram_f > 0.85 { COLOR_WARN } else { ACCENT }, 3.0);
                ui.add_space(7.0);
                let rt = self.metrics.ram_temp_c.map_or_else(|| "—".into(), |v| format!("{v:.0}°C"));
                let d1 = self.metrics.disk_temps_c.first().map_or_else(|| "—".into(), |v| format!("{v:.0}°C"));
                let d2 = self.metrics.disk_temps_c.get(1).map_or_else(|| "—".into(), |v| format!("{v:.0}°C"));
                telemetry_kv(ui, "RAM Temp", &rt);
                telemetry_kv(ui, "NVMe 1", &d1);
                telemetry_kv(ui, "NVMe 2", &d2);
            });
        });

        ui.add_space(12.0);

        // 2. Power Mode single-row grouped panel
        let mut next_pm: Option<String> = None;
        let mut open_custom = false;
        let pm_choices = self.power_choices.clone();
        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("gauge"),
                "Power Mode",
                "Hardware thermal profile synced with Fn+Q",
                560.0,
                |ui| {
                    if ui
                        .button("Custom...")
                        .on_hover_text("Configure BIOS power limits and EC fan curve")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        open_custom = true;
                    }
                    ui.add_space(4.0);
                    let opts: Vec<(usize, &str, Option<Color32>)> = pm_choices
                        .iter()
                        .enumerate()
                        .map(|(idx, m)| (idx, power_mode_label(m), Some(power_mode_color(m))))
                        .collect();
                    let cur_idx = pm_choices.iter().position(|m| *m == self.power_mode).unwrap_or(0);
                    if let Some(sel) = segmented_bar(ui, "dash_pm", &opts, cur_idx)
                        && let Some(chosen) = pm_choices.get(sel)
                    {
                        next_pm = Some(chosen.clone());
                    }
                },
            );
        });
        if let Some(m) = next_pm {
            let sync_quiet = self.settings.sync_quiet_power_saver;
            self.run_bg_action(ctx, &format!("Switching to {} mode...", power_mode_label(&m)), move || {
                let (ok, msg) = set_power_mode(&m, sync_quiet);
                ActionOutcome::simple(ok, msg)
            });
        }
        if open_custom {
            self.page = Page::Custom;
            self.refresh_custom_page();
        }

        ui.add_space(12.0);
        let avail_hz = self.available_hz();

        // 3. Clean 2-column native hairline-divided setting groups
        ui.spacing_mut().item_spacing.x = 14.0;
        ui.columns(2, |cols| {
            cols[0].spacing_mut().item_spacing.y = 6.0;
            cols[1].spacing_mut().item_spacing.y = 6.0;

            // Left Column: Battery + Input & Privacy
            section_label(&mut cols[0], "Battery");
            let cur_bat_mode = self.battery.mode();
            let mut next_bat: Option<&'static str> = None;
            let bat_opts = [
                ("conservation", "80% Limit", None),
                ("normal", "Normal", None),
                ("rapid", "Rapid", None),
            ];
            settings_group(&mut cols[0], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("battery"),
                    "Charging Mode",
                    "Conservation caps charge at 80%",
                    220.0,
                    |ui| {
                        if let Some(sel) = segmented_bar(ui, "dash_bat", &bat_opts, cur_bat_mode) {
                            next_bat = Some(sel);
                        }
                    },
                );
            });
            if let Some(b) = next_bat {
                self.run_bg_action(ctx, "Applying battery mode...", move || {
                    let (ok, msg) = set_battery_mode(b);
                    ActionOutcome::simple(ok, msg)
                });
            }

            cols[0].add_space(6.0);
            section_label(&mut cols[0], "Input & Privacy");

            let mut toggle_action: Option<(&'static str, &'static str, bool)> = None;
            let mut fts_action: Option<bool> = None;
            let mut mic_action: Option<bool> = None;
            let toggle_defs = [
                ("fn_lock", "lock", "Fn Lock", "Use F1–F12 media keys without holding Fn", self.toggles.fn_lock),
                ("touchpad", "touchpad", "Touchpad", "Built-in touchpad hardware switch", self.toggles.touchpad),
                ("winkey", "winkey", "Win Key", "Allow Super/Windows key input", self.toggles.winkey),
                ("camera_power", "camera", "Camera Power", "Integrated webcam power switch", self.toggles.camera_power),
            ];
            let flip_val = self.flip_to_start;
            let mic_muted_val = self.mic_muted;

            settings_group(&mut cols[0], |ui, gw| {
                for (idx, (key, icon, title, sub, val_opt)) in toggle_defs.into_iter().enumerate() {
                    if idx > 0 {
                        row_divider(ui, gw);
                    }
                    let mut checked = val_opt.unwrap_or(false);
                    setting_row(ui, gw, Some(icon), title, sub, 50.0, |ui| {
                        ui.add_enabled_ui(val_opt.is_some(), |ui| {
                            if toggle_switch(ui, &mut checked).changed() {
                                toggle_action = Some((key, title, checked));
                            }
                        });
                    });
                }

                if let Some(mut fts) = flip_val {
                    row_divider(ui, gw);
                    setting_row(
                        ui,
                        gw,
                        Some("power"),
                        "Flip to Start",
                        "Power on automatically when opening the lid",
                        50.0,
                        |ui| {
                            if toggle_switch(ui, &mut fts).changed() {
                                fts_action = Some(fts);
                            }
                        },
                    );
                }

                row_divider(ui, gw);
                let mut mic_on = mic_muted_val.is_some_and(|m| !m);
                setting_row(
                    ui,
                    gw,
                    Some("mic"),
                    "Microphone",
                    "Default PipeWire input",
                    50.0,
                    |ui| {
                        ui.add_enabled_ui(mic_muted_val.is_some(), |ui| {
                            if toggle_switch(ui, &mut mic_on).changed() {
                                mic_action = Some(mic_on);
                            }
                        });
                    },
                );
            });

            if let Some((key, title, checked)) = toggle_action {
                self.run_bg_action(ctx, &format!("Updating {title}..."), move || {
                    let (ok, msg) = set_toggle(key, checked);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if let Some(fts) = fts_action {
                self.run_bg_action(ctx, "Updating Flip to Start...", move || {
                    let (ok, msg) = set_flip_to_start(fts);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if let Some(mic_on) = mic_action {
                self.run_bg_action(ctx, "Updating microphone...", move || {
                    let (ok, msg) = set_mic_muted(!mic_on);
                    ActionOutcome {
                        ok,
                        msg,
                        audio_update: Some((read_mic_muted(), read_speaker_state())),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }

            // Right Column: Graphics + Display & Audio
            section_label(&mut cols[1], "Graphics");

            let mut next_gm: Option<&'static str> = None;
            let mut trigger_kill = false;
            let mut trigger_igpu = false;
            let mut trigger_info = false;
            let gpu_active = self.gpu.state == GpuState::Active;
            let (dot_col, dot_txt, gpu_sub) = match self.gpu.state {
                GpuState::Active => {
                    let cnt = self.gpu.process_entries.len();
                    let sub = if cnt == 0 {
                        "Idle (0 active apps)".to_owned()
                    } else {
                        let names: Vec<&str> = self.gpu.process_entries.iter().take(2).map(|p| p.name.as_str()).collect();
                        format!("{cnt} app(s): {}", names.join(", "))
                    };
                    (COLOR_SUCCESS, format!("Active ({})", self.gpu.pstate), sub)
                }
                GpuState::Sleeping => (COLOR_SUCCESS, "D3cold".to_owned(), "Powered off at 0 W".to_owned()),
                GpuState::Unavailable => (TEXT_MUTED, "Unavailable".to_owned(), "nvidia-smi unavailable".to_owned()),
            };
            let cur_gm = self.gpu_working_mode.clone();

            settings_group(&mut cols[1], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("gpu"),
                    "GPU Working Mode",
                    "MUX switch profile (requires reboot)",
                    155.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("dash_gm")
                            .width(146.0)
                            .selected_text(gpu_mode_label(&cur_gm))
                            .show_ui(ui, |ui| {
                                for (k, lbl) in GPU_WORKING_MODES {
                                    if ui.selectable_label(cur_gm == k, lbl).clicked() {
                                        next_gm = Some(k);
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(ui, gw, Some("chip"), "Discrete GPU", &gpu_sub, 250.0, |ui| {
                    ui.menu_button("Deactivate", |ui| {
                        if ui.add_enabled(gpu_active, egui::Button::new("Kill dGPU User Apps")).clicked() {
                            trigger_kill = true;
                            ui.close_menu();
                        }
                        if ui.button("Processes & RTD3 Info...").clicked() {
                            trigger_info = true;
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui.button("Disable dGPU (Hybrid-iGPU Only, Reboot)").clicked() {
                            trigger_igpu = true;
                            ui.close_menu();
                        }
                    });
                    if ui
                        .button("Details")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_info = true;
                    }
                    ui.add_space(4.0);
                    status_indicator(ui, dot_col, &dot_txt);
                });
            });

            if let Some(gm) = next_gm {
                self.run_bg_action(ctx, "Applying GPU working mode...", move || {
                    let (ok, msg) = set_gpu_working_mode(gm);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if trigger_kill {
                let paths = self.paths.clone();
                self.run_bg_action(ctx, "Stopping user apps on dGPU...", move || {
                    let (ok, msg) = kill_dgpu_processes(&paths);
                    ActionOutcome::simple(ok, msg)
                });
            }
            if trigger_igpu {
                self.run_bg_action(ctx, "Switching to Hybrid-iGPU Only...", || {
                    let (ok, msg) = set_gpu_working_mode("hybrid-igpu");
                    ActionOutcome::simple(ok, msg)
                });
            }
            if trigger_info {
                self.show_dgpu_modal = true;
                self.refresh_telemetry(ctx, true);
            }

            cols[1].add_space(6.0);
            section_label(&mut cols[1], "Display & Audio");

            let disp_sub = match self.display.as_ref().and_then(|d| d.current_mode.as_ref().map(|m| (d, m))) {
                Some((d, m)) => format!("{}: {}×{} @ {} Hz", d.output_name, m.width, m.height, m.rounded_hz()),
                None => "Internal panel refresh rate".to_owned(),
            };
            let cur_hz = self
                .display
                .as_ref()
                .and_then(|d| d.current_mode.as_ref())
                .map_or(144, DisplayMode::rounded_hz);
            let cur_res = self
                .display
                .as_ref()
                .and_then(|d| d.current_mode.as_ref())
                .map_or((1920, 1080), |m| (m.width, m.height));
            let res_list = self
                .display
                .as_ref()
                .map(DisplayInfo::unique_resolutions)
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| vec![(1920, 1080), (1600, 900), (1280, 720)]);
            let cur_scale = self.display.as_ref().map_or(1.0, |d| d.scale);

            let mut next_hz: Option<u32> = None;
            let mut next_res: Option<(u32, u32)> = None;
            let mut next_scale: Option<f64> = None;
            let mut br_val = self.brightness_pct;
            let mut apply_br = false;
            let mut dragging_br = false;
            let spk_muted_opt = self.speaker_muted;
            let mut spk_on = spk_muted_opt.is_some_and(|m| !m);
            let mut spk_vol = self.speaker_vol.unwrap_or(50);
            let mut spk_mute_changed = false;
            let mut spk_vol_changed = false;
            let mut dpms_clicked = false;

            settings_group(&mut cols[1], |ui, gw| {
                setting_row(ui, gw, Some("display"), "Refresh Rate", &disp_sub, 165.0, |ui| {
                    if avail_hz.len() <= 3 {
                        let labels: Vec<String> = avail_hz.iter().map(|hz| format!("{hz} Hz")).collect();
                        let opts: Vec<(u32, &str, Option<Color32>)> = avail_hz
                            .iter()
                            .zip(labels.iter())
                            .map(|(&hz, s)| (hz, s.as_str(), None))
                            .collect();
                        if let Some(sel) = segmented_bar(ui, "dash_hz", &opts, cur_hz) {
                            next_hz = Some(sel);
                        }
                    } else {
                        egui::ComboBox::from_id_salt("dash_hz")
                            .width(116.0)
                            .selected_text(format!("{cur_hz} Hz"))
                            .show_ui(ui, |ui| {
                                for &hz in &avail_hz {
                                    if ui.selectable_label(cur_hz == hz, format!("{hz} Hz")).clicked() {
                                        next_hz = Some(hz);
                                    }
                                }
                            });
                    }
                });

                row_divider(ui, gw);
                setting_row(ui, gw, Some("display"), "Resolution & Scale", "KDE Wayland panel mode", 190.0, |ui| {
                    egui::ComboBox::from_id_salt("dash_scale")
                        .width(68.0)
                        .selected_text(format!("{}%", (cur_scale * 100.0).round() as u32))
                        .show_ui(ui, |ui| {
                            for sc in [1.0, 1.25, 1.5, 1.75, 2.0] {
                                if ui.selectable_label((cur_scale - sc).abs() < 0.05, format!("{}%", (sc * 100.0) as u32)).clicked() {
                                    next_scale = Some(sc);
                                }
                            }
                        });
                    egui::ComboBox::from_id_salt("dash_res")
                        .width(104.0)
                        .selected_text(format!("{}x{}", cur_res.0, cur_res.1))
                        .show_ui(ui, |ui| {
                            for &(w, h) in &res_list {
                                if ui.selectable_label(cur_res == (w, h), format!("{w}x{h}")).clicked() {
                                    next_res = Some((w, h));
                                }
                            }
                        });
                });

                if let Some(ref mut br) = br_val {
                    row_divider(ui, gw);
                    setting_row(ui, gw, Some("sun"), "Brightness", "Internal panel backlight", 185.0, |ui| {
                        ui.label(text_mono(format!("{br:>3}%"), 12.0, TEXT_PRIMARY));
                        ui.spacing_mut().slider_width = 120.0;
                        let resp = ui.add(egui::Slider::new(br, 5..=100).show_value(false));
                        dragging_br = resp.dragged();
                        if resp.drag_stopped() || (resp.changed() && !dragging_br) {
                            apply_br = true;
                        }
                    });
                }

                row_divider(ui, gw);
                setting_row(ui, gw, Some("speaker"), "Speaker", "Default PipeWire output", 215.0, |ui| {
                    ui.add_enabled_ui(spk_muted_opt.is_some(), |ui| {
                        if toggle_switch(ui, &mut spk_on).changed() {
                            spk_mute_changed = true;
                        }
                        ui.label(text_mono(format!("{spk_vol:>3}%"), 12.0, TEXT_PRIMARY));
                        ui.spacing_mut().slider_width = 96.0;
                        let resp = ui.add(egui::Slider::new(&mut spk_vol, 0..=100).show_value(false));
                        if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                            spk_vol_changed = true;
                        }
                    });
                });

                row_divider(ui, gw);
                setting_row(ui, gw, Some("power"), "Turn Off Display", "Sleep screen via DPMS", 96.0, |ui| {
                    if ui
                        .button("Turn Off")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        dpms_clicked = true;
                    }
                });
            });

            if let Some(hz) = next_hz {
                self.apply_hz(hz, ctx);
            }
            if let Some((w, h)) = next_res {
                self.run_bg_action(ctx, &format!("Switching resolution to {w}x{h}..."), move || {
                    let (ok, msg) = set_resolution(w, h);
                    ActionOutcome {
                        ok,
                        msg,
                        display_update: Some(read_display_info()),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if let Some(sc) = next_scale {
                self.run_bg_action(ctx, "Applying display scale...", move || {
                    let (ok, msg) = set_display_scale(sc);
                    ActionOutcome {
                        ok,
                        msg,
                        display_update: Some(read_display_info()),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if let Some(br) = br_val {
                self.brightness_dragging = dragging_br;
                self.brightness_pct = Some(br);
                if apply_br {
                    self.run_bg_action(ctx, &format!("Setting brightness to {br}%..."), move || {
                        let (ok, msg) = set_brightness_percent(br);
                        ActionOutcome::simple(ok, msg)
                    });
                }
            }
            if self.speaker_vol.is_some() {
                self.speaker_vol = Some(spk_vol);
            }
            if spk_mute_changed {
                self.run_bg_action(ctx, "Updating speaker mute...", move || {
                    let (ok, msg) = set_speaker_muted(!spk_on);
                    ActionOutcome {
                        ok,
                        msg,
                        audio_update: Some((read_mic_muted(), read_speaker_state())),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if spk_vol_changed {
                self.run_bg_action(ctx, &format!("Setting speaker volume to {spk_vol}%..."), move || {
                    let (ok, msg) = set_speaker_volume(spk_vol);
                    ActionOutcome {
                        ok,
                        msg,
                        audio_update: Some((read_mic_muted(), read_speaker_state())),
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
            if dpms_clicked {
                self.run_bg_action(ctx, "Turning off display...", || {
                    let (ok, msg) = turn_off_screen();
                    ActionOutcome::simple(ok, msg)
                });
            }
        });
    }

    fn draw_battery(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let pct_val = self.battery.percent.unwrap_or(0);
        let bat_col = battery_color(pct_val, self.battery.ac_online);
        let pct = self.battery.percent.map_or_else(|| "—%".to_owned(), |v| format!("{v}%"));
        let rate = self.battery.power_w.map_or_else(|| "0.00 W".into(), |w| format!("{w:+.2} W"));
        let cur_bat_mode = self.battery.mode();
        let mut next_bat: Option<&'static str> = None;

        let summary_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(summary_w);
            ui.horizontal(|ui| {
                ui.label(text_mono(&pct, 34.0, TEXT_PRIMARY));
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.add_space(3.0);
                    let st_lbl = format!(
                        "{} · {}",
                        if self.battery.ac_online { "AC Connected" } else { "On Battery" },
                        self.battery.status
                    );
                    status_indicator(ui, bat_col, &st_lbl);
                    ui.label(text_mono(format!("Rate: {rate}"), 12.0, TEXT_MUTED));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let bat_opts = [
                        ("conservation", "Conservation (80%)", None),
                        ("normal", "Normal", None),
                        ("rapid", "Rapid Charge", None),
                    ];
                    if let Some(sel) = segmented_bar(ui, "bat_mode", &bat_opts, cur_bat_mode) {
                        next_bat = Some(sel);
                    }
                });
            });
            ui.add_space(8.0);
            progress_bar(ui, pct_val as f32 / 100.0, bat_col, 6.0);
        });
        if let Some(b) = next_bat {
            self.run_bg_action(ctx, "Applying battery mode...", move || {
                let (ok, msg) = set_battery_mode(b);
                ActionOutcome::simple(ok, msg)
            });
        }

        ui.add_space(14.0);
        section_label(ui, "Details");
        ui.add_space(4.0);

        let minmax = match (self.min_bat_w, self.max_bat_w) {
            (Some(mn), Some(mx)) => format!("{mn:+.2} W / {mx:+.2} W"),
            _ => "0.00 W / 0.00 W".to_owned(),
        };
        let cur_wh = self.battery.energy_now_wh.map_or_else(|| "—".into(), |v| format!("{v:.2} Wh"));
        let full_wh = self.battery.energy_full_wh.map_or_else(|| "—".into(), |v| format!("{v:.2} Wh"));
        let design = match (self.battery.energy_design_wh, self.battery.health_percent) {
            (Some(d), Some(h)) => format!("{d:.2} Wh ({h:.1}%)"),
            _ => "—".to_owned(),
        };
        let cycles = match (self.battery.cycle_count, self.battery.voltage_v) {
            (Some(c), Some(v)) => format!("{c} cycles · {v:.2} V"),
            _ => "—".to_owned(),
        };
        let on_bat = match self.on_battery_since {
            Some(since) => {
                let mins = since.elapsed().as_secs() / 60;
                format!("{}h {}m", mins / 60, mins % 60)
            }
            None => "On AC Power".to_owned(),
        };
        let mode_lbl = match cur_bat_mode {
            "conservation" => "Conservation (80% cap)",
            "rapid" => "Rapid Charge",
            _ => "Normal (100%)",
        };

        ui.spacing_mut().item_spacing.x = 14.0;
        ui.columns(2, |cols| {
            settings_group(&mut cols[0], |ui, gw| {
                kv_group_row(ui, gw, "Charge / Discharge Rate", "Live battery power flow", &rate);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Current Capacity", "Remaining energy stored", &cur_wh);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Design Capacity & Health", "Factory rating and health", &design);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "On Battery Duration", "Elapsed since AC unplugged", &on_bat);
            });
            settings_group(&mut cols[1], |ui, gw| {
                kv_group_row(ui, gw, "Session Min / Max Rate", "Observed power range", &minmax);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Full Charge Capacity", "Measured full pack capacity", &full_wh);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Cycle Count & Voltage", "Total cycles and pack voltage", &cycles);
                row_divider(ui, gw);
                kv_group_row(ui, gw, "Charging Mode", "Hardware EC battery profile", mode_lbl);
            });
        });
    }

    fn draw_actions(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut dirty = false;
        let mut restart_daemon = false;

        let daemon_active = self.daemon_status == "active";
        let daemon_col = if daemon_active { COLOR_SUCCESS } else { COLOR_WARN };
        let daemon_str = format!("Daemon: {}", self.daemon_status);

        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("actions"),
                "Automation",
                "Run AC/battery, refresh rate, and custom rules via llt-loq-daemon",
                320.0,
                |ui| {
                    if toggle_switch(ui, &mut self.settings.automation_enabled).changed() {
                        dirty = true;
                    }
                    ui.add_space(6.0);
                    if ui
                        .button("Restart Daemon")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        restart_daemon = true;
                    }
                    ui.add_space(6.0);
                    status_indicator(ui, daemon_col, &daemon_str);
                },
            );
        });
        if restart_daemon {
            self.run_bg_action(ctx, "Restarting daemon...", || {
                let (ok, msg) = match Command::new("systemctl")
                    .args(["--user", "restart", "llt-loq-daemon.service"])
                    .output()
                {
                    Ok(o) if o.status.success() => (true, "Daemon restarted".to_owned()),
                    Ok(o) => (false, String::from_utf8_lossy(&o.stderr).trim().to_owned()),
                    Err(e) => (false, e.to_string()),
                };
                ActionOutcome {
                    ok,
                    msg,
                    daemon_status_update: Some(query_daemon_status()),
                    ..ActionOutcome::simple(ok, String::new())
                }
            });
        }

        ui.add_space(12.0);
        section_label(ui, "Quick Presets");
        ui.add_space(4.0);

        let mut quick: Option<&'static str> = None;
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.columns(3, |cols| {
            let presets: [(&'static str, &str, &str, &str); 3] = [
                ("battery_saver", "battery", "Battery Saver", "Quiet · 60 Hz · RGB Off"),
                ("balanced", "gauge", "Balanced Daily", "Balance · 144 Hz"),
                ("gaming", "actions", "Gaming Mode", "Performance · 144 Hz · WinLock"),
            ];
            for (idx, (key, icon, title, tags)) in presets.into_iter().enumerate() {
                let cw = (cols[idx].available_width() - 32.0).max(160.0);
                panel_frame().show(&mut cols[idx], |ui| {
                    ui.set_width(cw);
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(17.0), egui::Sense::hover());
                        paint_vector_icon(ui.painter(), r, icon, TEXT_SECONDARY);
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.5;
                            ui.label(text_semibold(title, 13.0, TEXT_PRIMARY));
                            ui.label(text_muted(tags, 11.0));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button("Apply")
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                quick = Some(key);
                            }
                        });
                    });
                });
            }
        });
        if let Some(q) = quick {
            self.run_quick_action(q, ctx);
        }

        ui.add_space(14.0);
        let avail_hz = self.available_hz();
        let pm_choices = self.power_choices.clone();
        let cur_auto = self.autostart;
        let mut next_auto: Option<AutostartMode> = None;
        let cur_pm = self.power_mode.clone();

        ui.spacing_mut().item_spacing.x = 14.0;
        ui.columns(2, |cols| {
            cols[0].spacing_mut().item_spacing.y = 6.0;
            cols[1].spacing_mut().item_spacing.y = 6.0;

            section_label(&mut cols[0], "Power & Display");
            settings_group(&mut cols[0], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("battery"),
                    "AC Connected",
                    "Target Hz and power mode on charger",
                    205.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("act_ac_pm")
                            .width(106.0)
                            .selected_text(power_mode_label(&self.settings.ac_power_mode))
                            .show_ui(ui, |ui| {
                                for m in &pm_choices {
                                    if ui.selectable_label(self.settings.ac_power_mode == *m, power_mode_label(m)).clicked() {
                                        self.settings.ac_power_mode.clone_from(m);
                                        dirty = true;
                                    }
                                }
                            });
                        egui::ComboBox::from_id_salt("act_ac_hz")
                            .width(72.0)
                            .selected_text(format!("{} Hz", self.settings.ac_refresh_rate_hz))
                            .show_ui(ui, |ui| {
                                for &hz in &avail_hz {
                                    if ui.selectable_label(self.settings.ac_refresh_rate_hz == hz, format!("{hz} Hz")).clicked() {
                                        self.settings.ac_refresh_rate_hz = hz;
                                        dirty = true;
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("battery"),
                    "On Battery",
                    "Target Hz and power mode when unplugged",
                    205.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("act_bat_pm")
                            .width(106.0)
                            .selected_text(power_mode_label(&self.settings.battery_power_mode))
                            .show_ui(ui, |ui| {
                                for m in &pm_choices {
                                    if ui.selectable_label(self.settings.battery_power_mode == *m, power_mode_label(m)).clicked() {
                                        self.settings.battery_power_mode.clone_from(m);
                                        dirty = true;
                                    }
                                }
                            });
                        egui::ComboBox::from_id_salt("act_bat_hz")
                            .width(72.0)
                            .selected_text(format!("{} Hz", self.settings.battery_refresh_rate_hz))
                            .show_ui(ui, |ui| {
                                for &hz in &avail_hz {
                                    if ui.selectable_label(self.settings.battery_refresh_rate_hz == hz, format!("{hz} Hz")).clicked() {
                                        self.settings.battery_refresh_rate_hz = hz;
                                        dirty = true;
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("display"),
                    "Persistent Refresh Rate",
                    "Re-apply saved Hz after login and sleep/wake",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.persist_refresh_rate).changed() {
                            dirty = true;
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("gauge"),
                    "Auto-Switch Power Mode",
                    "Apply AC/Battery power profile on plug/unplug",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.auto_power_mode).changed() {
                            dirty = true;
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("sliders"),
                    "Quiet Power Saver Sync",
                    "Sync Fedora tuned-ppd to power-saver on Quiet",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.sync_quiet_power_saver).changed() {
                            dirty = true;
                        }
                    },
                );
            });

            section_label(&mut cols[1], "Application & OSD");
            settings_group(&mut cols[1], |ui, gw| {
                setting_row(
                    ui,
                    gw,
                    Some("home"),
                    "Run at Startup",
                    "Autostart on KDE login (~/.config/autostart)",
                    178.0,
                    |ui| {
                        egui::ComboBox::from_id_salt("act_autorun")
                            .width(170.0)
                            .selected_text(cur_auto.label())
                            .show_ui(ui, |ui| {
                                for mode in AutostartMode::ALL {
                                    if ui.selectable_label(cur_auto == mode, mode.label()).clicked() {
                                        next_auto = Some(mode);
                                    }
                                }
                            });
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("home"),
                    "Minimize on Close",
                    "Keep tray icon running when closing window",
                    50.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.minimize_to_tray).changed() {
                            dirty = true;
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("info"),
                    "On-Screen Notifications",
                    "Wayland overlay for Fn+Q, AC, Hz, and toggles",
                    112.0,
                    |ui| {
                        if toggle_switch(ui, &mut self.settings.notify_power_mode).changed() {
                            dirty = true;
                        }
                        if ui
                            .button("Test")
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            trigger_osd(&OsdNotification::new(
                                OsdKind::from_power_mode(&cur_pm),
                                power_mode_label(&cur_pm),
                                self.settings.osd_position,
                                self.settings.osd_duration_ms,
                            ));
                        }
                    },
                );
                row_divider(ui, gw);
                setting_row(
                    ui,
                    gw,
                    Some("display"),
                    "OSD Position & Duration",
                    "Overlay placement and visibility time",
                    198.0,
                    |ui| {
                        let dur_lbl = match self.settings.osd_duration_ms {
                            0..=1500 => "1.2s",
                            1501..=2600 => "2.0s",
                            _ => "3.5s",
                        };
                        egui::ComboBox::from_id_salt("osd_dur")
                            .width(62.0)
                            .selected_text(dur_lbl)
                            .show_ui(ui, |ui| {
                                for (ms, lbl) in [(1200u32, "1.2s"), (2000, "2.0s"), (3500, "3.5s")] {
                                    if ui.selectable_label(self.settings.osd_duration_ms == ms, lbl).clicked() {
                                        self.settings.osd_duration_ms = ms;
                                        dirty = true;
                                    }
                                }
                            });
                        egui::ComboBox::from_id_salt("osd_pos")
                            .width(118.0)
                            .selected_text(self.settings.osd_position.label())
                            .show_ui(ui, |ui| {
                                for pos in OsdPosition::ALL {
                                    if ui.selectable_label(self.settings.osd_position == pos, pos.label()).clicked() {
                                        self.settings.osd_position = pos;
                                        dirty = true;
                                    }
                                }
                            });
                    },
                );
            });
        });

        if let Some(m) = next_auto {
            match set_autostart_mode(m, None, None, None) {
                Ok(msg) => {
                    self.autostart = m;
                    self.set_status(msg, true);
                }
                Err(e) => self.set_status(e, false),
            }
        }

        ui.add_space(14.0);
        section_label(ui, "Custom Rules");
        ui.add_space(4.0);

        let rules_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(rules_w);
            let trig_labels = [
                "Process Running",
                "Wi-Fi Connected",
                "On AC Power",
                "On Battery",
                "Time Window",
                "Battery <= %",
                "External Display",
                "Lid Closed",
            ];
            let tri_labels = ["—", "On", "Off"];

            // Row 1: Trigger
            ui.horizontal_wrapped(|ui| {
                ui.label(text_semibold("When:", 12.0, TEXT_SECONDARY));
                ui.add(egui::TextEdit::singleline(&mut self.rule_name).desired_width(135.0).hint_text("Rule name"));
                egui::ComboBox::from_id_salt("rule_trig_kind")
                    .width(134.0)
                    .selected_text(trig_labels[self.rule_trigger_kind.min(7) as usize])
                    .show_ui(ui, |ui| {
                        for (i, lbl) in trig_labels.iter().enumerate() {
                            ui.selectable_value(&mut self.rule_trigger_kind, i as u8, *lbl);
                        }
                    });
                match self.rule_trigger_kind {
                    0 => {
                        ui.add(egui::TextEdit::singleline(&mut self.rule_trigger_val).desired_width(155.0).hint_text("e.g. Cyberpunk2077.exe"));
                    }
                    1 => {
                        ui.add(egui::TextEdit::singleline(&mut self.rule_trigger_val).desired_width(145.0).hint_text("Wi-Fi SSID"));
                    }
                    4 => {
                        ui.add(egui::TextEdit::singleline(&mut self.rule_start_hhmm).desired_width(56.0).hint_text("22:00"));
                        ui.label(text_muted("to", 11.5));
                        ui.add(egui::TextEdit::singleline(&mut self.rule_end_hhmm).desired_width(56.0).hint_text("06:00"));
                    }
                    5 => {
                        ui.add(egui::DragValue::new(&mut self.rule_bat_thresh).range(5..=95).suffix("%"));
                    }
                    _ => {}
                }
                ui.checkbox(&mut self.rule_revert, "Revert on exit");
            });

            ui.add_space(6.0);

            // Row 2: Actions + Add
            ui.horizontal_wrapped(|ui| {
                ui.label(text_semibold("Then:", 12.0, TEXT_SECONDARY));
                egui::ComboBox::from_id_salt("rule_pm")
                    .width(96.0)
                    .selected_text(if self.rule_power.is_empty() { "Power: —" } else { power_mode_label(&self.rule_power) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_power, String::new(), "Power: —");
                        for m in &pm_choices {
                            ui.selectable_value(&mut self.rule_power, m.clone(), power_mode_label(m));
                        }
                    });
                egui::ComboBox::from_id_salt("rule_hz")
                    .width(72.0)
                    .selected_text(if self.rule_hz == 0 { "Hz: —".to_owned() } else { format!("{} Hz", self.rule_hz) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_hz, 0, "Hz: —");
                        for &hz in &avail_hz {
                            ui.selectable_value(&mut self.rule_hz, hz, format!("{hz} Hz"));
                        }
                    });
                ui.label(text_muted("Bright:", 11.5));
                ui.add(egui::DragValue::new(&mut self.rule_bright).range(-1..=100).custom_formatter(|v, _| {
                    if v < 0.0 { "—".to_owned() } else { format!("{}%", v as i32) }
                }));
                ui.label(text_muted("RGB:", 11.5));
                ui.add(egui::DragValue::new(&mut self.rule_rgb).range(-1..=9).custom_formatter(|v, _| {
                    if v < 0.0 { "—".to_owned() } else { format!("{}", v as i32) }
                }));
                egui::ComboBox::from_id_salt("rule_rgb_prof")
                    .width(80.0)
                    .selected_text(if self.rule_rgb_prof == 0 { "RGB P: —".to_owned() } else { format!("RGB P{}", self.rule_rgb_prof) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_rgb_prof, 0, "RGB P: —");
                        for p in 1..=6u8 {
                            ui.selectable_value(&mut self.rule_rgb_prof, p, format!("Profile {p}"));
                        }
                    });
                egui::ComboBox::from_id_salt("rule_bat_mode")
                    .width(90.0)
                    .selected_text(match self.rule_bat_mode.as_str() {
                        "conservation" => "Bat: 80%",
                        "normal" => "Bat: Norm",
                        "rapid" => "Bat: Rapid",
                        _ => "Bat: —",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_bat_mode, String::new(), "Bat: —");
                        ui.selectable_value(&mut self.rule_bat_mode, "conservation".to_owned(), "Conservation");
                        ui.selectable_value(&mut self.rule_bat_mode, "normal".to_owned(), "Normal");
                        ui.selectable_value(&mut self.rule_bat_mode, "rapid".to_owned(), "Rapid Charge");
                    });
                egui::ComboBox::from_id_salt("rule_mf")
                    .width(82.0)
                    .selected_text(format!("MaxFan: {}", tri_labels[self.rule_max_fan.min(2) as usize]))
                    .show_ui(ui, |ui| {
                        for (i, l) in tri_labels.iter().enumerate() {
                            ui.selectable_value(&mut self.rule_max_fan, i as u8, format!("MaxFan: {l}"));
                        }
                    });
                egui::ComboBox::from_id_salt("rule_mic")
                    .width(76.0)
                    .selected_text(match self.rule_mic_mute { 1 => "Mic: Mute", 2 => "Mic: On", _ => "Mic: —" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_mic_mute, 0, "Mic: —");
                        ui.selectable_value(&mut self.rule_mic_mute, 1, "Mic: Mute");
                        ui.selectable_value(&mut self.rule_mic_mute, 2, "Mic: On");
                    });
                egui::ComboBox::from_id_salt("rule_spk")
                    .width(78.0)
                    .selected_text(match self.rule_spk_mute { 1 => "Spk: Mute", 2 => "Spk: On", _ => "Spk: —" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.rule_spk_mute, 0, "Spk: —");
                        ui.selectable_value(&mut self.rule_spk_mute, 1, "Spk: Mute");
                        ui.selectable_value(&mut self.rule_spk_mute, 2, "Spk: On");
                    });

                if ui
                    .add(primary_button("Add Rule"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    let parse_hhmm = |s: &str| -> Option<u16> {
                        let (h, m) = s.trim().split_once(':')?;
                        let hh: u16 = h.parse().ok()?;
                        let mm: u16 = m.parse().ok()?;
                        (hh <= 23 && mm <= 59).then_some(hh * 100 + mm)
                    };
                    let trigger_res: Result<RuleTrigger, &str> = match self.rule_trigger_kind {
                        0 => {
                            let v = self.rule_trigger_val.trim();
                            if v.is_empty() { Err("Enter a process name") } else { Ok(RuleTrigger::ProcessRunning(v.to_owned())) }
                        }
                        1 => {
                            let v = self.rule_trigger_val.trim();
                            if v.is_empty() { Err("Enter a Wi-Fi SSID") } else { Ok(RuleTrigger::WifiConnected(v.to_owned())) }
                        }
                        2 => Ok(RuleTrigger::OnAc),
                        3 => Ok(RuleTrigger::OnBattery),
                        4 => match (parse_hhmm(&self.rule_start_hhmm), parse_hhmm(&self.rule_end_hhmm)) {
                            (Some(s), Some(e)) => Ok(RuleTrigger::TimeWindow { start_hhmm: s, end_hhmm: e }),
                            _ => Err("Use HH:MM time format (e.g. 22:00)"),
                        },
                        5 => Ok(RuleTrigger::BatteryBelow(self.rule_bat_thresh)),
                        6 => Ok(RuleTrigger::ExternalDisplayConnected),
                        _ => Ok(RuleTrigger::LidClosed),
                    };
                    let has_action = !self.rule_power.is_empty()
                        || self.rule_hz > 0
                        || self.rule_bright >= 0
                        || self.rule_rgb >= 0
                        || self.rule_rgb_prof > 0
                        || !self.rule_bat_mode.is_empty()
                        || self.rule_max_fan > 0
                        || self.rule_mic_mute > 0
                        || self.rule_spk_mute > 0;
                    match trigger_res {
                        Err(err) => self.set_status(err, false),
                        Ok(_) if !has_action => self.set_status("Pick at least one action", false),
                        Ok(trigger) => {
                            let name = if self.rule_name.trim().is_empty() {
                                trigger.label()
                            } else {
                                self.rule_name.trim().to_owned()
                            };
                            self.settings.rules.push(AutomationRule {
                                name,
                                enabled: true,
                                trigger,
                                power_mode: (!self.rule_power.is_empty()).then(|| self.rule_power.clone()),
                                refresh_rate_hz: (self.rule_hz > 0).then_some(self.rule_hz),
                                brightness_pct: (self.rule_bright >= 0).then_some(self.rule_bright as u8),
                                rgb_brightness: (self.rule_rgb >= 0).then_some(self.rule_rgb as u8),
                                rgb_profile: (self.rule_rgb_prof > 0).then_some(self.rule_rgb_prof),
                                battery_mode: (!self.rule_bat_mode.is_empty()).then(|| self.rule_bat_mode.clone()),
                                max_fan: match self.rule_max_fan { 1 => Some(true), 2 => Some(false), _ => None },
                                mic_muted: match self.rule_mic_mute { 1 => Some(true), 2 => Some(false), _ => None },
                                speaker_muted: match self.rule_spk_mute { 1 => Some(true), 2 => Some(false), _ => None },
                                revert_on_exit: self.rule_revert,
                            });
                            self.rule_name.clear();
                            self.rule_trigger_val.clear();
                            dirty = true;
                        }
                    }
                }
            });

            if !self.settings.rules.is_empty() {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                let mut remove_idx: Option<usize> = None;
                for (i, rule) in self.settings.rules.iter_mut().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    ui.horizontal_wrapped(|ui| {
                        if toggle_switch(ui, &mut rule.enabled).changed() {
                            dirty = true;
                        }
                        ui.label(text_semibold(&rule.name, 12.5, TEXT_PRIMARY));
                        ui.label(text_mono(format!("[{}]", rule.trigger.label()), 11.5, ACCENT));
                        let mut acts = Vec::new();
                        if let Some(ref pm) = rule.power_mode {
                            acts.push(format!("Power={}", power_mode_label(pm)));
                        }
                        if let Some(hz) = rule.refresh_rate_hz {
                            acts.push(format!("{hz}Hz"));
                        }
                        if let Some(br) = rule.brightness_pct {
                            acts.push(format!("Bright={br}%"));
                        }
                        if let Some(rgb) = rule.rgb_brightness {
                            acts.push(format!("RGB={rgb}"));
                        }
                        if let Some(p) = rule.rgb_profile {
                            acts.push(format!("RGB P{p}"));
                        }
                        if let Some(ref bm) = rule.battery_mode {
                            acts.push(format!("Bat={bm}"));
                        }
                        if let Some(mf) = rule.max_fan {
                            acts.push(format!("MaxFan={}", if mf { "On" } else { "Off" }));
                        }
                        if let Some(mm) = rule.mic_muted {
                            acts.push(format!("Mic={}", if mm { "Mute" } else { "On" }));
                        }
                        if let Some(sm) = rule.speaker_muted {
                            acts.push(format!("Spk={}", if sm { "Mute" } else { "On" }));
                        }
                        if rule.revert_on_exit {
                            acts.push("Auto-revert".to_owned());
                        }
                        ui.label(text_muted(acts.join(" · "), 11.5));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button("Delete")
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                remove_idx = Some(i);
                            }
                        });
                    });
                }
                if let Some(i) = remove_idx {
                    self.settings.rules.remove(i);
                    dirty = true;
                }
            }
        });

        if dirty {
            self.save_settings();
        }
    }

    fn draw_keyboard(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut apply_bright = false;
        let mut trigger_rgb_off = false;
        let mut next_profile: Option<u8> = None;
        let cur_prof = self.rgb_profile;

        // Unified Brightness + Hardware Profile grouped panel
        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("sun"),
                "Brightness",
                "Spectrum backlight intensity (0 = Off, 9 = Max)",
                240.0,
                |ui| {
                    if ui
                        .button("Off")
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_rgb_off = true;
                    }
                    ui.label(text_mono(format!("{}/9", self.rgb_brightness), 12.0, TEXT_PRIMARY));
                    ui.spacing_mut().slider_width = 130.0;
                    let resp = ui.add(egui::Slider::new(&mut self.rgb_brightness, 0..=9).show_value(false));
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        apply_bright = true;
                    }
                },
            );
            row_divider(ui, gw);
            setting_row(
                ui,
                gw,
                Some("keyboard"),
                "Hardware Profile",
                "On-board memory slots (Fn+Space)",
                360.0,
                |ui| {
                    let prof_opts = [
                        (1u8, "1", None),
                        (2, "2", None),
                        (3, "3", None),
                        (4, "4", None),
                        (5, "5", None),
                        (6, "6", None),
                    ];
                    if let Some(sel) = segmented_bar(ui, "kb_prof", &prof_opts, cur_prof) {
                        next_profile = Some(sel);
                    }
                },
            );
        });

        if apply_bright {
            if let Some(dev) = self.rgb_dev.clone() {
                let level = self.rgb_brightness;
                self.run_bg_action(ctx, &format!("Setting RGB brightness to {level}..."), move || match set_brightness(&dev, level) {
                    Ok(()) => ActionOutcome {
                        ok: true,
                        msg: format!("RGB brightness set to {level}"),
                        rgb_brightness_update: Some(level),
                        rgb_zones_update: get_zone_states(&dev).ok(),
                        ..ActionOutcome::simple(true, String::new())
                    },
                    Err(e) => ActionOutcome::simple(false, e),
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }
        if let Some(p) = next_profile {
            if let Some(dev) = self.rgb_dev.clone() {
                self.run_bg_action(ctx, &format!("Switching RGB profile to {p}..."), move || match set_profile(&dev, p) {
                    Ok(()) => ActionOutcome {
                        ok: true,
                        msg: format!("RGB profile switched to {p}"),
                        rgb_profile_update: Some(p),
                        rgb_zones_update: get_zone_states(&dev).ok(),
                        ..ActionOutcome::simple(true, String::new())
                    },
                    Err(e) => ActionOutcome::simple(false, e),
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }

        ui.add_space(12.0);

        // 24-Zone Keyboard Panel
        let mut trigger_reset = false;
        let deck_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(deck_w);
            ui.horizontal(|ui| {
                ui.label(text_semibold("24-Zone Layout", 13.0, TEXT_PRIMARY));
                ui.label(text_muted("Click or drag to select zones", 11.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let hid_col = if self.rgb_dev.is_some() { COLOR_SUCCESS } else { COLOR_WARN };
                    status_indicator(ui, hid_col, &self.rgb_status);
                    ui.add_space(8.0);
                    ui.label(text_mono(format!("{}/24 selected", self.rgb_selected.len()), 11.5, TEXT_MUTED));
                });
            });
            ui.add_space(8.0);
            ui.horizontal_top(|ui| {
                let canvas_w = (deck_w - 122.0).max(260.0);
                ui.allocate_ui(Vec2::new(canvas_w, 210.0), |ui| {
                    rgb_24zone_canvas(ui, &self.rgb_zone_colors, &mut self.rgb_selected, &mut self.rgb_drag_state);
                });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if ui
                        .add_sized([110.0, 28.0], egui::Button::new("Select All"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.rgb_selected = ZONE_24_KEYCODES.into_iter().collect();
                    }
                    if ui
                        .add_sized([110.0, 28.0], egui::Button::new("Clear"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.rgb_selected.clear();
                    }
                    if ui
                        .add_sized([110.0, 28.0], egui::Button::new("Reset Default"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_reset = true;
                    }
                });
            });
        });
        if trigger_reset {
            if let Some(dev) = self.rgb_dev.clone() {
                let prof = self.rgb_profile;
                self.run_bg_action(ctx, &format!("Resetting RGB profile {prof}..."), move || {
                    match reset_profile_default(&dev, prof) {
                        Ok(()) => ActionOutcome {
                            ok: true,
                            msg: format!("Reset RGB profile {prof} to default"),
                            rgb_zones_update: get_zone_states(&dev).ok(),
                            ..ActionOutcome::simple(true, String::new())
                        },
                        Err(e) => ActionOutcome::simple(false, e),
                    }
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }

        ui.add_space(12.0);
        let mut trigger_apply_single = false;
        let mut trigger_apply_stack = false;
        let mut trigger_load_json = false;
        let kb_card_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(kb_card_w);
            ui.horizontal_wrapped(|ui| {
                ui.label(text_muted("Effect:", 12.0));
                egui::ComboBox::from_id_salt("rgb_eff")
                    .width(142.0)
                    .selected_text(self.rgb_effect.label())
                    .show_ui(ui, |ui| {
                        for eff in SpectrumEffectType::ALL {
                            ui.selectable_value(&mut self.rgb_effect, eff, eff.label());
                        }
                    });
                ui.label(text_muted("Speed:", 12.0));
                ui.add(egui::DragValue::new(&mut self.rgb_speed).range(1..=3));

                if matches!(self.rgb_effect, SpectrumEffectType::RainbowWave | SpectrumEffectType::ColorWave) {
                    let dir_lbl = DIRECTIONS
                        .iter()
                        .find_map(|(k, l)| (*k == self.rgb_direction).then_some(*l))
                        .unwrap_or("Left to Right");
                    egui::ComboBox::from_id_salt("rgb_dir")
                        .width(112.0)
                        .selected_text(dir_lbl)
                        .show_ui(ui, |ui| {
                            for (k, l) in DIRECTIONS {
                                ui.selectable_value(&mut self.rgb_direction, k, l);
                            }
                        });
                } else if self.rgb_effect == SpectrumEffectType::SpiralRainbow {
                    let cw_lbl = CLOCKWISE_MODES
                        .iter()
                        .find_map(|(k, l)| (*k == self.rgb_clockwise).then_some(*l))
                        .unwrap_or("Clockwise");
                    egui::ComboBox::from_id_salt("rgb_cw")
                        .width(116.0)
                        .selected_text(cw_lbl)
                        .show_ui(ui, |ui| {
                            for (k, l) in CLOCKWISE_MODES {
                                ui.selectable_value(&mut self.rgb_clockwise, k, l);
                            }
                        });
                }

                ui.label(text_muted("Colors:", 12.0));
                for col in &mut self.rgb_colors {
                    ui.color_edit_button_srgb(col);
                }
                if ui.button("+").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if self.rgb_colors.len() < 4 {
                        let defaults = [[61, 174, 233], [218, 68, 83], [39, 174, 96], [155, 89, 182]];
                        self.rgb_colors.push(defaults[self.rgb_colors.len() % defaults.len()]);
                    } else {
                        self.set_status("Maximum 4 colors per effect", false);
                    }
                }
                if ui.button("-").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && self.rgb_colors.len() > 1 {
                    self.rgb_colors.pop();
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(primary_button("Apply Effect"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        trigger_apply_single = true;
                    }
                });
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(text_muted("Swatches:", 11.5));
                let swatches: [(&str, [u8; 3]); 8] = [
                    ("Breeze Blue", [61, 174, 233]),
                    ("Royal Blue", [41, 128, 185]),
                    ("Red", [218, 68, 83]),
                    ("Green", [39, 174, 96]),
                    ("Purple", [155, 89, 182]),
                    ("Amber", [246, 116, 0]),
                    ("Warm White", [255, 224, 185]),
                    ("Pure White", [245, 248, 255]),
                ];
                for (name, rgb) in swatches {
                    let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                    let resp = resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand);
                    let c = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    let stroke = if resp.hovered() {
                        Stroke::new(1.5_f32, TEXT_PRIMARY)
                    } else {
                        Stroke::new(1.0_f32, BORDER_CARD)
                    };
                    ui.painter().rect(r, CornerRadius::same(3), c, stroke, egui::StrokeKind::Inside);
                    if resp.clicked() {
                        if let Some(first) = self.rgb_colors.first_mut() {
                            *first = rgb;
                        } else {
                            self.rgb_colors.push(rgb);
                        }
                    }
                }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);

            ui.horizontal_wrapped(|ui| {
                if ui.button("Add Layer").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    if self.rgb_layers.len() < 6 {
                        let layer = self.current_rgb_layer();
                        let label = format!("{} ({}z)", layer.effect_type.label(), layer.keycodes.len());
                        self.rgb_layers.push(layer);
                        self.set_status(format!("Added layer {}: {label}", self.rgb_layers.len()), true);
                    } else {
                        self.set_status("Maximum 6 layers per stack", false);
                    }
                }
                if ui.button("Apply Stack").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    trigger_apply_stack = true;
                }
                if ui.button("Clear Layers").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.rgb_layers.clear();
                    self.set_status("Cleared RGB layers", true);
                }
                if ui.button("Save JSON").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let to_save = if self.rgb_layers.is_empty() {
                        vec![self.current_rgb_layer()]
                    } else {
                        self.rgb_layers.clone()
                    };
                    match save_rgb_profile(self.rgb_profile, &to_save, None) {
                        Ok(p) => self.set_status(format!("Saved RGB profile {} ({})", self.rgb_profile, p.display()), true),
                        Err(e) => self.set_status(e, false),
                    }
                }
                if ui.button("Load JSON").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    trigger_load_json = true;
                }
                let layer_summary = if self.rgb_layers.is_empty() {
                    "Layers: 0".to_owned()
                } else {
                    let parts: Vec<String> = self
                        .rgb_layers
                        .iter()
                        .enumerate()
                        .map(|(i, l)| format!("{}: {} ({}z)", i + 1, l.effect_type.label(), l.keycodes.len()))
                        .collect();
                    format!("Layers ({}): {}", self.rgb_layers.len(), parts.join(", "))
                };
                ui.label(text_muted(layer_summary, 11.5));
            });
        });

        if trigger_apply_single {
            if let Some(dev) = self.rgb_dev.clone() {
                let layer = self.current_rgb_layer();
                let zcount = layer.keycodes.len();
                let eff_lbl = layer.effect_type.label();
                let prof = self.rgb_profile;
                self.run_bg_action(ctx, &format!("Applying {eff_lbl}..."), move || {
                    match apply_effects(&dev, &[layer], Some(prof)) {
                        Ok(()) => ActionOutcome {
                            ok: true,
                            msg: format!("Applied {eff_lbl} to {zcount} zone(s)"),
                            rgb_zones_update: get_zone_states(&dev).ok(),
                            ..ActionOutcome::simple(true, String::new())
                        },
                        Err(e) => ActionOutcome::simple(false, e),
                    }
                });
            } else {
                self.set_status("Run install-system-integration.sh for RGB udev permission", false);
            }
        }
        if trigger_rgb_off {
            if let Some(dev) = self.rgb_dev.clone() {
                self.rgb_brightness = 0;
                self.run_bg_action(ctx, "Turning off RGB...", move || match set_brightness(&dev, 0) {
                    Ok(()) => ActionOutcome {
                        ok: true,
                        msg: "RGB brightness set to 0".to_owned(),
                        rgb_brightness_update: Some(0),
                        rgb_zones_update: get_zone_states(&dev).ok(),
                        ..ActionOutcome::simple(true, String::new())
                    },
                    Err(e) => ActionOutcome::simple(false, e),
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }
        if trigger_apply_stack {
            if self.rgb_layers.is_empty() {
                self.set_status("Add at least 1 layer first", false);
            } else if let Some(dev) = self.rgb_dev.clone() {
                let layers = self.rgb_layers.clone();
                let count = layers.len();
                let prof = self.rgb_profile;
                self.run_bg_action(ctx, "Applying RGB layer stack...", move || {
                    match apply_effects(&dev, &layers, Some(prof)) {
                        Ok(()) => ActionOutcome {
                            ok: true,
                            msg: format!("Applied {count} RGB layer(s)"),
                            rgb_zones_update: get_zone_states(&dev).ok(),
                            ..ActionOutcome::simple(true, String::new())
                        },
                        Err(e) => ActionOutcome::simple(false, e),
                    }
                });
            } else {
                self.set_status("Keyboard HID permission required", false);
            }
        }
        if trigger_load_json {
            match load_rgb_profile(self.rgb_profile, None) {
                Ok(layers) if !layers.is_empty() => {
                    if let Some(first) = layers.first() {
                        self.rgb_effect = first.effect_type;
                        self.rgb_speed = first.speed.clamp(1, 3);
                        self.rgb_direction = first.direction;
                        self.rgb_clockwise = first.clockwise;
                        if !first.colors.is_empty() {
                            self.rgb_colors = first.colors.iter().copied().take(4).collect();
                        }
                    }
                    self.rgb_layers = layers.clone();
                    if let Some(dev) = self.rgb_dev.clone() {
                        let prof = self.rgb_profile;
                        self.run_bg_action(ctx, &format!("Applying loaded RGB profile {prof}..."), move || {
                            match apply_effects(&dev, &layers, Some(prof)) {
                                Ok(()) => ActionOutcome {
                                    ok: true,
                                    msg: format!("Loaded & applied RGB profile {prof}"),
                                    rgb_zones_update: get_zone_states(&dev).ok(),
                                    ..ActionOutcome::simple(true, String::new())
                                },
                                Err(e) => ActionOutcome::simple(false, e),
                            }
                        });
                    } else {
                        self.set_status(format!("Loaded {} layer(s) into stack", self.rgb_layers.len()), true);
                    }
                }
                Ok(_) => self.set_status("Saved RGB profile is empty", false),
                Err(e) => self.set_status(e, false),
            }
        }
    }

    fn draw_custom(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let custom_w = (ui.available_width() - 32.0).max(320.0);

        section_label(ui, "Power & Thermal Limits");
        ui.add_space(4.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(custom_w);
            ui.horizontal(|ui| {
                ui.label(text_muted("lenovo-wmi-other — only modified sliders are written, clamped to BIOS bounds.", 11.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !self.wmi_dirty.is_empty() {
                        status_indicator(ui, COLOR_WARN, &format!("{} modified", self.wmi_dirty.len()));
                    }
                });
            });
            ui.add_space(8.0);

            egui::Grid::new("wmi_grid").num_columns(3).min_col_width(140.0).spacing([18.0, 7.0]).show(ui, |ui| {
                for lim in &self.wmi_limits {
                    let val = self.wmi_values.entry(lim.key.to_owned()).or_insert(lim.default_value);
                    let is_dirty = self.wmi_dirty.contains(lim.key);
                    ui.horizontal(|ui| {
                        ui.set_min_width(290.0);
                        ui.label(text_semibold(lim.label, 12.5, TEXT_PRIMARY));
                        ui.label(text_mono(format!("({}–{} {})", lim.min_value, lim.max_value, lim.unit), 11.0, TEXT_MUTED));
                    });
                    ui.spacing_mut().slider_width = 290.0;
                    if ui
                        .add(egui::Slider::new(val, lim.min_value..=lim.max_value).step_by(lim.step as f64).show_value(false))
                        .changed()
                    {
                        self.wmi_dirty.insert(lim.key.to_owned());
                    }
                    let suffix = if is_dirty {
                        " *"
                    } else if lim.current.is_none() {
                        " (default)"
                    } else {
                        ""
                    };
                    let val_col = if is_dirty { ACCENT } else { TEXT_PRIMARY };
                    ui.label(text_mono(format!("{} {}{}", *val, lim.unit, suffix), 12.0, val_col));
                    ui.end_row();
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(primary_button("Apply Custom Limits"))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    if self.wmi_dirty.is_empty() {
                        self.run_bg_action(ctx, "Switching to Custom Mode...", || {
                            let (ok, msg) = set_power_mode("custom", false);
                            ActionOutcome {
                                ok,
                                msg: if ok { "Switched to Custom Mode".to_owned() } else { msg },
                                refresh_custom: true,
                                ..ActionOutcome::simple(ok, String::new())
                            }
                        });
                    } else {
                        let payload: BTreeMap<String, i64> = self
                            .wmi_dirty
                            .iter()
                            .filter_map(|k| self.wmi_values.get(k).map(|&v| (k.clone(), v)))
                            .collect();
                        self.run_bg_action(ctx, "Applying custom WMI limits...", move || {
                            let (ok, msg) = set_custom_limits(&payload);
                            ActionOutcome {
                                ok,
                                msg,
                                refresh_custom: true,
                                clear_wmi_dirty: ok,
                                ..ActionOutcome::simple(ok, String::new())
                            }
                        });
                    }
                }
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut self.preset_name).desired_width(136.0).hint_text("Preset name"));
                if ui.button("Save Preset").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let name = self.preset_name.trim().to_owned();
                    if name.is_empty() {
                        self.set_status("Enter a preset name first", false);
                    } else {
                        let vals = self.wmi_values.clone();
                        let key = name.clone();
                        self.update_settings_on_disk(&format!("Saved preset '{name}'"), move |s| {
                            s.custom_presets.insert(key, vals);
                        });
                        self.selected_preset = name;
                    }
                }
                egui::ComboBox::from_id_salt("preset_cb")
                    .width(124.0)
                    .selected_text(if self.selected_preset.is_empty() { "Presets" } else { &self.selected_preset })
                    .show_ui(ui, |ui| {
                        for name in self.settings.custom_presets.keys() {
                            ui.selectable_value(&mut self.selected_preset, name.clone(), name);
                        }
                    });
                if ui.button("Load").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    && let Some(preset) = self.settings.custom_presets.get(&self.selected_preset).cloned()
                {
                    for (k, v) in preset {
                        self.wmi_values.insert(k.clone(), v);
                        self.wmi_dirty.insert(k);
                    }
                    self.set_status(format!("Loaded preset '{}' (click Apply to write)", self.selected_preset), true);
                }
                if ui.button("Delete").on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    && !self.selected_preset.is_empty()
                    && self.settings.custom_presets.contains_key(&self.selected_preset)
                {
                    let removed = std::mem::take(&mut self.selected_preset);
                    let rm_key = removed.clone();
                    self.update_settings_on_disk(&format!("Deleted preset '{removed}'"), move |s| {
                        s.custom_presets.remove(&rm_key);
                    });
                    self.refresh_custom_page();
                }
            });
        });

        ui.add_space(14.0);
        let fan_max = self.fan_max_rpm.max(1);
        section_label(ui, "10-Point Fan Curve");
        ui.add_space(4.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(custom_w);
            ui.label(text_muted(
                format!("legion_hwmon — PWM 0..255 maps linearly to 0..{fan_max} RPM (LOQ physical peak ~5000 RPM)."),
                11.5,
            ));
            ui.add_space(8.0);

            fan_curve_chart(ui, &self.fan_curve, fan_max);

            ui.add_space(10.0);
            egui::Grid::new("fan_curve_grid").num_columns(5).spacing([18.0, 4.0]).striped(true).show(ui, |ui| {
                ui.label(text_semibold("Point", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("CPU (°C)", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("GPU (°C)", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("Fan 1 (PWM / ~RPM)", 12.0, TEXT_SECONDARY));
                ui.label(text_semibold("Fan 2 (PWM / ~RPM)", 12.0, TEXT_SECONDARY));
                ui.end_row();

                for pt in &mut self.fan_curve {
                    let mut gpu_t = pt.gpu_temp_c.unwrap_or(pt.temp_c);
                    let rpm1 = (pt.fan1_rpm * fan_max + 127) / 255;
                    let rpm2 = (pt.fan2_rpm * fan_max + 127) / 255;
                    ui.label(text_mono(format!("#{:02}", pt.index), 12.0, TEXT_MUTED));
                    ui.add(egui::DragValue::new(&mut pt.temp_c).range(0..=110).suffix("°C"));
                    if ui.add(egui::DragValue::new(&mut gpu_t).range(0..=110).suffix("°C")).changed() {
                        pt.gpu_temp_c = Some(gpu_t);
                    }
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut pt.fan1_rpm).range(0..=255).speed(1));
                        ui.label(text_mono(format!("~{rpm1} RPM"), 11.0, TEXT_MUTED));
                    });
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut pt.fan2_rpm).range(0..=255).speed(1));
                        ui.label(text_mono(format!("~{rpm2} RPM"), 11.0, TEXT_MUTED));
                    });
                    ui.end_row();
                }
            });

            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(primary_button("Apply Fan Curve")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let pts = self.fan_curve.clone();
                    self.run_bg_action(ctx, "Applying fan curve...", move || {
                        let (ok, msg) = set_fan_curve(&pts);
                        ActionOutcome::simple(ok, msg)
                    });
                }
                if ui.button("Reload from EC").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    self.fan_curve = read_fan_curve(&self.paths);
                    self.set_status("Reloaded fan curve from EC", true);
                }
                egui::ComboBox::from_id_salt("fan_reset_mode")
                    .width(114.0)
                    .selected_text(power_mode_label(&self.fan_reset_mode))
                    .show_ui(ui, |ui| {
                        for m in ["low-power", "balanced", "performance", "custom"] {
                            ui.selectable_value(&mut self.fan_reset_mode, m.to_owned(), power_mode_label(m));
                        }
                    });
                if ui.button("Reset to Defaults").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    let target_mode = self.fan_reset_mode.clone();
                    self.run_bg_action(ctx, "Resetting fan curve to defaults...", move || {
                        let (ok, msg) = reset_fan_curve_defaults(&target_mode);
                        ActionOutcome {
                            ok,
                            msg,
                            refresh_custom: ok,
                            ..ActionOutcome::simple(ok, String::new())
                        }
                    });
                }
            });
        });

        if self.gpu_oc.supported {
            ui.add_space(14.0);
            section_label(ui, "Discrete GPU Overclock");
            ui.add_space(4.0);
            let mut apply_oc: Option<(bool, i32, i32)> = None;
            panel_frame().show(ui, |ui| {
                ui.set_width(custom_w);
                ui.horizontal(|ui| {
                    ui.label(text_muted("Lenovo BIOS gpu_oc + NVIDIA NVML clock offsets (clamped to hardware limits).", 11.5));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.gpu_oc.enabled && self.gpu_oc.offsets_live {
                            status_indicator(
                                ui,
                                COLOR_WARN,
                                &format!("Active ({:+} / {:+} MHz)", self.gpu_oc.core_offset_mhz, self.gpu_oc.mem_offset_mhz),
                            );
                        } else if self.gpu_oc.enabled {
                            status_indicator(ui, COLOR_WARN, "Enabled (dGPU sleeping)");
                        } else {
                            status_indicator(ui, TEXT_MUTED, "Stock Clocks");
                        }
                    });
                });
                ui.add_space(8.0);
                egui::Grid::new("gpu_oc_grid").num_columns(3).min_col_width(140.0).spacing([18.0, 7.0]).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_width(290.0);
                        ui.label(text_semibold("Core Clock Offset", 12.5, TEXT_PRIMARY));
                        ui.label(text_mono(format!("({GPU_OC_CORE_MIN}..+{GPU_OC_CORE_MAX} MHz)"), 11.0, TEXT_MUTED));
                    });
                    ui.spacing_mut().slider_width = 290.0;
                    ui.add(egui::Slider::new(&mut self.gpu_oc_core_mhz, GPU_OC_CORE_MIN..=GPU_OC_CORE_MAX).show_value(false));
                    ui.label(text_mono(format!("{:+} MHz", self.gpu_oc_core_mhz), 12.0, TEXT_PRIMARY));
                    ui.end_row();

                    ui.horizontal(|ui| {
                        ui.set_min_width(290.0);
                        ui.label(text_semibold("VRAM Clock Offset", 12.5, TEXT_PRIMARY));
                        ui.label(text_mono(format!("({GPU_OC_MEM_MIN}..+{GPU_OC_MEM_MAX} MHz)"), 11.0, TEXT_MUTED));
                    });
                    ui.spacing_mut().slider_width = 290.0;
                    ui.add(egui::Slider::new(&mut self.gpu_oc_mem_mhz, GPU_OC_MEM_MIN..=GPU_OC_MEM_MAX).show_value(false));
                    ui.label(text_mono(format!("{:+} MHz", self.gpu_oc_mem_mhz), 12.0, TEXT_PRIMARY));
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Apply GPU OC")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        apply_oc = Some((true, self.gpu_oc_core_mhz, self.gpu_oc_mem_mhz));
                    }
                    if ui.button("Reset 0 MHz").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        self.gpu_oc_core_mhz = 0;
                        self.gpu_oc_mem_mhz = 0;
                        apply_oc = Some((false, 0, 0));
                    }
                });
            });
            if let Some((en, core, mem)) = apply_oc {
                self.update_settings_on_disk("Saved GPU OC offsets", move |s| {
                    s.gpu_oc_core_mhz = core;
                    s.gpu_oc_mem_mhz = mem;
                });
                self.run_bg_action(ctx, if en { "Applying GPU Overclock..." } else { "Disabling GPU Overclock..." }, move || {
                    let (ok, msg) = set_gpu_oc(en, core, mem);
                    ActionOutcome {
                        ok,
                        msg,
                        refresh_custom: true,
                        ..ActionOutcome::simple(ok, String::new())
                    }
                });
            }
        }

        ui.add_space(14.0);
        let mut mf = self.max_fan.unwrap_or(false);
        let mut mf_changed = false;
        let mf_avail = self.max_fan.is_some();
        settings_group(ui, |ui, gw| {
            setting_row(
                ui,
                gw,
                Some("fan"),
                "Max Fan (Full Speed)",
                "Run both fans at 100% via WMI3 (switches to Custom Mode for EC 0x5508 safety)",
                50.0,
                |ui| {
                    ui.add_enabled_ui(mf_avail, |ui| {
                        if toggle_switch(ui, &mut mf).changed() {
                            mf_changed = true;
                        }
                    });
                },
            );
        });
        if mf_changed {
            self.run_bg_action(ctx, "Updating Max Fan...", move || {
                let (ok, msg) = set_fan_fullspeed(mf);
                ActionOutcome {
                    ok,
                    msg,
                    refresh_custom: true,
                    ..ActionOutcome::simple(ok, String::new())
                }
            });
        }
    }

    fn draw_about(&self, ui: &mut egui::Ui) {
        let hero_w = (ui.available_width() - 32.0).max(320.0);
        panel_frame().show(ui, |ui| {
            ui.set_width(hero_w);
            ui.horizontal(|ui| {
                if let Some(ref tex) = self.logo_tex {
                    ui.add(egui::Image::new(tex).fit_to_exact_size(Vec2::splat(46.0)));
                    ui.add_space(10.0);
                }
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(text_semibold("Lenovo Legion Toolkit (LOQ)", 17.0, TEXT_PRIMARY));
                    ui.label(text_mono(format!("Version {VERSION}-loq · GPL-3.0 · Rust / egui"), 11.5, TEXT_MUTED));
                });
            });
        });

        ui.add_space(14.0);
        section_label(ui, "System Information");
        ui.add_space(4.0);

        let dev_str = format!("{} ({})", self.machine.model, self.machine.product_name);
        settings_group(ui, |ui, gw| {
            kv_group_row(ui, gw, "Device", "Detected Lenovo chassis and DMI model", &dev_str);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "BIOS", "System UEFI firmware revision", &self.machine.bios);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "Kernel", "Running Linux kernel release", &self.machine.kernel);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "legion_laptop", "LenovoLegionLinux DKMS kernel driver", &self.machine.legion_module);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "Daemon", "systemd user service llt-loq-daemon.service", &self.daemon_status);
            row_divider(ui, gw);
            kv_group_row(ui, gw, "Keyboard HID", "ITE 8295 / 048d:c693 hidraw interface", &self.rgb_status);
        });
    }

    fn draw_dgpu_modal(&mut self, ctx: &egui::Context) {
        if !self.show_dgpu_modal {
            return;
        }
        let mut open = self.show_dgpu_modal;
        let mut do_kill = false;
        let mut do_igpu = false;

        egui::Window::new("Discrete GPU Status & Processes")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([540.0, 350.0])
            .show(ctx, |ui| {
                let (dot_col, state_txt) = match self.gpu.state {
                    GpuState::Active => (
                        COLOR_SUCCESS,
                        format!(
                            "Active ({}) · {:.1} W · {}°C",
                            self.gpu.pstate,
                            self.gpu.power_w.unwrap_or(0.0),
                            self.gpu.temp_c.unwrap_or(0)
                        ),
                    ),
                    GpuState::Sleeping => (COLOR_SUCCESS, "Powered Off (D3cold, 0 W)".to_owned()),
                    GpuState::Unavailable => (TEXT_MUTED, "Unavailable".to_owned()),
                };
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(text_semibold(&self.gpu.name, 14.0, TEXT_PRIMARY));
                        ui.label(text_muted(format!("Runtime D3 (RTD3): {}", self.gpu.rtd3_status), 11.5));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        status_indicator(ui, dot_col, &state_txt);
                    });
                });
                ui.add_space(8.0);

                egui::Frame::new()
                    .fill(BG_INPUT)
                    .stroke(Stroke::new(1.0_f32, BORDER_CARD))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(egui::Margin::same(8))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(155.0).show(ui, |ui| {
                            if self.gpu.process_entries.is_empty() {
                                ui.label(text_muted("No active processes holding the discrete GPU.", 12.0));
                            } else {
                                egui::Grid::new("dgpu_proc_grid").num_columns(4).spacing([16.0, 5.0]).striped(true).show(ui, |ui| {
                                    ui.label(text_semibold("PID", 11.5, TEXT_SECONDARY));
                                    ui.label(text_semibold("Process", 11.5, TEXT_SECONDARY));
                                    ui.label(text_semibold("VRAM", 11.5, TEXT_SECONDARY));
                                    ui.label(text_semibold("Protection", 11.5, TEXT_SECONDARY));
                                    ui.end_row();

                                    for p in &self.gpu.process_entries {
                                        ui.label(text_mono(p.pid.to_string(), 11.5, TEXT_MUTED));
                                        ui.label(text_semibold(&p.name, 11.5, TEXT_PRIMARY));
                                        ui.label(text_mono(p.memory_mb.map_or_else(|| "—".to_owned(), |m| format!("{m} MiB")), 11.5, TEXT_PRIMARY));
                                        ui.label(text_muted(if p.protected { "Protected (session)" } else { "User app (killable)" }, 11.5));
                                        ui.end_row();
                                    }
                                });
                            }
                        });
                    });

                ui.add_space(6.0);
                ui.label(text_muted(
                    "Protected session processes (kwin_wayland, Xwayland, plasmashell) are never killed. Use Hybrid-iGPU Only + reboot for 0 W dGPU.",
                    11.0,
                ));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.gpu.state == GpuState::Active, primary_button("Kill User Apps"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        do_kill = true;
                    }
                    if ui.button("Switch to Hybrid-iGPU Only").on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        do_igpu = true;
                    }
                });
            });

        self.show_dgpu_modal = open;
        if do_kill {
            let paths = self.paths.clone();
            self.show_dgpu_modal = false;
            self.run_bg_action(ctx, "Stopping user apps on dGPU...", move || {
                let (ok, msg) = kill_dgpu_processes(&paths);
                ActionOutcome::simple(ok, msg)
            });
        }
        if do_igpu {
            self.show_dgpu_modal = false;
            self.run_bg_action(ctx, "Switching to Hybrid-iGPU Only...", || {
                let (ok, msg) = set_gpu_working_mode("hybrid-igpu");
                ActionOutcome::simple(ok, msg)
            });
        }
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

        while let Ok((mut info, included_pmon)) = self.gpu_rx.try_recv() {
            if !included_pmon && info.state == GpuState::Active {
                info.process_entries = std::mem::take(&mut self.gpu.process_entries);
            }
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

fn run_tray_supervisor(minimized: bool, initial_page: Option<&str>) {
    let sock = single_instance_socket_path();
    if try_notify_existing_instance(&sock, initial_page) {
        return;
    }

    let (tx, rx) = mpsc::channel();
    // Self-pipe + blocking watcher thread wakes rx.recv() immediately on SIGINT/SIGTERM with 0 idle wakeups.
    let mut sig_fds = [-1 as libc::c_int; 2];
    // SAFETY: valid 2-int buffer for POSIX pipe2 with CLOEXEC + NONBLOCK.
    let has_sig_pipe = unsafe { libc::pipe2(sig_fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } == 0;
    if has_sig_pipe {
        SUPERVISOR_SIG_FD.store(sig_fds[1], Ordering::SeqCst);
        let sig_tx = tx.clone();
        let read_fd = sig_fds[0];
        thread::spawn(move || {
            let mut pfd = libc::pollfd {
                fd: read_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: blocks cleanly in kernel until SIGINT/SIGTERM writes 1 byte to self-pipe.
            unsafe {
                let _ = libc::poll(&mut pfd, 1, -1);
                libc::close(read_fd);
            }
            let _ = sig_tx.send(SupervisorCmd::Quit);
        });
    }

    // SAFETY: registering an async-signal-safe atomic + self-pipe write handler for SIGINT/SIGTERM.
    unsafe {
        libc::signal(libc::SIGINT, handle_supervisor_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_supervisor_signal as *const () as libc::sighandler_t);
    }

    let _ = spawn_single_instance_listener(sock.clone(), tx.clone());

    let tray_icon = match decode_logo() {
        Some((_, w, h, argb)) => (argb, w as i32, h as i32),
        None => (Vec::new(), 0, 0),
    };
    let _tray_handle = LltTray {
        tx,
        icon_argb: tray_icon.0,
        icon_w: tray_icon.1,
        icon_h: tray_icon.2,
    }
    .spawn();

    // Wayland/winit cannot hide or unminimize an existing window (set_visible is a no-op).
    // Running the GUI in an on-demand child window guarantees instant close, 0 MB VRAM in tray,
    // and reliable pop-to-front on every tray click or relaunch.
    let mut window_child: Option<Child> = if minimized {
        None
    } else {
        spawn_window_child(initial_page)
    };

    while !STOP_SUPERVISOR.load(Ordering::SeqCst) {
        if let Some(ref mut child) = window_child
            && matches!(child.try_wait(), Ok(Some(_)))
        {
            window_child = None;
            if !Settings::load(None).minimize_to_tray {
                break;
            }
        }

        // Block with 0 CPU wakeups while idle in tray; only poll 150ms while a child window is open.
        let cmd = if window_child.is_some() {
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        if let Some(c) = cmd {
            match c {
                SupervisorCmd::Show(page_opt) => {
                    stop_window_child(&mut window_child);
                    window_child = spawn_window_child(page_opt.as_deref());
                }
                SupervisorCmd::Quit => break,
            }
        }
    }

    stop_window_child(&mut window_child);
    let _ = fs::remove_file(&sock);
    if has_sig_pipe {
        SUPERVISOR_SIG_FD.store(-1, Ordering::SeqCst);
        // SAFETY: closing write end of our own self-pipe at exit.
        unsafe {
            libc::close(sig_fds[1]);
        }
    }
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

    run_tray_supervisor(minimized, page_arg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn single_instance_unix_socket_notifies_and_sets_0600() {
        let dir = tempdir().expect("tempdir");
        let sock = dir.path().join("test.sock");
        assert!(!try_notify_existing_instance(&sock, None));

        let (tx, rx) = mpsc::channel();
        assert!(spawn_single_instance_listener(sock.clone(), tx));

        let mode = fs::metadata(&sock).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        assert!(try_notify_existing_instance(&sock, None));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).expect("show"), SupervisorCmd::Show(None));

        assert!(try_notify_existing_instance(&sock, Some("keyboard")));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).expect("show page"),
            SupervisorCmd::Show(Some("keyboard".to_owned()))
        );
        assert_eq!(parse_socket_cmd("quit\n"), SupervisorCmd::Quit);
    }
}
