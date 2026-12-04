//! Hardware telemetry and control wrappers for Lenovo LOQ 15IRX10 on Linux.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

pub const HELPER_PATH: &str = "/usr/local/libexec/llt-loq-helper";

pub const POWER_MODES: [&str; 5] = ["low-power", "balanced", "performance", "max-power", "custom"];

pub fn power_mode_label(mode: &str) -> &'static str {
    match mode {
        "low-power" => "Quiet",
        "balanced" => "Balance",
        "performance" => "Performance",
        "max-power" => "Extreme",
        "custom" => "Custom",
        _ => "Unknown",
    }
}

pub fn power_mode_wmi_id(mode: &str) -> Option<u8> {
    match mode {
        "low-power" => Some(1),
        "balanced" => Some(2),
        "performance" => Some(3),
        "max-power" => Some(224),
        "custom" => Some(255),
        _ => None,
    }
}

pub const GPU_WORKING_MODES: [(&str, &str); 4] = [
    ("hybrid", "Hybrid"),
    ("hybrid-igpu", "Hybrid-iGPU Only"),
    ("hybrid-auto", "Hybrid-Auto"),
    ("dgpu", "dGPU Only"),
];

pub fn gpu_mode_label(mode: &str) -> &'static str {
    GPU_WORKING_MODES
        .iter()
        .find_map(|(k, v)| (*k == mode).then_some(*v))
        .unwrap_or("Unknown")
}

pub const WMI_LIMIT_LABELS: [(&str, &str, &str); 11] = [
    ("ppt_pl1_spl", "CPU Long Term (SPL)", "W"),
    ("ppt_pl2_sppt", "CPU Short Term (SPPT)", "W"),
    ("ppt_pl3_fppt", "CPU Peak (fPPT)", "W"),
    ("ppt_pl1_tau", "CPU Boost Duration (Tau)", "s"),
    ("ppt_cpu_cl", "CPU Cross Loading", "W"),
    ("cpu_temp", "CPU Temp Limit", "C"),
    ("gpu_nv_ctgp", "GPU Configurable TGP", "W"),
    ("gpu_nv_ppab", "GPU Dynamic Boost (PPAB)", "W"),
    ("gpu_nv_cpu_boost", "GPU-to-CPU Boost", "W"),
    ("gpu_nv_ac_offset", "GPU AC Offset", "W"),
    ("gpu_temp", "GPU Temp Limit", "C"),
];

/// Maps mainline `lenovo-wmi-other-0` attribute keys to their `legion_laptop` WMI3 sysfs equivalents.
pub fn wmi_limit_legion_sysfs_name(key: &str) -> Option<&'static str> {
    match key {
        "ppt_pl1_spl" => Some("cpu_longterm_powerlimit"),
        "ppt_pl2_sppt" => Some("cpu_shortterm_powerlimit"),
        "ppt_pl3_fppt" => Some("cpu_peak_powerlimit"),
        "ppt_pl1_tau" => Some("cpu_l1_tau"),
        "ppt_cpu_cl" => Some("cpu_cross_loading_powerlimit"),
        "cpu_temp" => Some("cpu_temperature_limit"),
        "gpu_nv_ctgp" => Some("gpu_ctgp_powerlimit"),
        "gpu_nv_ppab" => Some("gpu_ppab_powerlimit"),
        "gpu_nv_ac_offset" => Some("gpu_power_target_offset"),
        "gpu_temp" => Some("gpu_temperature_limit"),
        _ => None,
    }
}

/// Safe fallback bounds used only when `legion_laptop` WMI3 powerlimits are active
/// without `lenovo-wmi-other` loaded; `legion_laptop` also clamps writes against BIOS CAPDATA.
pub fn wmi_limit_fallback_bounds(key: &str) -> Option<(i64, i64, i64)> {
    match key {
        "ppt_pl1_spl" => Some((25, 115, 55)),
        "ppt_pl2_sppt" => Some((35, 175, 115)),
        "ppt_pl3_fppt" => Some((35, 200, 140)),
        "ppt_pl1_tau" => Some((1, 160, 56)),
        "ppt_cpu_cl" => Some((20, 100, 50)),
        "cpu_temp" => Some((75, 100, 97)),
        "gpu_nv_ctgp" => Some((35, 140, 85)),
        "gpu_nv_ppab" => Some((0, 25, 15)),
        "gpu_nv_ac_offset" => Some((0, 60, 40)),
        "gpu_temp" => Some((70, 87, 87)),
        _ => None,
    }
}

/// Returns true when `legion_laptop` exposes WMI3 powerlimit attributes (`ACCESS_METHOD_WMI3`).
/// `legion-laptop.c` gates `cpu_temperature_limit`, `cpu_l1_tau`, and `gpu_power_target_offset`
/// exclusively on `access_method_powerlimits == ACCESS_METHOD_WMI3`.
pub fn legion_wmi3_powerlimits_available(paths: &SysfsPaths) -> bool {
    let legion = paths.legion();
    ["cpu_temperature_limit", "cpu_l1_tau", "gpu_power_target_offset"]
        .iter()
        .any(|name| legion.join(name).exists())
}

pub const PROTECTED_GPU_PROCESSES: [&str; 12] = [
    "kwin_wayland",
    "kwin_x11",
    "Xorg",
    "Xwayland",
    "plasmashell",
    "sddm",
    "sddm-helper",
    "gnome-shell",
    "sway",
    "hyprland",
    "systemd",
    "dbus-daemon",
];

#[derive(Debug, Clone)]
pub struct SysfsPaths {
    pub root: PathBuf,
}

impl Default for SysfsPaths {
    fn default() -> Self {
        Self {
            root: PathBuf::from("/"),
        }
    }
}

impl SysfsPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    fn resolve_platform_profile_attr(&self, attr: &str, legacy: &str) -> PathBuf {
        // Linux 6.14+ rejects "custom" on legacy /sys/firmware/acpi/platform_profile (-EINVAL).
        // Match LenovoLegionLinux by preferring legion-laptop's own platform-profile class device.
        let search_dirs = [
            self.legion().join("platform-profile"),
            self.root.join("sys/class/platform-profile"),
        ];
        for base in search_dirs {
            if let Ok(entries) = fs::read_dir(&base) {
                let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
                sort_by_numeric_suffix(&mut dirs);
                for d in dirs {
                    if d.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("platform-profile-"))
                    {
                        let candidate = d.join(attr);
                        if candidate.exists() {
                            return candidate;
                        }
                    }
                }
            }
        }
        self.root.join(legacy)
    }
    pub fn platform_profile(&self) -> PathBuf {
        self.resolve_platform_profile_attr("profile", "sys/firmware/acpi/platform_profile")
    }
    pub fn platform_profile_choices(&self) -> PathBuf {
        self.resolve_platform_profile_attr("choices", "sys/firmware/acpi/platform_profile_choices")
    }
    pub fn legion(&self) -> PathBuf {
        self.root.join("sys/bus/platform/drivers/legion/legion")
    }
    pub fn ideapad(&self) -> PathBuf {
        self.root.join("sys/bus/platform/drivers/ideapad_acpi/VPC2004:00")
    }
    pub fn wmi_other(&self) -> PathBuf {
        let base = self.root.join("sys/class/firmware-attributes");
        let exact = base.join("lenovo-wmi-other/attributes");
        if exact.is_dir() {
            return exact;
        }
        if let Ok(entries) = fs::read_dir(&base) {
            let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
            dirs.sort();
            for d in dirs {
                if d.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("lenovo-wmi-other"))
                {
                    let attrs = d.join("attributes");
                    if attrs.is_dir() {
                        return attrs;
                    }
                }
            }
        }
        exact
    }
    pub fn hwmon(&self) -> PathBuf {
        self.root.join("sys/class/hwmon")
    }
    pub fn power_supply(&self) -> PathBuf {
        self.root.join("sys/class/power_supply")
    }
    pub fn pci_devices(&self) -> PathBuf {
        self.root.join("sys/bus/pci/devices")
    }
    pub fn dmi(&self) -> PathBuf {
        self.root.join("sys/class/dmi/id")
    }
    pub fn proc(&self) -> PathBuf {
        self.root.join("proc")
    }
    pub fn cpus(&self) -> PathBuf {
        self.root.join("sys/devices/system/cpu")
    }
    pub fn thermal(&self) -> PathBuf {
        self.root.join("sys/class/thermal")
    }
    pub fn nvme(&self) -> PathBuf {
        self.root.join("sys/class/nvme")
    }
    pub fn backlight(&self) -> PathBuf {
        self.root.join("sys/class/backlight")
    }
    pub fn flip_to_start(&self) -> PathBuf {
        self.root
            .join("sys/firmware/efi/efivars/FBSWIF-d743491e-f484-4952-a87d-8d5dd189b70c")
    }
    pub fn leds(&self) -> PathBuf {
        self.root.join("sys/class/leds")
    }
    pub fn rfkill(&self) -> PathBuf {
        self.root.join("sys/class/rfkill")
    }
    pub fn drm(&self) -> PathBuf {
        self.root.join("sys/class/drm")
    }
}

pub fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}

pub fn read_int(path: &Path) -> Option<i64> {
    read_text(path)?.parse::<i64>().ok()
}

fn trailing_number(name: &str) -> Option<u32> {
    let digits_start = name.rfind(|c: char| !c.is_ascii_digit()).map_or(0, |i| i + 1);
    (digits_start < name.len()).then(|| name[digits_start..].parse().ok()).flatten()
}

fn sort_by_numeric_suffix(dirs: &mut [PathBuf]) {
    dirs.sort_by(|a, b| {
        let na = a.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let nb = b.file_name().and_then(|s| s.to_str()).unwrap_or("");
        match (trailing_number(na), trailing_number(nb)) {
            (Some(ia), Some(ib)) => ia.cmp(&ib).then_with(|| na.cmp(nb)),
            _ => na.cmp(nb),
        }
    });
}

pub fn find_hwmon(name: &str, paths: &SysfsPaths) -> Option<PathBuf> {
    let entries = fs::read_dir(paths.hwmon()).ok()?;
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    sort_by_numeric_suffix(&mut dirs);
    dirs.into_iter()
        .find(|d| read_text(&d.join("name")).as_deref() == Some(name))
}

#[derive(Debug, Clone, Default)]
pub struct BatteryInfo {
    pub percent: Option<i64>,
    pub status: String,
    pub ac_online: bool,
    pub power_w: Option<f64>,
    pub voltage_v: Option<f64>,
    pub energy_now_wh: Option<f64>,
    pub energy_full_wh: Option<f64>,
    pub energy_design_wh: Option<f64>,
    pub health_percent: Option<f64>,
    pub cycle_count: Option<i64>,
    pub conservation_mode: bool,
    pub rapid_charge: bool,
}

impl BatteryInfo {
    pub const fn mode(&self) -> &'static str {
        if self.conservation_mode {
            "conservation"
        } else if self.rapid_charge {
            "rapid"
        } else {
            "normal"
        }
    }
}

static NVIDIA_PCI_CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();
static NVIDIA_RTD3_CACHE: OnceLock<String> = OnceLock::new();

fn is_external_power_type(supply_type: &str) -> bool {
    supply_type == "Mains" || supply_type.starts_with("USB")
}

