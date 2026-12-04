//! Atomic JSON settings persistence and XDG autostart management.

use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::hardware::FanCurvePoint;
use crate::keyboard_rgb::SpectrumEffectLayer;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", content = "value")]
pub enum RuleTrigger {
    ProcessRunning(String),
    WifiConnected(String),
    OnAc,
    OnBattery,
    TimeWindow { start_hhmm: u16, end_hhmm: u16 },
    BatteryBelow(u8),
    ExternalDisplayConnected,
    LidClosed,
}

impl RuleTrigger {
    pub fn label(&self) -> String {
        match self {
            Self::ProcessRunning(p) => format!("Process: {p}"),
            Self::WifiConnected(s) => format!("Wi-Fi: {s}"),
            Self::OnAc => "On AC Power".to_owned(),
            Self::OnBattery => "On Battery".to_owned(),
            Self::TimeWindow { start_hhmm, end_hhmm } => {
                format!(
                    "Time: {:02}:{:02}-{:02}:{:02}",
                    start_hhmm / 100,
                    start_hhmm % 100,
                    end_hhmm / 100,
                    end_hhmm % 100
                )
            }
            Self::BatteryBelow(pct) => format!("Battery <= {pct}%"),
            Self::ExternalDisplayConnected => "External Display".to_owned(),
            Self::LidClosed => "Lid Closed".to_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AutomationRule {
    pub name: String,
    pub enabled: bool,
    pub trigger: RuleTrigger,
    pub power_mode: Option<String>,
    pub refresh_rate_hz: Option<u32>,
    pub brightness_pct: Option<u8>,
    pub rgb_brightness: Option<u8>,
    pub rgb_profile: Option<u8>,
    pub battery_mode: Option<String>,
    pub max_fan: Option<bool>,
    pub mic_muted: Option<bool>,
    pub speaker_muted: Option<bool>,
    pub revert_on_exit: bool,
}

impl Default for AutomationRule {
    fn default() -> Self {
        Self {
            name: String::new(),
            enabled: true,
            trigger: RuleTrigger::ProcessRunning(String::new()),
            power_mode: None,
            refresh_rate_hz: None,
            brightness_pct: None,
            rgb_brightness: None,
            rgb_profile: None,
            battery_mode: None,
            max_fan: None,
            mic_muted: None,
            speaker_muted: None,
            revert_on_exit: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum OsdPosition {
    #[default]
    BottomCenter,
    BottomRight,
    TopCenter,
    TopRight,
    Center,
}

impl OsdPosition {
    pub const ALL: [Self; 5] = [
        Self::BottomCenter,
        Self::BottomRight,
        Self::TopCenter,
        Self::TopRight,
        Self::Center,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::BottomCenter => "Bottom Center",
            Self::BottomRight => "Bottom Right",
            Self::TopCenter => "Top Center",
            Self::TopRight => "Top Right",
            Self::Center => "Center",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub automation_enabled: bool,
    pub persist_refresh_rate: bool,
    pub ac_refresh_rate_hz: u32,
    pub battery_refresh_rate_hz: u32,
    pub sync_quiet_power_saver: bool,
    pub auto_power_mode: bool,
    pub ac_power_mode: String,
    pub battery_power_mode: String,
    pub minimize_to_tray: bool,
    pub notify_power_mode: bool,
    pub osd_position: OsdPosition,
    pub osd_duration_ms: u32,
    pub gpu_oc_enabled: bool,
    pub gpu_oc_core_mhz: i32,
    pub gpu_oc_mem_mhz: i32,
    pub custom_limits_active: BTreeMap<String, i64>,
    pub custom_fan_curve: Vec<FanCurvePoint>,
    pub custom_max_fan: bool,
    pub custom_presets: BTreeMap<String, BTreeMap<String, i64>>,
    pub rules: Vec<AutomationRule>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            automation_enabled: true,
            persist_refresh_rate: true,
            ac_refresh_rate_hz: 144,
            battery_refresh_rate_hz: 60,
            sync_quiet_power_saver: true,
            auto_power_mode: false,
            ac_power_mode: "balanced".to_owned(),
            battery_power_mode: "low-power".to_owned(),
            minimize_to_tray: true,
            notify_power_mode: true,
            osd_position: OsdPosition::BottomCenter,
            osd_duration_ms: 2000,
            gpu_oc_enabled: false,
            gpu_oc_core_mhz: 0,
            gpu_oc_mem_mhz: 0,
            custom_limits_active: BTreeMap::new(),
            custom_fan_curve: Vec::new(),
            custom_max_fan: false,
            custom_presets: BTreeMap::new(),
            rules: Vec::new(),
        }
    }
}

/// Returns a per-UID path in `$XDG_RUNTIME_DIR` (falling back to `/tmp`) for private sockets/locks.
pub fn runtime_user_path(prefix: &str, ext: &str) -> PathBuf {
    // SAFETY: getuid() is always safe to call.
    let uid = unsafe { libc::getuid() };
    let base = env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join(format!("{prefix}-{uid}.{ext}"))
}

fn xdg_config_home() -> PathBuf {
    if let Ok(dir) = env::var("XDG_CONFIG_HOME")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    home_dir().join(".config")
}

pub fn home_dir() -> PathBuf {
    env::var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"))
}

pub fn default_config_path() -> PathBuf {
    xdg_config_home().join("llt-loq/settings.json")
}

pub fn rgb_profile_path(profile: u8) -> PathBuf {
    xdg_config_home().join(format!("llt-loq/rgb-profile-{profile}.json"))
}

pub fn save_rgb_profile(profile: u8, layers: &[SpectrumEffectLayer], path: Option<&Path>) -> Result<PathBuf, String> {
    let target = path.map_or_else(|| rgb_profile_path(profile), Path::to_path_buf);
    let payload = serde_json::to_string_pretty(layers)
        .map_err(|e| format!("serialize RGB profile failed: {e}"))?
        + "\n";
    atomic_write(&target, payload.as_bytes())?;
    Ok(target)
}

pub fn load_rgb_profile(profile: u8, path: Option<&Path>) -> Result<Vec<SpectrumEffectLayer>, String> {
    let target = path.map_or_else(|| rgb_profile_path(profile), Path::to_path_buf);
    let raw = fs::read_to_string(&target)
        .map_err(|e| format!("no saved RGB profile {profile} ({e})"))?;
    serde_json::from_str(&raw).map_err(|e| format!("invalid RGB profile JSON: {e}"))
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn atomic_write(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target.parent().ok_or_else(|| "invalid target path".to_owned())?;
    fs::create_dir_all(parent).map_err(|e| format!("create config dir failed: {e}"))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".tmp.{}.{seq}.{}",
        std::process::id(),
        target.file_name().and_then(|s| s.to_str()).unwrap_or("file")
    ));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(format!("write failed: {e}"));
    }
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("atomic replace failed: {e}")
    })
}

pub fn default_autostart_path() -> PathBuf {
    xdg_config_home().join("autostart/llt-loq.desktop")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutostartMode {
    Disabled,
    Minimized,
    Window,
}

impl AutostartMode {
    pub const ALL: [Self; 3] = [Self::Disabled, Self::Minimized, Self::Window];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Minimized => "minimized",
            Self::Window => "window",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Minimized => "Enabled (minimized)",
            Self::Window => "Enabled (show window)",
        }
    }
}