/// Fast external power check covering both slim-tip AC (`Mains`) and dynamically hotplugged USB-C PD (`USB*`) supplies.
pub fn read_ac_online(paths: &SysfsPaths) -> bool {
    find_ac_online_paths(paths)
        .iter()
        .any(|p| read_int(p) == Some(1))
}

fn find_ac_online_paths(paths: &SysfsPaths) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(paths.power_supply()) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    dirs.sort();
    dirs.into_iter()
        .filter(|entry| {
            read_text(&entry.join("type")).is_some_and(|t| is_external_power_type(&t))
        })
        .map(|entry| entry.join("online"))
        .collect()
}

pub fn read_battery(paths: &SysfsPaths) -> BatteryInfo {
    let mut bat_dir: Option<PathBuf> = None;
    let mut ac_online = false;

    if let Ok(entries) = fs::read_dir(paths.power_supply()) {
        let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        dirs.sort();
        for entry in dirs {
            match read_text(&entry.join("type")).as_deref() {
                Some("Battery") if bat_dir.is_none() => bat_dir = Some(entry),
                Some(t) if is_external_power_type(t) && read_int(&entry.join("online")) == Some(1) => {
                    ac_online = true;
                }
                _ => {}
            }
        }
    }

    let e_now = bat_dir.as_ref().and_then(|d| read_int(&d.join("energy_now")));
    let e_full = bat_dir.as_ref().and_then(|d| read_int(&d.join("energy_full")));
    let e_design = bat_dir.as_ref().and_then(|d| read_int(&d.join("energy_full_design")));
    let p_now = bat_dir.as_ref().and_then(|d| read_int(&d.join("power_now")));
    let c_now = bat_dir.as_ref().and_then(|d| read_int(&d.join("current_now")));
    let v_now = bat_dir.as_ref().and_then(|d| read_int(&d.join("voltage_now")));
    let status = bat_dir
        .as_ref()
        .and_then(|d| read_text(&d.join("status")))
        .unwrap_or_else(|| if bat_dir.is_some() { "Unknown".to_owned() } else { "Missing".to_owned() });

    let raw_watts = p_now
        .map(|p| (p.abs() as f64) / 1_000_000.0)
        .or_else(|| Some(((c_now?.abs() as f64) * (v_now?.abs() as f64)) / 1_000_000_000_000.0));
    let power_w = raw_watts.map(|w| {
        let signed = if status.eq_ignore_ascii_case("discharging") { -w } else { w };
        (signed * 100.0).round() / 100.0
    });
    let health_percent = match (e_full, e_design) {
        (Some(f), Some(d)) if d > 0 => Some(((f as f64 / d as f64) * 1000.0).round() / 10.0),
        _ => None,
    };

    let charge_types = bat_dir.as_ref().and_then(|d| read_text(&d.join("charge_types")));
    let cons = read_int(&paths.legion().join("battery_conservation"))
        .map(|v| v == 1)
        .or_else(|| charge_types.as_deref().map(|ct| ct.contains("[Long_Life]")))
        .or_else(|| read_int(&paths.ideapad().join("conservation_mode")).map(|v| v == 1))
        .unwrap_or(false);
    let rapid = read_int(&paths.legion().join("rapidcharge"))
        .map(|v| v == 1)
        .or_else(|| charge_types.as_deref().map(|ct| ct.contains("[Fast]")))
        .unwrap_or(false);

    BatteryInfo {
        percent: bat_dir.as_ref().and_then(|d| read_int(&d.join("capacity"))),
        status,
        ac_online,
        power_w,
        voltage_v: v_now.map(|v| (v as f64) / 1_000_000.0),
        energy_now_wh: e_now.map(|v| (v as f64) / 1_000_000.0),
        energy_full_wh: e_full.map(|v| (v as f64) / 1_000_000.0),
        energy_design_wh: e_design.map(|v| (v as f64) / 1_000_000.0),
        health_percent,
        cycle_count: bat_dir.as_ref().and_then(|d| read_int(&d.join("cycle_count"))),
        conservation_mode: cons,
        rapid_charge: rapid,
    }
}

#[derive(Debug, Clone, Default)]
pub struct SystemMetrics {
    pub cpu_model: String,
    pub cpu_util_percent: Option<u8>,
    pub cpu_clock_ghz: Option<f64>,
    pub cpu_avg_clock_ghz: Option<f64>,
    pub cpu_temp_c: Option<f64>,
    pub pch_temp_c: Option<f64>,
    pub fan1_rpm: Option<i64>,
    pub fan2_rpm: Option<i64>,
    pub ram_used_gb: Option<f64>,
    pub ram_total_gb: Option<f64>,
    pub ram_temp_c: Option<f64>,
    pub disk_temps_c: Vec<f64>,
}

static LAST_CPU_STAT: Mutex<Option<(u64, u64, Option<u8>)>> = Mutex::new(None);
static CPU_MODEL_CACHE: OnceLock<Mutex<BTreeMap<PathBuf, String>>> = OnceLock::new();

fn compute_cpu_util(raw: &str, state: &mut Option<(u64, u64, Option<u8>)>) -> Option<u8> {
    let first = raw.lines().next()?;
    let mut toks = first.split_whitespace();
    if toks.next()? != "cpu" {
        return None;
    }
    let nums: Vec<u64> = toks.take(8).filter_map(|t| t.parse().ok()).collect();
    if nums.len() < 4 {
        return None;
    }
    let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
    let total: u64 = nums.iter().sum();
    let Some((pt, pi, last_pct)) = *state else {
        *state = Some((total, idle, None));
        return None;
    };
    let dt = total.saturating_sub(pt);
    // Keep last valid sample when polled right after an action so tiny jiffy deltas do not spike or drop to 0%.
    if dt < 20 {
        return last_pct;
    }
    let di = idle.saturating_sub(pi);
    let pct = ((((dt.saturating_sub(di)) as f64 / dt as f64) * 100.0).round() as u8).min(100);
    *state = Some((total, idle, Some(pct)));
    Some(pct)
}

fn read_cpu_util(paths: &SysfsPaths) -> Option<u8> {
    let raw = read_text(&paths.proc().join("stat"))?;
    let mut guard = LAST_CPU_STAT.lock().ok()?;
    compute_cpu_util(&raw, &mut guard)
}

fn read_cpu_model(paths: &SysfsPaths) -> String {
    let map = CPU_MODEL_CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Ok(g) = map.lock()
        && let Some(cached) = g.get(&paths.root)
    {
        return cached.clone();
    }
    let raw = read_text(&paths.proc().join("cpuinfo")).unwrap_or_default();
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("model name")
            && let Some((_, val)) = rest.split_once(':')
        {
            let mut clean = val.trim().to_owned();
            for prefix in ["12th Gen ", "13th Gen ", "14th Gen "] {
                if let Some(s) = clean.strip_prefix(prefix) {
                    clean = s.to_owned();
                }
            }
            clean = clean
                .replace("Intel(R) ", "Intel ")
                .replace("Core(TM) ", "Core ")
                .trim()
                .to_owned();
            if let Ok(mut g) = map.lock() {
                g.insert(paths.root.clone(), clean.clone());
            }
            return clean;
        }
    }
    "CPU".to_owned()
}

fn read_ram_gb(paths: &SysfsPaths) -> (Option<f64>, Option<f64>) {
    let Some(raw) = read_text(&paths.proc().join("meminfo")) else {
        return (None, None);
    };
    let mut total_kb: Option<u64> = None;
    let mut avail_kb: Option<u64> = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        }
    }
    match (total_kb, avail_kb) {
        (Some(t), Some(a)) if t > 0 => {
            let total = ((t as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0;
            let used = ((t.saturating_sub(a) as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0;
            (Some(used), Some(total))
        }
        _ => (None, None),
    }
}

fn read_cpu_clocks_ghz(paths: &SysfsPaths) -> (Option<f64>, Option<f64>) {
    let Ok(entries) = fs::read_dir(paths.cpus()) else {
        return (None, None);
    };
    let mut max_khz: i64 = 0;
    let mut sum_khz: i64 = 0;
    let mut count: i64 = 0;
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        let Some(rest) = name.strip_prefix("cpu") else { continue };
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Some(khz) = read_int(&entry.path().join("cpufreq/scaling_cur_freq"))
            && khz > 0
        {
            max_khz = max_khz.max(khz);
            sum_khz += khz;
            count += 1;
        }
    }
    if count == 0 {
        return (None, None);
    }
    let to_ghz = |khz: f64| (khz / 10_000.0).round() / 100.0;
    (Some(to_ghz(max_khz as f64)), Some(to_ghz(sum_khz as f64 / count as f64)))
}

fn read_board_temp_mc(paths: &SysfsPaths, hw_by_name: &BTreeMap<String, Vec<PathBuf>>) -> Option<i64> {
    if let Some((_, dirs)) = hw_by_name.iter().find(|(name, _)| name.starts_with("pch_"))
        && let Some(mc) = dirs.first().and_then(|d| read_int(&d.join("temp1_input")))
    {
        return Some(mc);
    }
    // Lenovo Intel laptops expose a frozen 27800 mC (301 K) acpitz stub; prefer live SEN2/SEN4 board zones.
    if let Ok(entries) = fs::read_dir(paths.thermal()) {
        let mut zones: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        sort_by_numeric_suffix(&mut zones);
        let mut sen4 = None;
        for z in zones {
            match read_text(&z.join("type")).as_deref() {
                Some("SEN2") => {
                    if let Some(t) = read_int(&z.join("temp")) {
                        return Some(t);
                    }
                }
                Some("SEN4") if sen4.is_none() => {
                    sen4 = read_int(&z.join("temp"));
                }
                _ => {}
            }
        }
        if sen4.is_some() {
            return sen4;
        }
    }
    hw_by_name
        .get("acpitz")
        .and_then(|v| v.first())
        .and_then(|d| read_int(&d.join("temp1_input")))
        .filter(|&t| t != 27_800)
}

fn read_nvme_temps_c(paths: &SysfsPaths, hw_by_name: &BTreeMap<String, Vec<PathBuf>>) -> Vec<f64> {
    let mut by_ctrl = Vec::new();
    if let Ok(entries) = fs::read_dir(paths.nvme()) {
        let mut ctrls: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        sort_by_numeric_suffix(&mut ctrls);
        for ctrl in ctrls {
            if let Ok(sub) = fs::read_dir(&ctrl) {
                let mut hws: Vec<PathBuf> = sub
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| s.starts_with("hwmon"))
                    })
                    .collect();
                sort_by_numeric_suffix(&mut hws);
                if let Some(t) = hws.first().and_then(|h| read_int(&h.join("temp1_input"))) {
                    by_ctrl.push((t as f64 / 100.0).round() / 10.0);
                }
            }
        }
    }
    if !by_ctrl.is_empty() {
        return by_ctrl;
    }
    hw_by_name
        .get("nvme")
        .map(|dirs| {
            dirs.iter()
                .filter_map(|d| read_int(&d.join("temp1_input")).map(|t| (t as f64 / 100.0).round() / 10.0))
                .collect()
        })
        .unwrap_or_default()
}

pub fn read_system_metrics(paths: &SysfsPaths) -> SystemMetrics {
    let mut hw_by_name: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    if let Ok(entries) = fs::read_dir(paths.hwmon()) {
        let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        sort_by_numeric_suffix(&mut dirs);
        for d in dirs {
            if let Some(name) = read_text(&d.join("name")) {
                hw_by_name.entry(name).or_default().push(d);
            }
        }
    }

    let legion_hw = hw_by_name.get("legion_hwmon").and_then(|v| v.first());
    let core_hw = hw_by_name.get("coretemp").and_then(|v| v.first());

    let cpu_mc = core_hw
        .and_then(|d| read_int(&d.join("temp1_input")))
        .or_else(|| legion_hw.and_then(|d| read_int(&d.join("temp1_input"))));
    let pch_mc = read_board_temp_mc(paths, &hw_by_name);
    let (cpu_clock_ghz, cpu_avg_clock_ghz) = read_cpu_clocks_ghz(paths);
    let (ram_used_gb, ram_total_gb) = read_ram_gb(paths);

    let ram_temp_c = hw_by_name
        .get("spd5118")
        .and_then(|dirs| {
            dirs.iter()
                .filter_map(|d| read_int(&d.join("temp1_input")).map(|t| t as f64 / 1000.0))
                .reduce(f64::max)
        })
        .map(|t| (t * 10.0).round() / 10.0);

    let disk_temps_c = read_nvme_temps_c(paths, &hw_by_name);

    SystemMetrics {
        cpu_model: read_cpu_model(paths),
        cpu_util_percent: read_cpu_util(paths),
        cpu_clock_ghz,
        cpu_avg_clock_ghz,
        cpu_temp_c: cpu_mc.map(|t| ((t as f64 / 100.0).round()) / 10.0),
        pch_temp_c: pch_mc.map(|t| ((t as f64 / 100.0).round()) / 10.0),
        fan1_rpm: legion_hw.and_then(|d| read_int(&d.join("fan1_input"))),
        fan2_rpm: legion_hw.and_then(|d| read_int(&d.join("fan2_input"))),
        ram_used_gb,
        ram_total_gb,
        ram_temp_c,
        disk_temps_c,
    }
}

#[derive(Debug, Clone)]
pub struct WmiLimit {
    pub key: &'static str,
    pub label: &'static str,
    pub unit: &'static str,
    pub current: Option<i64>,
    pub default_value: i64,
    pub min_value: i64,
    pub max_value: i64,
    pub step: i64,
    pub writable: bool,
    pub backend: &'static str,
}

pub fn read_wmi_limits(paths: &SysfsPaths) -> Vec<WmiLimit> {
    let mut out = Vec::new();
    let wmi_dir = paths.wmi_other();
    let has_wmi_dir = wmi_dir.is_dir();
    let legion_present = paths.legion().exists();
    let legion_wmi3 = legion_present && legion_wmi3_powerlimits_available(paths);
    if !has_wmi_dir && !legion_wmi3 {
        return out;
    }
    for (key, label, unit) in WMI_LIMIT_LABELS {
        let dir = wmi_dir.join(key);
        let wmi_bounds = if has_wmi_dir && dir.is_dir() {
            match (read_int(&dir.join("min_value")), read_int(&dir.join("max_value"))) {
                (Some(mn), Some(mx)) => Some((mn, mx)),
                _ => None,
            }
        } else {
            None
        };

        let legion_path = wmi_limit_legion_sysfs_name(key)
            .map(|name| paths.legion().join(name))
            .filter(|p| legion_wmi3 && p.exists());

        let (mn, mx, step, default_value) = if let Some((mn, mx)) = wmi_bounds {
            let step = read_int(&dir.join("scalar_increment")).unwrap_or(1).max(1);
            let default_value = read_int(&dir.join("default_value"))
                .filter(|v| (*v >= mn) && (*v <= mx))
                .unwrap_or(mx);
            (mn, mx, step, default_value)
        } else if let Some(ref lp) = legion_path {
            let Some((mn, mx, fallback_def)) = wmi_limit_fallback_bounds(key) else {
                continue;
            };
            let cur = read_int(lp).filter(|v| (*v >= mn) && (*v <= mx));
            (mn, mx, 1, cur.unwrap_or(fallback_def))
        } else {
            continue;
        };

        let wmi_cur = wmi_bounds.and_then(|_| read_int(&dir.join("current_value")));
        let (current, writable, backend) = if wmi_cur.is_some() {
            (wmi_cur, true, "lenovo-wmi-other")
        } else if !legion_present && wmi_bounds.is_some() {
            // Mainline lenovo-wmi-other without legion_laptop: current_value may only read in Custom Mode.
            (None, true, "lenovo-wmi-other")
        } else if let Some(ref lp) = legion_path {
            let cur = read_int(lp).filter(|v| (*v >= mn) && (*v <= mx));
            (cur, true, "legion_laptop")
        } else {
            (None, false, "unavailable")
        };
        out.push(WmiLimit {
            key,
            label,
            unit,
            current,
            default_value,
            min_value: mn,
            max_value: mx,
            step,
            writable,
            backend,
        });
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FanCurvePoint {
    pub index: u8,
    pub temp_c: i64,
    #[serde(default)]
    pub temp_hyst_c: Option<i64>,
    #[serde(default)]
    pub gpu_temp_c: Option<i64>,
    #[serde(default)]
    pub gpu_temp_hyst_c: Option<i64>,
    pub fan1_rpm: i64,
    pub fan2_rpm: i64,
}

/// Converts legion_laptop hwmon PWM (0..=255) to exact 100-RPM steps matching `legion-laptop.c` & `legion.py`.
pub fn fan_pwm_to_rpm(pwm: i64, fan_max_rpm: i64) -> i64 {
    let max_rpm = fan_max_rpm.max(1);
    let p = pwm.clamp(0, 255);
    ((p * max_rpm + (100 * 255) - 1) / (100 * 255)) * 100
}

/// Converts desired RPM (100-RPM steps) to legion_laptop hwmon PWM (0..=255) matching `legion.py`.
pub fn fan_rpm_to_pwm(rpm: i64, fan_max_rpm: i64) -> i64 {
    let max_rpm = fan_max_rpm.max(1);
    let r = rpm.clamp(0, max_rpm);
    (((r / 100) * (100 * 255)) / max_rpm).clamp(0, 255)
}

pub fn read_fan_max_rpm(paths: &SysfsPaths) -> i64 {
    find_hwmon("legion_hwmon", paths)
        .and_then(|hw| read_int(&hw.join("fan1_max")))
        .filter(|&v| v > 0)
        .unwrap_or(10_000)
}

pub fn read_fan_curve(paths: &SysfsPaths) -> Vec<FanCurvePoint> {
    let Some(legion_hw) = find_hwmon("legion_hwmon", paths) else {
        return Vec::new();
    };
    let size = read_int(&legion_hw.join("auto_points_size")).unwrap_or(10).clamp(1, 10) as u8;
    let mut pts = Vec::with_capacity(size as usize);
    for i in 1..=size {
        let (Some(t), Some(f1), Some(f2)) = (
            read_int(&legion_hw.join(format!("pwm1_auto_point{i}_temp"))),
            read_int(&legion_hw.join(format!("pwm1_auto_point{i}_pwm"))),
            read_int(&legion_hw.join(format!("pwm2_auto_point{i}_pwm"))),
        ) else {
            continue;
        };
        let temp_hyst_c = read_int(&legion_hw.join(format!("pwm1_auto_point{i}_temp_hyst")));
        let gpu_t = read_int(&legion_hw.join(format!("pwm2_auto_point{i}_temp")));
        let gpu_hyst = read_int(&legion_hw.join(format!("pwm2_auto_point{i}_temp_hyst")));
        pts.push(FanCurvePoint {
            index: i,
            temp_c: t,
            temp_hyst_c,
            gpu_temp_c: gpu_t,
            gpu_temp_hyst_c: gpu_hyst,
            fan1_rpm: f1,
            fan2_rpm: f2,
        });
    }
    pts
}

pub fn read_power_mode(paths: &SysfsPaths) -> (String, Vec<String>) {
    let raw = read_text(&paths.platform_profile_choices()).unwrap_or_default();
    let choices: Vec<String> = raw
        .split_whitespace()
        .filter(|c| POWER_MODES.contains(c))
        .map(str::to_owned)
        .collect();
    let current = read_text(&paths.platform_profile()).unwrap_or_else(|| "balanced".to_owned());
    let final_choices = if choices.is_empty() {
        POWER_MODES.iter().map(|&s| s.to_owned()).collect()
    } else {
        choices
    };
    (current, final_choices)
}

pub fn read_fan_fullspeed(paths: &SysfsPaths) -> Option<bool> {
    read_int(&paths.legion().join("fan_fullspeed")).map(|v| v == 1)
}

pub fn read_gpu_working_mode(paths: &SysfsPaths) -> Option<&'static str> {
    let gsync = read_int(&paths.legion().join("gsync"));
    let igpu = read_int(&paths.legion().join("igpumode"));
    if gsync.is_none() && igpu.is_none() {
        return None;
    }
    if gsync == Some(0) {
        Some("dgpu")
    } else if igpu == Some(1) {
        Some("hybrid-igpu")
    } else if igpu == Some(2) {
        Some("hybrid-auto")
    } else {
        Some("hybrid")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HardwareToggles {
    pub fn_lock: Option<bool>,
    pub camera_power: Option<bool>,
    pub touchpad: Option<bool>,
    pub winkey: Option<bool>,
}

pub fn read_toggles(paths: &SysfsPaths) -> HardwareToggles {
    HardwareToggles {
        fn_lock: read_int(&paths.ideapad().join("fn_lock")).map(|v| v == 1),
        camera_power: read_int(&paths.ideapad().join("camera_power")).map(|v| v == 1),
        touchpad: read_int(&paths.legion().join("touchpad")).map(|v| v == 1),
        winkey: read_int(&paths.legion().join("winkey")).map(|v| v == 1),
    }
}

pub fn parse_wpctl_volume(raw: &str) -> Option<(u8, bool)> {
    let muted = raw.contains("[MUTED]");
    let vol_f = raw
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<f64>().ok())?;
    let pct = (vol_f * 100.0).round().clamp(0.0, 150.0) as u8;
    Some((pct, muted))
}

pub fn read_speaker_state() -> Option<(u8, bool)> {
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_wpctl_volume(&String::from_utf8_lossy(&out.stdout))
}

pub fn set_speaker_muted(muted: bool) -> (bool, String) {
    match Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", if muted { "1" } else { "0" }])
        .output()
    {
        Ok(out) if out.status.success() => (
            true,
            if muted { "Speaker muted" } else { "Speaker unmuted" }.to_owned(),
        ),
        Ok(out) => (false, String::from_utf8_lossy(&out.stderr).trim().to_owned()),
        Err(e) => (false, format!("wpctl failed: {e}")),
    }
}

pub fn set_speaker_volume(percent: u8) -> (bool, String) {
    let pct = percent.min(100);
    let arg = format!("{pct}%");
    match Command::new("wpctl")
        .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &arg])
        .output()
    {
        Ok(out) if out.status.success() => (true, format!("Speaker volume set to {pct}%")),
        Ok(out) => (false, String::from_utf8_lossy(&out.stderr).trim().to_owned()),
        Err(e) => (false, format!("wpctl failed: {e}")),
    }
}