pub fn get_autostart_mode(path: Option<&Path>) -> AutostartMode {
    let target = path.map_or_else(default_autostart_path, Path::to_path_buf);
    let Ok(text) = fs::read_to_string(&target) else {
        return AutostartMode::Disabled;
    };
    if text.contains("--minimized") {
        AutostartMode::Minimized
    } else {
        AutostartMode::Window
    }
}

pub fn set_autostart_mode(
    mode: AutostartMode,
    path: Option<&Path>,
    exec_bin: Option<&Path>,
    icon_path: Option<&Path>,
) -> Result<String, String> {
    let target = path.map_or_else(default_autostart_path, Path::to_path_buf);
    if mode == AutostartMode::Disabled {
        if target.exists() {
            fs::remove_file(&target).map_err(|e| format!("failed to disable autostart: {e}"))?;
        }
        return Ok("Autostart disabled".to_owned());
    }

    let launcher = exec_bin.map_or_else(|| home_dir().join(".local/bin/llt-loq"), Path::to_path_buf);
    let icon = icon_path.map_or_else(
        || home_dir().join(".local/share/llt-loq/assets/logo.png"),
        Path::to_path_buf,
    );
    let flag = if mode == AutostartMode::Minimized {
        " --minimized"
    } else {
        ""
    };
    let content = format!(
        "[Desktop Entry]\n\
         Name=Lenovo Legion Toolkit (LOQ)\n\
         Comment=Hardware control for Lenovo LOQ 15IRX10 on Linux\n\
         Exec={}{flag}\n\
         Icon={}\n\
         Type=Application\n\
         Terminal=false\n\
         StartupWMClass=llt-loq\n\
         X-GNOME-Autostart-enabled=true\n",
        launcher.display(),
        icon.display()
    );
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create autostart dir: {e}"))?;
    }
    fs::write(&target, content).map_err(|e| format!("failed to write autostart file: {e}"))?;
    Ok(format!("Autostart set to {}", mode.as_str()))
}