pub fn read_brightness_percent(paths: &SysfsPaths) -> Option<u8> {
    let entries = fs::read_dir(paths.backlight()).ok()?;
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        if let (Some(cur), Some(max)) = (read_int(&d.join("brightness")), read_int(&d.join("max_brightness")))
            && max > 0
        {
            let pct = ((cur as f64 / max as f64) * 100.0).round().clamp(0.0, 100.0) as u8;
            return Some(pct);
        }
    }
    None
}

pub fn set_brightness_percent(percent: u8) -> (bool, String) {
    let pct = percent.min(100);
    let Some(info) = read_display_info() else {
        return (false, "No configurable KDE Wayland display found".to_owned());
    };
    let arg = format!("output.{}.brightness.{pct}", info.output_name);
    match run_kscreen(&[&arg]) {
        Ok(_) => (true, format!("Display brightness set to {pct}%")),
        Err(e) => (false, e),
    }
}

pub fn is_process_running(paths: &SysfsPaths, query: &str) -> bool {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    let Ok(entries) = fs::read_dir(paths.proc()) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let pid_dir = entry.path();
        if let Some(comm) = read_text(&pid_dir.join("comm"))
            && comm.to_ascii_lowercase().contains(&needle)
        {
            return true;
        }
        // Fallback to /proc/<pid>/cmdline so >15-char binary names and Proton/Wine .exe games match.
        if let Ok(raw) = fs::read(pid_dir.join("cmdline"))
            && !raw.is_empty()
        {
            let slice = &raw[..raw.len().min(4096)];
            for arg in slice.split(|&b| b == 0).take(3) {
                if arg.is_empty() {
                    continue;
                }
                let text = String::from_utf8_lossy(arg).to_ascii_lowercase();
                if text.contains(&needle) {
                    return true;
                }
            }
        }
    }
    false
}

/// Parses the 8-byte Lenovo `FBSWIF` UEFI variable (4-byte EFI attrs + 4-byte FlipToBootStruct).
pub fn parse_flip_to_start_bytes(bytes: &[u8]) -> Option<bool> {
    (bytes.len() >= 8).then(|| bytes[4] != 0)
}

/// Builds the 8-byte `FBSWIF` payload (EFI attrs `0x07` = NV|BS|RT + FlipToBootEn byte).
pub const fn build_flip_to_start_bytes(enabled: bool) -> [u8; 8] {
    [0x07, 0x00, 0x00, 0x00, if enabled { 1 } else { 0 }, 0x00, 0x00, 0x00]
}

pub fn read_flip_to_start(paths: &SysfsPaths) -> Option<bool> {
    let bytes = fs::read(paths.flip_to_start()).ok()?;
    parse_flip_to_start_bytes(&bytes)
}

pub fn read_key_locks(paths: &SysfsPaths) -> (Option<bool>, Option<bool>) {
    let Ok(entries) = fs::read_dir(paths.leds()) else {
        return (None, None);
    };
    let mut caps: Option<bool> = None;
    let mut num: Option<bool> = None;
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        if name.ends_with("::capslock") {
            let on = read_int(&entry.path().join("brightness")).is_some_and(|v| v > 0);
            caps = Some(caps.unwrap_or(false) || on);
        } else if name.ends_with("::numlock") {
            let on = read_int(&entry.path().join("brightness")).is_some_and(|v| v > 0);
            num = Some(num.unwrap_or(false) || on);
        }
    }
    (caps, num)
}

pub fn read_airplane_mode(paths: &SysfsPaths) -> Option<bool> {
    let Ok(entries) = fs::read_dir(paths.rfkill()) else {
        return None;
    };
    let mut saw_wlan = false;
    let mut all_blocked = true;
    for entry in entries.flatten() {
        let dir = entry.path();
        if read_text(&dir.join("type")).as_deref() == Some("wlan") {
            saw_wlan = true;
            if read_int(&dir.join("soft")) != Some(1) {
                all_blocked = false;
            }
        }
    }
    saw_wlan.then_some(all_blocked)
}

pub fn read_external_display_connected(paths: &SysfsPaths) -> bool {
    let Ok(entries) = fs::read_dir(paths.drm()) else {
        return false;
    };
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name) = fname.to_str() else { continue };
        if !name.starts_with("card") || !name.contains('-') || name.contains("-eDP-") {
            continue;
        }
        if read_text(&entry.path().join("status")).as_deref() == Some("connected") {
            return true;
        }
    }
    false
}

pub fn read_lid_closed(paths: &SysfsPaths) -> bool {
    let lid_root = paths.proc().join("acpi/button/lid");
    let Ok(entries) = fs::read_dir(lid_root) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Some(state) = read_text(&entry.path().join("state"))
            && state.to_ascii_lowercase().contains("closed")
        {
            return true;
        }
    }
    false
}

pub const GPU_OC_CORE_MIN: i32 = -250;
pub const GPU_OC_CORE_MAX: i32 = 250;
pub const GPU_OC_MEM_MIN: i32 = -500;
pub const GPU_OC_MEM_MAX: i32 = 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GpuOcInfo {
    pub supported: bool,
    pub enabled: bool,
    pub ac_fit: bool,
    pub offsets_live: bool,
    pub core_offset_mhz: i32,
    pub mem_offset_mhz: i32,
}

struct NvmlLib {
    handle: *mut libc::c_void,
    init: unsafe extern "C" fn() -> libc::c_int,
    shutdown: unsafe extern "C" fn() -> libc::c_int,
    get_handle: unsafe extern "C" fn(libc::c_uint, *mut *mut libc::c_void) -> libc::c_int,
    get_gpc_offset: unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_int) -> libc::c_int,
    get_mem_offset: unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_int) -> libc::c_int,
    set_gpc_offset: unsafe extern "C" fn(*mut libc::c_void, libc::c_int) -> libc::c_int,
    set_mem_offset: unsafe extern "C" fn(*mut libc::c_void, libc::c_int) -> libc::c_int,
}

impl NvmlLib {
    fn load() -> Option<Self> {
        let candidates = [c"/lib64/libnvidia-ml.so.1", c"libnvidia-ml.so.1"];
        let mut handle = std::ptr::null_mut();
        for lib in candidates {
            // SAFETY: loading system libnvidia-ml.so.1 via POSIX dlopen with valid NUL-terminated path.
            handle = unsafe { libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY) };
            if !handle.is_null() {
                break;
            }
        }
        if handle.is_null() {
            return None;
        }

        // SAFETY: looking up documented NVML C ABI functions in libnvidia-ml.so.1 and checking non-null.
        unsafe {
            let sym = |name: &std::ffi::CStr| -> Option<*mut libc::c_void> {
                let ptr = libc::dlsym(handle, name.as_ptr());
                (!ptr.is_null()).then_some(ptr)
            };
            let Some(p_init) = sym(c"nvmlInit_v2") else {
                libc::dlclose(handle);
                return None;
            };
            let Some(p_shutdown) = sym(c"nvmlShutdown") else {
                libc::dlclose(handle);
                return None;
            };
            let Some(p_handle) = sym(c"nvmlDeviceGetHandleByIndex_v2") else {
                libc::dlclose(handle);
                return None;
            };
            let Some(p_get_gpc) = sym(c"nvmlDeviceGetGpcClkVfOffset") else {
                libc::dlclose(handle);
                return None;
            };
            let Some(p_get_mem) = sym(c"nvmlDeviceGetMemClkVfOffset") else {
                libc::dlclose(handle);
                return None;
            };
            let Some(p_set_gpc) = sym(c"nvmlDeviceSetGpcClkVfOffset") else {
                libc::dlclose(handle);
                return None;
            };
            let Some(p_set_mem) = sym(c"nvmlDeviceSetMemClkVfOffset") else {
                libc::dlclose(handle);
                return None;
            };

            Some(Self {
                handle,
                init: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn() -> libc::c_int>(p_init),
                shutdown: std::mem::transmute::<*mut libc::c_void, unsafe extern "C" fn() -> libc::c_int>(p_shutdown),
                get_handle: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(libc::c_uint, *mut *mut libc::c_void) -> libc::c_int,
                >(p_handle),
                get_gpc_offset: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_int) -> libc::c_int,
                >(p_get_gpc),
                get_mem_offset: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_int) -> libc::c_int,
                >(p_get_mem),
                set_gpc_offset: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*mut libc::c_void, libc::c_int) -> libc::c_int,
                >(p_set_gpc),
                set_mem_offset: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*mut libc::c_void, libc::c_int) -> libc::c_int,
                >(p_set_mem),
            })
        }
    }
}

impl Drop for NvmlLib {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: closing our own dlopen handle on drop.
            unsafe {
                libc::dlclose(self.handle);
            }
        }
    }
}

pub fn nvml_get_clock_offsets() -> Option<(i32, i32)> {
    let nvml = NvmlLib::load()?;
    // SAFETY: calling validated NVML C ABI entry points with valid stack pointers and paired shutdown.
    unsafe {
        if (nvml.init)() != 0 {
            return None;
        }
        let mut dev = std::ptr::null_mut();
        let res = if (nvml.get_handle)(0, &mut dev) == 0 && !dev.is_null() {
            let mut gpc: libc::c_int = 0;
            let mut mem: libc::c_int = 0;
            let rg = (nvml.get_gpc_offset)(dev, &mut gpc);
            let rm = (nvml.get_mem_offset)(dev, &mut mem);
            if rg == 0 && rm == 0 {
                Some((gpc, mem))
            } else {
                None
            }
        } else {
            None
        };
        let _ = (nvml.shutdown)();
        res
    }
}

pub fn nvml_set_clock_offsets(core_mhz: i32, mem_mhz: i32) -> Result<(), String> {
    let nvml = NvmlLib::load().ok_or_else(|| "libnvidia-ml.so.1 not available".to_owned())?;
    // SAFETY: calling validated NVML C ABI entry points with bounded offsets and paired shutdown.
    unsafe {
        let rc = (nvml.init)();
        if rc != 0 {
            return Err(format!("nvmlInit_v2 failed (rc={rc})"));
        }
        let mut dev = std::ptr::null_mut();
        let res = if (nvml.get_handle)(0, &mut dev) == 0 && !dev.is_null() {
            let rg = (nvml.set_gpc_offset)(dev, core_mhz);
            let rm = (nvml.set_mem_offset)(dev, mem_mhz);
            if rg == 0 && rm == 0 {
                Ok(())
            } else {
                Err(format!("NVML clock offset rejected (core_rc={rg}, mem_rc={rm})"))
            }
        } else {
            Err("NVML GPU handle 0 unavailable".to_owned())
        };
        let _ = (nvml.shutdown)();
        res
    }
}

#[repr(C)]
struct NvmlUtilization {
    gpu: libc::c_uint,
    memory: libc::c_uint,
}

#[repr(C)]
struct NvmlMemory {
    total: libc::c_ulonglong,
    free: libc::c_ulonglong,
    used: libc::c_ulonglong,
}

type NvmlGetNameFn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_char, libc::c_uint) -> libc::c_int;
type NvmlGetU32WithTypeFn = unsafe extern "C" fn(*mut libc::c_void, libc::c_uint, *mut libc::c_uint) -> libc::c_int;
type NvmlGetU32Fn = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_uint) -> libc::c_int;
type NvmlGetUtilFn = unsafe extern "C" fn(*mut libc::c_void, *mut NvmlUtilization) -> libc::c_int;
type NvmlGetMemFn = unsafe extern "C" fn(*mut libc::c_void, *mut NvmlMemory) -> libc::c_int;

struct NvmlTelemetry {
    name: String,
    temp_c: Option<u32>,
    util_percent: Option<u32>,
    power_w: Option<f64>,
    vram_used_mb: Option<u32>,
    vram_total_mb: Option<u32>,
    clock_mhz: Option<u32>,
    max_clock_mhz: Option<u32>,
    pstate: String,
}

fn nvml_read_gpu_telemetry() -> Option<NvmlTelemetry> {
    let nvml = NvmlLib::load()?;
    // SAFETY: looking up documented NVML telemetry symbols from our loaded handle and calling with valid pointers.
    unsafe {
        let sym = |name: &std::ffi::CStr| -> Option<*mut libc::c_void> {
            let ptr = libc::dlsym(nvml.handle, name.as_ptr());
            (!ptr.is_null()).then_some(ptr)
        };
        let get_name: NvmlGetNameFn = std::mem::transmute(sym(c"nvmlDeviceGetName")?);
        let get_temp: NvmlGetU32WithTypeFn = std::mem::transmute(sym(c"nvmlDeviceGetTemperature")?);
        let get_util: NvmlGetUtilFn = std::mem::transmute(sym(c"nvmlDeviceGetUtilizationRates")?);
        let get_power: NvmlGetU32Fn = std::mem::transmute(sym(c"nvmlDeviceGetPowerUsage")?);
        let get_mem: NvmlGetMemFn = std::mem::transmute(sym(c"nvmlDeviceGetMemoryInfo")?);
        let get_clk: NvmlGetU32WithTypeFn = std::mem::transmute(sym(c"nvmlDeviceGetClockInfo")?);
        let get_max_clk: NvmlGetU32WithTypeFn = std::mem::transmute(sym(c"nvmlDeviceGetMaxClockInfo")?);
        let get_pstate: NvmlGetU32Fn = std::mem::transmute(sym(c"nvmlDeviceGetPerformanceState")?);

        if (nvml.init)() != 0 {
            return None;
        }
        let mut dev = std::ptr::null_mut();
        let res = if (nvml.get_handle)(0, &mut dev) == 0 && !dev.is_null() {
            let mut name_buf = [0 as libc::c_char; 96];
            let name = if get_name(dev, name_buf.as_mut_ptr(), name_buf.len() as libc::c_uint) == 0 {
                std::ffi::CStr::from_ptr(name_buf.as_ptr())
                    .to_string_lossy()
                    .replace("NVIDIA ", "")
            } else {
                "NVIDIA dGPU".to_owned()
            };

            let mut temp: libc::c_uint = 0;
            let temp_c = (get_temp(dev, 0, &mut temp) == 0).then_some(temp);

            let mut util = NvmlUtilization { gpu: 0, memory: 0 };
            let util_percent = (get_util(dev, &mut util) == 0).then_some(util.gpu);

            let mut mw: libc::c_uint = 0;
            let power_w = (get_power(dev, &mut mw) == 0).then(|| ((mw as f64) / 100.0).round() / 10.0);

            let mut mem = NvmlMemory { total: 0, free: 0, used: 0 };
            let (vram_used_mb, vram_total_mb) = if get_mem(dev, &mut mem) == 0 {
                (Some((mem.used / (1024 * 1024)) as u32), Some((mem.total / (1024 * 1024)) as u32))
            } else {
                (None, None)
            };

            let mut clk: libc::c_uint = 0;
            let clock_mhz = (get_clk(dev, 0, &mut clk) == 0).then_some(clk);

            let mut max_clk: libc::c_uint = 0;
            let max_clock_mhz = (get_max_clk(dev, 0, &mut max_clk) == 0).then_some(max_clk);

            let mut ps: libc::c_uint = 32;
            let pstate = if get_pstate(dev, &mut ps) == 0 && ps <= 15 {
                format!("P{ps}")
            } else {
                String::new()
            };

            Some(NvmlTelemetry {
                name,
                temp_c,
                util_percent,
                power_w,
                vram_used_mb,
                vram_total_mb,
                clock_mhz,
                max_clock_mhz,
                pstate,
            })
        } else {
            None
        };
        let _ = (nvml.shutdown)();
        res
    }
}

pub fn is_dgpu_sleeping(paths: &SysfsPaths) -> bool {
    find_nvidia_pci_dir(paths)
        .and_then(|d| read_text(&d.join("power/runtime_status")))
        .as_deref()
        == Some("suspended")
}

pub fn read_gpu_oc_info(paths: &SysfsPaths) -> GpuOcInfo {
    let supported = read_int(&paths.legion().join("issupportgpuoc")).is_some_and(|v| v > 0);
    let enabled = read_int(&paths.legion().join("gpu_oc")) == Some(1);
    let ac_fit = read_int(&paths.legion().join("isacfitforoc")).is_none_or(|v| v != 0);
    let dgpu_sleeping = is_dgpu_sleeping(paths);
    let live_offsets = if supported && !dgpu_sleeping && paths.root == Path::new("/") {
        nvml_get_clock_offsets()
    } else {
        None
    };
    let (offsets_live, core_offset_mhz, mem_offset_mhz) = match live_offsets {
        Some((c, m)) => (true, c, m),
        None => (false, 0, 0),
    };
    GpuOcInfo {
        supported,
        enabled,
        ac_fit,
        offsets_live,
        core_offset_mhz,
        mem_offset_mhz,
    }
}

pub fn read_active_wifi_ssid() -> Option<String> {
    // Query active device connections directly without triggering a Wi-Fi scan list lookup.
    let out = Command::new("nmcli")
        .args(["-t", "-f", "TYPE,STATE,CONNECTION", "dev"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(rest) = line.strip_prefix("wifi:connected:")
            && !rest.is_empty()
        {
            return Some(rest.to_owned());
        }
    }
    None
}

pub fn send_desktop_notification(title: &str, body: &str, icon: Option<&Path>) {
    let mut cmd = Command::new("notify-send");
    cmd.args([
        "-a",
        "Lenovo Legion Toolkit",
        "-t",
        "2500",
        "-h",
        "string:x-canonical-private-synchronous:llt-loq-osd",
    ]);
    if let Some(ic) = icon
        && ic.exists()
    {
        cmd.arg("-i").arg(ic);
    }
    cmd.args([title, body]);
    let _ = cmd.output();
}

pub fn read_mic_muted() -> Option<bool> {
    let out = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).contains("[MUTED]"))
}

pub fn set_mic_muted(muted: bool) -> (bool, String) {
    match Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", if muted { "1" } else { "0" }])
        .output()
    {
        Ok(out) if out.status.success() => (
            true,
            if muted { "Microphone muted" } else { "Microphone active" }.to_owned(),
        ),
        Ok(out) => (
            false,
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        ),
        Err(e) => (false, format!("wpctl failed: {e}")),
    }
}

#[derive(Debug, Clone)]
pub struct MachineInfo {
    pub model: String,
    pub product_name: String,
    pub bios: String,
    pub kernel: String,
    pub legion_module: String,
}