impl Settings {
    pub fn load(path: Option<&Path>) -> Self {
        let target = path.map_or_else(default_config_path, Path::to_path_buf);
        let Ok(raw) = fs::read_to_string(&target) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, path: Option<&Path>) -> Result<PathBuf, String> {
        let target = path.map_or_else(default_config_path, Path::to_path_buf);
        let payload = serde_json::to_string_pretty(self)
            .map_err(|e| format!("serialize settings failed: {e}"))?
            + "\n";
        atomic_write(&target, payload.as_bytes())?;
        Ok(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn settings_roundtrip_and_corrupt_recovery() {
        let dir = tempdir().expect("tempdir");
        let cfg = dir.path().join("settings.json");
        let s = Settings {
            ac_refresh_rate_hz: 144,
            battery_refresh_rate_hz: 60,
            auto_power_mode: true,
            ..Settings::default()
        };
        s.save(Some(&cfg)).expect("save");
        let loaded = Settings::load(Some(&cfg));
        assert_eq!(loaded, s);

        fs::write(&cfg, "{broken json").expect("corrupt write");
        let recovered = Settings::load(Some(&cfg));
        assert!(recovered.persist_refresh_rate);
    }

    #[test]
    fn xdg_autostart_toggle() {
        let dir = tempdir().expect("tempdir");
        let desk = dir.path().join("autostart/llt-loq.desktop");
        assert_eq!(get_autostart_mode(Some(&desk)), AutostartMode::Disabled);

        set_autostart_mode(AutostartMode::Minimized, Some(&desk), None, None).expect("min");
        assert_eq!(get_autostart_mode(Some(&desk)), AutostartMode::Minimized);
        let text = fs::read_to_string(&desk).expect("read");
        assert!(text.contains("--minimized"));
        assert!(text.contains("StartupWMClass=llt-loq"));

        set_autostart_mode(AutostartMode::Window, Some(&desk), None, None).expect("win");
        assert_eq!(get_autostart_mode(Some(&desk)), AutostartMode::Window);
        assert!(!fs::read_to_string(&desk).expect("read").contains("--minimized"));

        set_autostart_mode(AutostartMode::Disabled, Some(&desk), None, None).expect("off");
        assert!(!desk.exists());

        // RGB profile JSON roundtrip
        let prof_path = dir.path().join("rgb-profile-1.json");
        let layers = vec![SpectrumEffectLayer::new(
            crate::keyboard_rgb::SpectrumEffectType::ColorWave,
            vec![[76, 194, 255]],
            2,
            vec![1, 2, 3],
        )];
        save_rgb_profile(1, &layers, Some(&prof_path)).expect("save rgb");
        let loaded = load_rgb_profile(1, Some(&prof_path)).expect("load rgb");
        assert_eq!(loaded, layers);
    }
}