pub fn read_machine_info(paths: &SysfsPaths) -> MachineInfo {
    let kernel = read_text(&paths.proc().join("sys/kernel/osrelease"))
        .unwrap_or_else(|| "Linux".to_owned());
    MachineInfo {
        model: read_text(&paths.dmi().join("product_version")).unwrap_or_else(|| "Unknown".to_owned()),
        product_name: read_text(&paths.dmi().join("product_name")).unwrap_or_else(|| "Unknown".to_owned()),
        bios: read_text(&paths.dmi().join("bios_version")).unwrap_or_else(|| "Unknown".to_owned()),
        kernel,
        legion_module: if paths.legion().is_dir() { "Loaded" } else { "Not loaded" }.to_owned(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuProcess {
    pub pid: u32,
    pub name: String,
    pub memory_mb: Option<u32>,
    pub protected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuState {
    Active,
    Sleeping,
    Unavailable,
}

#[derive(Debug, Clone)]
pub struct GpuInfo {
    pub state: GpuState,
    pub name: String,
    pub temp_c: Option<u32>,
    pub util_percent: Option<u32>,
    pub power_w: Option<f64>,
    pub vram_used_mb: Option<u32>,
    pub vram_total_mb: Option<u32>,
    pub clock_mhz: Option<u32>,
    pub max_clock_mhz: Option<u32>,
    pub pstate: String,
    pub process_entries: Vec<GpuProcess>,
    pub rtd3_status: String,
}

impl Default for GpuInfo {
    fn default() -> Self {
        Self {
            state: GpuState::Unavailable,
            name: "NVIDIA dGPU".to_owned(),
            temp_c: None,
            util_percent: None,
            power_w: None,
            vram_used_mb: None,
            vram_total_mb: None,
            clock_mhz: None,
            max_clock_mhz: None,
            pstate: String::new(),
            process_entries: Vec::new(),
            rtd3_status: String::new(),
        }
    }
}

pub fn read_nvidia_rtd3_status(paths: &SysfsPaths) -> String {
    if paths.root == Path::new("/") {
        return NVIDIA_RTD3_CACHE
            .get_or_init(|| read_nvidia_rtd3_uncached(paths))
            .clone();
    }
    read_nvidia_rtd3_uncached(paths)
}

fn read_nvidia_rtd3_uncached(paths: &SysfsPaths) -> String {
    let gpus_dir = paths.proc().join("driver/nvidia/gpus");
    if let Ok(entries) = fs::read_dir(gpus_dir) {
        let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        dirs.sort();
        for d in dirs {
            if let Some(txt) = read_text(&d.join("power")) {
                for line in txt.lines() {
                    if let Some(rest) = line.strip_prefix("Runtime D3 status:") {
                        return rest.trim().to_owned();
                    }
                }
            }
        }
    }
    "Unknown".to_owned()
}

pub fn find_nvidia_pci_dir(paths: &SysfsPaths) -> Option<PathBuf> {
    if paths.root == Path::new("/") {
        return NVIDIA_PCI_CACHE
            .get_or_init(|| find_nvidia_pci_dir_uncached(paths))
            .clone();
    }
    find_nvidia_pci_dir_uncached(paths)
}

fn find_nvidia_pci_dir_uncached(paths: &SysfsPaths) -> Option<PathBuf> {
    let entries = fs::read_dir(paths.pci_devices()).ok()?;
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    dirs.sort();
    dirs.into_iter().find(|d| {
        read_text(&d.join("vendor")).as_deref() == Some("0x10de")
            && read_text(&d.join("class")).is_some_and(|c| c.starts_with("0x03"))
    })
}

pub fn parse_gpu_processes(compute_csv: &str, pmon_out: &str) -> Vec<GpuProcess> {
    let mut by_pid: BTreeMap<u32, GpuProcess> = BTreeMap::new();
    for line in compute_csv.lines() {
        let cols: Vec<&str> = line.split(',').map(str::trim).collect();
        if cols.len() >= 2
            && let Ok(pid) = cols[0].parse::<u32>()
        {
            let name = Path::new(cols[1])
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(cols[1])
                .to_owned();
            let memory_mb = cols.get(2).and_then(|s| s.parse::<f64>().ok()).map(|v| v as u32);
            let protected = PROTECTED_GPU_PROCESSES.contains(&name.as_str());
            by_pid.insert(pid, GpuProcess { pid, name, memory_mb, protected });
        }
    }

    for line in pmon_out.lines() {
        let s = line.trim();
        if s.is_empty() || s.starts_with('#') {
            continue;
        }
        let mut it = s.split_whitespace();
        let Some(_gpu) = it.next() else { continue };
        let Some(pid_str) = it.next() else { continue };
        let Ok(pid) = pid_str.parse::<u32>() else { continue };
        // Skip 7 numeric/type columns: type sm mem enc dec jpg ofa
        let mut ok = true;
        for _ in 0..7 {
            if it.next().is_none() {
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        let cmd_parts: Vec<&str> = it.collect();
        if cmd_parts.is_empty() {
            continue;
        }
        let raw_name = cmd_parts.join(" ");
        let name = Path::new(raw_name.trim())
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(raw_name.trim())
            .to_owned();
        if name != "-" {
            let protected = PROTECTED_GPU_PROCESSES.contains(&name.as_str());
            by_pid.entry(pid).or_insert(GpuProcess {
                pid,
                name,
                memory_mb: None,
                protected,
            });
        }
    }

    let mut entries: Vec<GpuProcess> = by_pid.into_values().collect();
    entries.sort_by(|a, b| {
        a.protected
            .cmp(&b.protected)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    entries
}

pub fn read_gpu_info(paths: &SysfsPaths) -> GpuInfo {
    read_gpu_info_ex(paths, true)
}

static LAST_GPU_NAME: Mutex<Option<String>> = Mutex::new(None);

fn cache_gpu_name(name: &str) {
    if !name.is_empty()
        && let Ok(mut g) = LAST_GPU_NAME.lock()
    {
        *g = Some(name.to_owned());
    }
}

fn cached_gpu_name() -> String {
    LAST_GPU_NAME
        .lock()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_else(|| "NVIDIA dGPU".to_owned())
}

/// Polls NVIDIA telemetry without waking D3cold. Uses direct NVML when available (0 subprocesses
/// when `include_pmon = false`) and falls back to `nvidia-smi` if NVML is unavailable.
pub fn read_gpu_info_ex(paths: &SysfsPaths, include_pmon: bool) -> GpuInfo {
    if is_dgpu_sleeping(paths) {
        return GpuInfo {
            state: GpuState::Sleeping,
            name: cached_gpu_name(),
            rtd3_status: "Enabled (D3cold)".to_owned(),
            ..GpuInfo::default()
        };
    }

    let telemetry = if paths.root == Path::new("/") {
        nvml_read_gpu_telemetry()
    } else {
        None
    }
    .or_else(|| {
        let out = Command::new("nvidia-smi")
            .args([
                "--query-gpu=name,temperature.gpu,utilization.gpu,power.draw,memory.used,memory.total,clocks.gr,clocks.max.gr,pstate",
                "--format=csv,noheader,nounits",
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let first_line = stdout.lines().next()?;
        let parts: Vec<&str> = first_line.split(',').map(str::trim).collect();
        if parts.len() < 9 {
            return None;
        }
        let to_u32 = |s: &str| s.parse::<f64>().ok().map(|v| v.round() as u32);
        let to_f64 = |s: &str| s.parse::<f64>().ok().map(|v| (v * 10.0).round() / 10.0);
        Some(NvmlTelemetry {
            name: parts[0].replace("NVIDIA ", ""),
            temp_c: to_u32(parts[1]),
            util_percent: to_u32(parts[2]),
            power_w: to_f64(parts[3]),
            vram_used_mb: to_u32(parts[4]),
            vram_total_mb: to_u32(parts[5]),
            clock_mhz: to_u32(parts[6]),
            max_clock_mhz: to_u32(parts[7]),
            pstate: parts[8].to_owned(),
        })
    });

    let Some(t) = telemetry else {
        return GpuInfo::default();
    };
    cache_gpu_name(&t.name);

    let comp_csv = if include_pmon {
        Command::new("nvidia-smi")
            .args(["--query-compute-apps=pid,process_name,used_memory", "--format=csv,noheader,nounits"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let pmon_out = if include_pmon {
        Command::new("nvidia-smi")
            .args(["pmon", "-c", "1"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };

    GpuInfo {
        state: GpuState::Active,
        name: t.name,
        temp_c: t.temp_c,
        util_percent: t.util_percent,
        power_w: t.power_w,
        vram_used_mb: t.vram_used_mb,
        vram_total_mb: t.vram_total_mb,
        clock_mhz: t.clock_mhz,
        max_clock_mhz: t.max_clock_mhz,
        pstate: t.pstate,
        process_entries: if include_pmon {
            parse_gpu_processes(&comp_csv, &pmon_out)
        } else {
            Vec::new()
        },
        rtd3_status: read_nvidia_rtd3_status(paths),
    }
}

pub fn kill_dgpu_processes_with<F>(info: &GpuInfo, mut kill_fn: F) -> (bool, String)
where
    F: FnMut(u32) -> Result<(), String>,
{
    match info.state {
        GpuState::Sleeping => return (true, "Discrete GPU is already Powered Off (D3cold)".to_owned()),
        GpuState::Unavailable => return (false, "Discrete GPU is unavailable".to_owned()),
        GpuState::Active => {}
    }

    let my_pid = std::process::id();
    let targets: Vec<&GpuProcess> = info
        .process_entries
        .iter()
        .filter(|p| !p.protected && p.pid != my_pid)
        .collect();
    if targets.is_empty() {
        let protected: Vec<&str> = info
            .process_entries
            .iter()
            .filter(|p| p.protected)
            .map(|p| p.name.as_str())
            .collect();
        return if protected.is_empty() {
            (true, "No active apps holding the discrete GPU".to_owned())
        } else {
            (true, format!("No user apps to kill (protected: {})", protected.join(", ")))
        };
    }

    let mut killed = Vec::new();
    let mut failed = Vec::new();
    for proc in targets {
        match kill_fn(proc.pid) {
            Ok(()) => killed.push(format!("{} ({})", proc.name, proc.pid)),
            Err(e) => failed.push(format!("{}: {e}", proc.name)),
        }
    }
    if killed.is_empty() && !failed.is_empty() {
        return (false, format!("Could not terminate dGPU apps: {}", failed.join("; ")));
    }
    let mut msg = format!("Sent SIGTERM to {} dGPU app(s): {}", killed.len(), killed.join(", "));
    if !failed.is_empty() {
        msg.push_str(&format!(" (skipped: {})", failed.join(", ")));
    }
    (true, msg)
}

pub fn kill_dgpu_processes(paths: &SysfsPaths) -> (bool, String) {
    let info = read_gpu_info(paths);
    kill_dgpu_processes_with(&info, |pid| {
        // SAFETY: sending SIGTERM to an unprivileged user PID; kernel enforces UID permissions.
        let rc = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
        if rc == 0 {
            Ok(())
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                Ok(())
            } else {
                Err(err.to_string())
            }
        }
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayMode {
    pub mode_id: String,
    pub width: u32,
    pub height: u32,
    pub refresh_hz: f64,
    pub current: bool,
}

impl DisplayMode {
    pub fn rounded_hz(&self) -> u32 {
        self.refresh_hz.round() as u32
    }
}

#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub output_name: String,
    pub current_mode: Option<DisplayMode>,
    pub same_res_modes: Vec<DisplayMode>,
    pub all_modes: Vec<DisplayMode>,
    pub scale: f64,
}

impl DisplayInfo {
    pub fn unique_resolutions(&self) -> Vec<(u32, u32)> {
        let mut seen: Vec<(u32, u32)> = Vec::new();
        for m in &self.all_modes {
            let pair = (m.width, m.height);
            if !seen.contains(&pair) {
                seen.push(pair);
            }
        }
        seen.sort_by_key(|a| std::cmp::Reverse((a.0 * a.1, a.0)));
        seen
    }
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for ch in chars.by_ref() {
                if ch == 'm' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse_kscreen_output(raw: &str) -> Option<DisplayInfo> {
    let clean = strip_ansi(raw);
    let mut current_output: Option<String> = None;
    let mut outputs: BTreeMap<String, Vec<DisplayMode>> = BTreeMap::new();
    let mut scales: BTreeMap<String, f64> = BTreeMap::new();

    for line in clean.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Output:") {
            let mut toks = rest.split_whitespace();
            let _num = toks.next();
            if let Some(name) = toks.next() {
                current_output = Some(name.to_owned());
                outputs.entry(name.to_owned()).or_default();
            }
            continue;
        }
        let Some(ref out_name) = current_output else { continue };
        if let Some(rest) = trimmed.strip_prefix("Modes:") {
            for tok in rest.split_whitespace() {
                let Some((id, tail)) = tok.split_once(':') else { continue };
                let Some((dims, hz_flags)) = tail.split_once('@') else { continue };
                let Some((w_s, h_s)) = dims.split_once('x') else { continue };
                let current = hz_flags.contains('*');
                let hz_clean = hz_flags.trim_end_matches(['*', '!']);
                if let (Ok(width), Ok(height), Ok(refresh_hz)) =
                    (w_s.parse::<u32>(), h_s.parse::<u32>(), hz_clean.parse::<f64>())
                {
                    outputs.entry(out_name.clone()).or_default().push(DisplayMode {
                        mode_id: id.to_owned(),
                        width,
                        height,
                        refresh_hz,
                        current,
                    });
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("Scale:")
            && let Ok(sc) = rest.trim().parse::<f64>()
        {
            scales.insert(out_name.clone(), sc);
        }
    }

    if outputs.is_empty() {
        return None;
    }
    let chosen = outputs
        .keys()
        .find(|k| k.starts_with("eDP"))
        .or_else(|| outputs.iter().find(|(_, v)| !v.is_empty()).map(|(k, _)| k))?
        .clone();
    let all_modes = outputs.remove(&chosen).unwrap_or_default();
    let scale = scales.get(&chosen).copied().unwrap_or(1.0);
    let current_mode = all_modes
        .iter()
        .find(|m| m.current)
        .or_else(|| all_modes.first())
        .cloned();
    let mut same_res_modes: Vec<DisplayMode> = match &current_mode {
        Some(cur) => all_modes
            .iter()
            .filter(|m| m.width == cur.width && m.height == cur.height)
            .cloned()
            .collect(),
        None => Vec::new(),
    };
    same_res_modes.sort_by(|a, b| b.refresh_hz.total_cmp(&a.refresh_hz));

    Some(DisplayInfo {
        output_name: chosen,
        current_mode,
        same_res_modes,
        all_modes,
        scale,
    })
}

fn kscreen_env() -> Option<BTreeMap<String, String>> {
    let mut env_map: BTreeMap<String, String> = env::vars().collect();
    // SAFETY: getuid() is always safe to call.
    let uid = unsafe { libc::getuid() };
    let runtime_dir = env_map
        .get("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));

    if let Some(wl) = env_map.get("WAYLAND_DISPLAY")
        && !wl.is_empty()
        && runtime_dir.join(wl).exists()
    {
        env_map.entry("QT_QPA_PLATFORM".to_owned()).or_insert_with(|| "wayland".to_owned());
        return Some(env_map);
    }

    if let Ok(entries) = fs::read_dir(&runtime_dir) {
        let mut socks: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        socks.sort();
        for sock in socks {
            let Some(name) = sock.file_name().and_then(|s| s.to_str()) else { continue };
            if name.starts_with("wayland-")
                && !name.ends_with(".lock")
                && sock.metadata().is_ok_and(|m| m.file_type().is_socket())
            {
                env_map.insert("WAYLAND_DISPLAY".to_owned(), name.to_owned());
                env_map.insert("QT_QPA_PLATFORM".to_owned(), "wayland".to_owned());
                return Some(env_map);
            }
        }
    }

    if env_map.get("DISPLAY").is_some_and(|s| !s.is_empty()) {
        return Some(env_map);
    }
    None
}

fn run_kscreen(args: &[&str]) -> Result<String, String> {
    let env_map = kscreen_env().ok_or_else(|| "Wayland display session not ready".to_owned())?;
    let out = Command::new("kscreen-doctor")
        .args(args)
        .env_clear()
        .envs(&env_map)
        .output()
        .map_err(|e| format!("kscreen-doctor failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if err.is_empty() { "kscreen-doctor failed".to_owned() } else { err });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn read_display_info() -> Option<DisplayInfo> {
    let stdout = run_kscreen(&["-o"]).ok()?;
    parse_kscreen_output(&stdout)
}

pub fn set_refresh_rate_hz(target_hz: u32) -> (bool, String) {
    let Some(info) = read_display_info() else {
        return (false, "No configurable KDE Wayland display found".to_owned());
    };
    let Some(best) = info
        .same_res_modes
        .iter()
        .min_by(|a, b| (a.refresh_hz - target_hz as f64).abs().total_cmp(&(b.refresh_hz - target_hz as f64).abs()))
    else {
        return (false, "No display modes found".to_owned());
    };
    if (best.refresh_hz - target_hz as f64).abs() > 5.0 {
        let avail: Vec<String> = info.same_res_modes.iter().map(|m| format!("{}Hz", m.rounded_hz())).collect();
        return (false, format!("{target_hz}Hz unavailable (available: {})", avail.join(", ")));
    }
    if info.current_mode.as_ref().is_some_and(|c| c.mode_id == best.mode_id) {
        return (true, format!("{} already at {}Hz", info.output_name, best.rounded_hz()));
    }
    let arg = format!("output.{}.mode.{}", info.output_name, best.mode_id);
    match run_kscreen(&[&arg]) {
        Ok(_) => (true, format!("Switched {} to {}Hz", info.output_name, best.rounded_hz())),
        Err(e) => (false, e),
    }
}

pub fn set_refresh_rate_and_persist(target_hz: u32, paths: &SysfsPaths) -> (bool, String) {
    let (ok, msg) = set_refresh_rate_hz(target_hz);
    if ok {
        let mut settings = crate::config::Settings::load(None);
        if settings.persist_refresh_rate {
            if read_ac_online(paths) {
                settings.ac_refresh_rate_hz = target_hz;
            } else {
                settings.battery_refresh_rate_hz = target_hz;
            }
            if let Err(e) = settings.save(None) {
                return (true, format!("{msg} (warning: failed to persist setting: {e})"));
            }
        }
    }
    (ok, msg)
}

pub fn set_resolution(width: u32, height: u32) -> (bool, String) {
    let Some(info) = read_display_info() else {
        return (false, "No configurable KDE Wayland display found".to_owned());
    };
    let cur_hz = info.current_mode.as_ref().map_or(144.0, |m| m.refresh_hz);
    let Some(best) = info
        .all_modes
        .iter()
        .filter(|m| m.width == width && m.height == height)
        .min_by(|a, b| (a.refresh_hz - cur_hz).abs().total_cmp(&(b.refresh_hz - cur_hz).abs()))
    else {
        return (false, format!("Resolution {width}x{height} unavailable"));
    };
    if info.current_mode.as_ref().is_some_and(|c| c.mode_id == best.mode_id) {
        return (true, format!("{} already at {width}x{height}", info.output_name));
    }
    let arg = format!("output.{}.mode.{}", info.output_name, best.mode_id);
    match run_kscreen(&[&arg]) {
        Ok(_) => (true, format!("Switched {} to {width}x{height} @ {}Hz", info.output_name, best.rounded_hz())),
        Err(e) => (false, e),
    }
}

pub fn set_display_scale(scale: f64) -> (bool, String) {
    if !(0.5..=3.0).contains(&scale) {
        return (false, "Scale must be between 0.5 and 3.0".to_owned());
    }
    let Some(info) = read_display_info() else {
        return (false, "No configurable KDE Wayland display found".to_owned());
    };
    let arg = format!("output.{}.scale.{scale}", info.output_name);
    match run_kscreen(&[&arg]) {
        Ok(_) => (true, format!("Set {} scale to {}%", info.output_name, (scale * 100.0).round() as u32)),
        Err(e) => (false, e),
    }
}

pub fn turn_off_screen() -> (bool, String) {
    match run_kscreen(&["--dpms", "off"]) {
        Ok(_) => (true, "Display turned off (DPMS)".to_owned()),
        Err(e) => (false, e),
    }
}

fn read_ppd_active_profile() -> Option<String> {
    let out = Command::new("busctl")
        .args([
            "get-property",
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
            "ActiveProfile",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let trimmed = raw.trim();
    trimmed
        .split('"')
        .nth(1)
        .map(str::to_owned)
}

fn set_ppd_profile(ppd_profile: &str) {
    // Fedora 45+ ships tuned-ppd over UPower D-Bus without the powerprofilesctl CLI.
    let dbus_ok = Command::new("busctl")
        .args([
            "set-property",
            "org.freedesktop.UPower.PowerProfiles",
            "/org/freedesktop/UPower/PowerProfiles",
            "org.freedesktop.UPower.PowerProfiles",
            "ActiveProfile",
            "s",
            ppd_profile,
        ])
        .output()
        .is_ok_and(|o| o.status.success());
    if !dbus_ok {
        let _ = Command::new("powerprofilesctl").args(["set", ppd_profile]).output();
    }
}

/// Syncs tuned-ppd / power-profiles-daemon for the 3 standard ACPI profiles so CPU governor/EPP
/// stays aligned with hardware mode. Never writes PPD *after* `custom` or `max-power`, because
/// tuned's `[acpi] platform_profile=...` hook would overwrite those Lenovo-only modes.
pub fn sync_powerprofilesctl(power_mode: &str, sync_enabled: bool) {
    if !sync_enabled {
        return;
    }
    let target = match power_mode {
        "low-power" => "power-saver",
        "balanced" => "balanced",
        "performance" => "performance",
        _ => return,
    };
    if read_ppd_active_profile().as_deref() == Some(target) {
        return;
    }
    set_ppd_profile(target);
}

pub fn apply_saved_custom_profile(settings: &crate::config::Settings) -> Vec<String> {
    let mut notes = Vec::new();
    if !settings.custom_limits_active.is_empty() {
        let (ok, msg) = set_custom_limits(&settings.custom_limits_active);
        notes.push(format!("limits:{}", if ok { "OK" } else { &msg }));
    }
    if settings.custom_max_fan {
        let (ok, msg) = set_fan_fullspeed(true);
        notes.push(format!("max_fan:{}", if ok { "OK" } else { &msg }));
    } else if !settings.custom_fan_curve.is_empty() {
        let (ok, msg) = set_fan_curve(&settings.custom_fan_curve);
        notes.push(format!("fan_curve:{}", if ok { "OK" } else { &msg }));
    }
    notes
}

pub fn call_helper(args: &[&str]) -> (bool, String) {
    let helper = if Path::new(HELPER_PATH).exists() {
        HELPER_PATH
    } else {
        "llt-loq-helper"
    };
    // SAFETY: geteuid() is always safe to call.
    let is_root = unsafe { libc::geteuid() == 0 };
    let mut cmd = if is_root {
        Command::new(helper)
    } else {
        let mut c = Command::new("pkexec");
        c.arg(helper);
        c
    };
    cmd.args(args);
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            (true, if s.is_empty() { "OK".to_owned() } else { s })
        }
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            let msg = if err.is_empty() {
                String::from_utf8_lossy(&out.stdout).trim().to_owned()
            } else {
                err
            };
            (false, if msg.is_empty() { format!("Helper failed ({})", out.status) } else { msg })
        }
        Err(e) => (false, e.to_string()),
    }
}

pub fn set_power_mode(mode: &str, sync_quiet: bool) -> (bool, String) {
    // If leaving tuned-ppd power-saver (which sets boost=0) directly into Custom/Extreme,
    // lift PPD to balanced first so CPU boost is restored BEFORE writing Custom/Extreme to EC.
    if sync_quiet
        && matches!(mode, "custom" | "max-power")
        && read_ppd_active_profile().as_deref() == Some("power-saver")
    {
        set_ppd_profile("balanced");
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    let (ok, mut msg) = call_helper(&["set-power-mode", mode]);
    if ok {
        sync_powerprofilesctl(mode, sync_quiet);
        if mode == "custom" {
            let settings = crate::config::Settings::load(None);
            let applied = apply_saved_custom_profile(&settings);
            if !applied.is_empty() {
                msg.push_str(&format!(" ({})", applied.join(", ")));
            }
        }
    }
    (ok, msg)
}

pub fn set_battery_mode(mode: &str) -> (bool, String) {
    call_helper(&["set-battery-mode", mode])
}

pub fn set_gpu_working_mode(mode: &str) -> (bool, String) {
    call_helper(&["set-gpu-mode", mode])
}

pub fn set_toggle(name: &str, enabled: bool) -> (bool, String) {
    call_helper(&["set-toggle", name, if enabled { "1" } else { "0" }])
}

pub fn set_custom_limits(limits: &BTreeMap<String, i64>) -> (bool, String) {
    match serde_json::to_string(limits) {
        Ok(json) => call_helper(&["set-custom-limits", &json]),
        Err(e) => (false, e.to_string()),
    }
}

pub fn set_fan_curve(points: &[FanCurvePoint]) -> (bool, String) {
    match serde_json::to_string(points) {
        Ok(json) => call_helper(&["set-fan-curve", &json]),
        Err(e) => (false, e.to_string()),
    }
}

pub fn reset_fan_curve_defaults(mode: &str) -> (bool, String) {
    call_helper(&["reset-fan-curve", mode])
}

pub fn set_fan_fullspeed(enabled: bool) -> (bool, String) {
    call_helper(&["set-fan-fullspeed", if enabled { "1" } else { "0" }])
}

pub fn set_flip_to_start(enabled: bool) -> (bool, String) {
    call_helper(&["set-flip-to-start", if enabled { "1" } else { "0" }])
}

pub fn set_gpu_oc(enabled: bool, core_mhz: i32, mem_mhz: i32) -> (bool, String) {
    let c = core_mhz.clamp(GPU_OC_CORE_MIN, GPU_OC_CORE_MAX).to_string();
    let m = mem_mhz.clamp(GPU_OC_MEM_MIN, GPU_OC_MEM_MAX).to_string();
    call_helper(&["set-gpu-oc", if enabled { "1" } else { "0" }, &c, &m])
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_file(path: PathBuf, text: &str) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).expect("mkdir");
        }
        fs::write(path, text).expect("write");
    }

    #[test]
    fn sysfs_reads_and_kscreen_parse() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());
        write_file(p.platform_profile_choices(), "low-power balanced performance max-power custom\n");
        write_file(p.platform_profile(), "balanced\n");
        write_file(p.power_supply().join("ACAD/type"), "Mains\n");
        write_file(p.power_supply().join("ACAD/online"), "1\n");
        write_file(p.power_supply().join("BAT1/type"), "Battery\n");
        write_file(p.power_supply().join("BAT1/capacity"), "78\n");
        write_file(p.power_supply().join("BAT1/energy_full"), "60510000\n");
        write_file(p.power_supply().join("BAT1/energy_full_design"), "60000000\n");
        write_file(p.legion().join("battery_conservation"), "1\n");
        write_file(p.legion().join("gsync"), "1\n");
        write_file(p.legion().join("igpumode"), "2\n");

        let (cur, choices) = read_power_mode(&p);
        assert_eq!(cur, "balanced");
        assert!(choices.contains(&"custom".to_owned()));
        assert_eq!(read_gpu_working_mode(&p), Some("hybrid-auto"));

        let bat = read_battery(&p);
        assert_eq!(bat.percent, Some(78));
        assert!(bat.ac_online);
        assert_eq!(bat.mode(), "conservation");
        assert_eq!(bat.health_percent, Some(100.9));

        let sample = "\x1b[01;32mOutput: \x1b[0;0m1 eDP-1 uuid\n\tModes: 1:1920x1080@144.00*! 2:1920x1080@60.00 3:1280x720@144.00\n\tScale: 1.25\n";
        let disp = parse_kscreen_output(sample).expect("parse");
        assert_eq!(disp.output_name, "eDP-1");
        assert_eq!(disp.scale, 1.25);
        assert_eq!(disp.unique_resolutions(), vec![(1920, 1080), (1280, 720)]);
        assert_eq!(disp.current_mode.as_ref().map(DisplayMode::rounded_hz), Some(144));

        // Linux 7.3+ uses lenovo-wmi-other-0 firmware-attributes directory name
        write_file(
            p.root.join("sys/class/firmware-attributes/lenovo-wmi-other-0/attributes/ppt_pl1_spl/min_value"),
            "50\n",
        );
        write_file(
            p.root.join("sys/class/firmware-attributes/lenovo-wmi-other-0/attributes/ppt_pl1_spl/max_value"),
            "85\n",
        );
        write_file(
            p.root.join("sys/class/firmware-attributes/lenovo-wmi-other-0/attributes/ppt_pl1_spl/default_value"),
            "55\n",
        );
        let limits = read_wmi_limits(&p);
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].key, "ppt_pl1_spl");
        assert_eq!(limits[0].default_value, 55);
        assert_eq!(limits[0].current, None);

        // Brightness, wpctl volume parsing, and /proc process detection
        write_file(p.backlight().join("nvidia_wmi_ec_backlight/brightness"), "400\n");
        write_file(p.backlight().join("nvidia_wmi_ec_backlight/max_brightness"), "800\n");
        assert_eq!(read_brightness_percent(&p), Some(50));
        assert_eq!(parse_wpctl_volume("Volume: 0.65"), Some((65, false)));
        assert_eq!(parse_wpctl_volume("Volume: 0.40 [MUTED]"), Some((40, true)));
        write_file(p.proc().join("777/comm"), "steamwebhelper\n");
        assert!(is_process_running(&p, "steam"));
        assert!(!is_process_running(&p, "notrunning"));

        // Long >15-char binary and Proton/Wine .exe detection via /proc/<pid>/cmdline
        write_file(p.proc().join("888/comm"), "wine64-preloade\n");
        fs::write(
            p.proc().join("888/cmdline"),
            b"/usr/bin/wine64-preloader\0Z:\\Games\\Cyberpunk2077.exe\0--skipStartScreen\0",
        )
        .expect("cmdline");
        assert!(is_process_running(&p, "Cyberpunk2077.exe"));

        // USB-C PD charger detection when ACAD is offline
        write_file(p.power_supply().join("ACAD/online"), "0\n");
        write_file(p.power_supply().join("ucsi-source-psy-USBC000:001/type"), "USB\n");
        write_file(p.power_supply().join("ucsi-source-psy-USBC000:001/online"), "1\n");
        assert!(read_ac_online(&p));
        assert!(read_battery(&p).ac_online);

        // Flip to Start UEFI bytes, key locks, airplane mode, external display, lid
        fs::create_dir_all(p.flip_to_start().parent().expect("parent")).expect("mkdir");
        fs::write(p.flip_to_start(), build_flip_to_start_bytes(true)).expect("efivar");
        assert_eq!(read_flip_to_start(&p), Some(true));
        assert_eq!(parse_flip_to_start_bytes(&build_flip_to_start_bytes(false)), Some(false));

        write_file(p.leds().join("input3::capslock/brightness"), "1\n");
        write_file(p.leds().join("input3::numlock/brightness"), "0\n");
        assert_eq!(read_key_locks(&p), (Some(true), Some(false)));

        write_file(p.rfkill().join("rfkill0/type"), "wlan\n");
        write_file(p.rfkill().join("rfkill0/soft"), "1\n");
        assert_eq!(read_airplane_mode(&p), Some(true));

        write_file(p.drm().join("card1-eDP-1/status"), "connected\n");
        write_file(p.drm().join("card1-HDMI-A-1/status"), "disconnected\n");
        assert!(!read_external_display_connected(&p));
        write_file(p.drm().join("card1-HDMI-A-1/status"), "connected\n");
        assert!(read_external_display_connected(&p));

        write_file(p.proc().join("acpi/button/lid/LID0/state"), "state:      closed\n");
        assert!(read_lid_closed(&p));
    }

    #[test]
    fn gpu_process_parsing_and_safe_kill_protects_compositor() {
        let comp = "1810, /usr/bin/kwin_wayland, 6\n4321, /usr/bin/python3, 128\n";
        let pmon = "# gpu pid type sm mem enc dec jpg ofa command\n 0 1810 C+G - - - - - - kwin_wayland\n 0 9999 G 12 4 - - - - Cyberpunk 2077\n";
        let entries = parse_gpu_processes(comp, pmon);
        assert_eq!(entries.len(), 3);
        assert!(entries.iter().find(|p| p.name == "kwin_wayland").expect("kwin").protected);
        assert!(!entries.iter().find(|p| p.name == "Cyberpunk 2077").expect("cp").protected);

        let info = GpuInfo {
            state: GpuState::Active,
            process_entries: entries,
            ..GpuInfo::default()
        };
        let mut killed = Vec::new();
        let (ok, msg) = kill_dgpu_processes_with(&info, |pid| {
            killed.push(pid);
            Ok(())
        });
        assert!(ok);
        killed.sort();
        assert_eq!(killed, vec![4321, 9999]);
        assert!(!msg.contains("kwin_wayland"));

        // Protected-only and sleeping states must never kill anything
        let only_kwin = GpuInfo {
            state: GpuState::Active,
            process_entries: vec![GpuProcess { pid: 1810, name: "kwin_wayland".to_owned(), memory_mb: Some(6), protected: true }],
            ..GpuInfo::default()
        };
        let mut killed2 = Vec::new();
        let (ok2, msg2) = kill_dgpu_processes_with(&only_kwin, |pid| {
            killed2.push(pid);
            Ok(())
        });
        assert!(ok2);
        assert!(killed2.is_empty());
        assert!(msg2.contains("protected"));

        let sleeping = GpuInfo { state: GpuState::Sleeping, ..GpuInfo::default() };
        let (ok3, msg3) = kill_dgpu_processes_with(&sleeping, |_| panic!("must not kill when sleeping"));
        assert!(ok3);
        assert!(msg3.contains("D3cold"));
    }

    #[test]
    fn gpu_d3cold_sysfs_returns_sleeping_without_nvidia_smi() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());
        write_file(p.pci_devices().join("0000:01:00.0/vendor"), "0x10de\n");
        write_file(p.pci_devices().join("0000:01:00.0/class"), "0x030000\n");
        write_file(p.pci_devices().join("0000:01:00.0/power/runtime_status"), "suspended\n");
        let info = read_gpu_info(&p);
        assert_eq!(info.state, GpuState::Sleeping);
        assert_ne!(info.name, "GeForce RTX 5050 Laptop GPU");
    }

    #[test]
    fn telemetry_reads_multicore_clocks_numeric_hwmon_board_temp_cpu_util_and_battery_fallback() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());

        // Multi-core cpufreq: cpu0 parked at 0.80 GHz while cpu1 boosts to 3.80 GHz
        write_file(p.cpus().join("cpu0/cpufreq/scaling_cur_freq"), "800000\n");
        write_file(p.cpus().join("cpu1/cpufreq/scaling_cur_freq"), "3800000\n");

        // Frozen acpitz 27800 mC stub must be ignored in favor of live SEN2 thermal zone
        write_file(p.hwmon().join("hwmon1/name"), "acpitz\n");
        write_file(p.hwmon().join("hwmon1/temp1_input"), "27800\n");
        write_file(p.thermal().join("thermal_zone2/type"), "SEN2\n");
        write_file(p.thermal().join("thermal_zone2/temp"), "45200\n");

        // Numeric hwmon sort: hwmon2 must sort before hwmon10
        write_file(p.hwmon().join("hwmon10/name"), "nvme\n");
        write_file(p.hwmon().join("hwmon10/temp1_input"), "49000\n");
        write_file(p.hwmon().join("hwmon2/name"), "nvme\n");
        write_file(p.hwmon().join("hwmon2/temp1_input"), "41000\n");

        // RAM GiB calculation
        write_file(
            p.proc().join("meminfo"),
            "MemTotal:       28419888 kB\nMemAvailable:   19833252 kB\n",
        );

        let m = read_system_metrics(&p);
        assert_eq!(m.cpu_clock_ghz, Some(3.8));
        assert_eq!(m.cpu_avg_clock_ghz, Some(2.3));
        assert_eq!(m.pch_temp_c, Some(45.2));
        assert_eq!(m.disk_temps_c, vec![41.0, 49.0]);
        assert_eq!(m.ram_total_gb, Some(27.1));
        assert_eq!(m.ram_used_gb, Some(8.2));

        // CPU util: first sample -> None, valid delta -> 50%, tiny delta -> keeps 50% instead of 0%
        let mut st = None;
        assert_eq!(compute_cpu_util("cpu  100 0 0 100 0 0 0 0\n", &mut st), None);
        assert_eq!(compute_cpu_util("cpu  150 0 0 150 0 0 0 0\n", &mut st), Some(50));
        assert_eq!(compute_cpu_util("cpu  151 0 0 151 0 0 0 0\n", &mut st), Some(50));

        // Battery fallback to current_now * voltage_now when power_now is missing
        write_file(p.power_supply().join("BAT0/type"), "Battery\n");
        write_file(p.power_supply().join("BAT0/status"), "Discharging\n");
        write_file(p.power_supply().join("BAT0/current_now"), "1500000\n");
        write_file(p.power_supply().join("BAT0/voltage_now"), "12000000\n");
        let bat = read_battery(&p);
        assert_eq!(bat.power_w, Some(-18.0));

        // Exact fan PWM <-> RPM roundtrip matching legion-laptop.c FAN_SPEED_UNIT_RPM_HUNDRED (10000 max)
        for rpm in [0, 1100, 2000, 3300, 3600, 5000, 5500] {
            let pwm = fan_rpm_to_pwm(rpm, 10_000);
            assert_eq!(fan_pwm_to_rpm(pwm, 10_000), rpm);
        }
    }
}
