//! Background automation state machine for persistent refresh rate, Fn+Q notifications & custom rules.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::{RuleTrigger, Settings};
use crate::hardware::{
    HardwareToggles, SysfsPaths, is_process_running, power_mode_label, read_ac_online,
    read_airplane_mode, read_battery, read_brightness_percent, read_external_display_connected,
    read_fan_fullspeed, read_key_locks, read_lid_closed, read_power_mode, read_toggles,
};
use crate::osd::OsdKind;

pub type ApplyPowerFn = Box<dyn Fn(&str, bool) -> (bool, String) + Send + Sync>;
pub type ApplyStrFn = Box<dyn Fn(&str) -> (bool, String) + Send + Sync>;
pub type SyncQuietFn = Box<dyn Fn(&str, bool) + Send + Sync>;
pub type NotifyFn = Box<dyn Fn(OsdKind, &str, &Settings) + Send + Sync>;

pub struct AutomationCallbacks {
    pub load_settings: Box<dyn Fn() -> Settings + Send + Sync>,
    pub apply_hz: Box<dyn Fn(u32) -> (bool, String) + Send + Sync>,
    pub apply_power: ApplyPowerFn,
    pub sync_quiet: SyncQuietFn,
    pub apply_brightness: Box<dyn Fn(u8) -> (bool, String) + Send + Sync>,
    pub apply_rgb_brightness: Box<dyn Fn(u8) -> (bool, String) + Send + Sync>,
    pub apply_rgb_profile: Box<dyn Fn(u8) -> (bool, String) + Send + Sync>,
    pub apply_battery_mode: ApplyStrFn,
    pub apply_max_fan: Box<dyn Fn(bool) -> (bool, String) + Send + Sync>,
    pub apply_mic_muted: Box<dyn Fn(bool) -> (bool, String) + Send + Sync>,
    pub apply_speaker_muted: Box<dyn Fn(bool) -> (bool, String) + Send + Sync>,
    pub read_wifi_ssid: Box<dyn Fn() -> Option<String> + Send + Sync>,
    pub read_mic_muted: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    pub read_speaker_muted: Box<dyn Fn() -> Option<bool> + Send + Sync>,
    pub read_rgb_state: Box<dyn Fn() -> Option<(u8, u8)> + Send + Sync>,
    pub read_current_hz: Box<dyn Fn() -> Option<u32> + Send + Sync>,
    pub now_hhmm: Box<dyn Fn() -> u16 + Send + Sync>,
    pub notify: NotifyFn,
}

pub fn local_now_hhmm() -> u16 {
    // SAFETY: libc::time and localtime_r operate on stack-local values.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        (tm.tm_hour.clamp(0, 23) as u16) * 100 + (tm.tm_min.clamp(0, 59) as u16)
    }
}

pub fn in_time_window(now_hhmm: u16, start_hhmm: u16, end_hhmm: u16) -> bool {
    if start_hhmm <= end_hhmm {
        now_hhmm >= start_hhmm && now_hhmm <= end_hhmm
    } else {
        // Wraps midnight, e.g. 22:00..06:00
        now_hhmm >= start_hhmm || now_hhmm <= end_hhmm
    }
}

pub struct AutomationEngine {
    paths: SysfsPaths,
    cb: AutomationCallbacks,
    debounce: Duration,
    state: Mutex<EngineState>,
}

#[derive(Debug, Clone, Default)]
struct RuleSnapshot {
    rule_name: String,
    power_mode: Option<String>,
    refresh_rate_hz: Option<u32>,
    brightness_pct: Option<u8>,
    rgb_brightness: Option<u8>,
    rgb_profile: Option<u8>,
    battery_mode: Option<String>,
    max_fan: Option<bool>,
    mic_muted: Option<bool>,
    speaker_muted: Option<bool>,
}

impl RuleSnapshot {
    fn is_empty(&self) -> bool {
        self.power_mode.is_none()
            && self.refresh_rate_hz.is_none()
            && self.brightness_pct.is_none()
            && self.rgb_brightness.is_none()
            && self.rgb_profile.is_none()
            && self.battery_mode.is_none()
            && self.max_fan.is_none()
            && self.mic_muted.is_none()
            && self.speaker_muted.is_none()
    }
}

struct EngineState {
    last_ac: Option<bool>,
    last_mode: Option<String>,
    last_toggles: Option<HardwareToggles>,
    last_caps_lock: Option<bool>,
    last_num_lock: Option<bool>,
    last_airplane: Option<bool>,
    last_mic_muted: Option<bool>,
    last_rgb_state: Option<(u8, u8)>,
    toggles_poll_countdown: u8,
    last_power_apply: Option<Instant>,
    hz_retries_left: u8,
    active_rules: BTreeSet<String>,
    rule_snapshots: BTreeMap<String, RuleSnapshot>,
    cached_wifi_ssid: Option<String>,
    wifi_poll_countdown: u8,
}

impl AutomationEngine {
    pub fn new(paths: SysfsPaths, cb: AutomationCallbacks, debounce: Duration) -> Self {
        Self {
            paths,
            cb,
            debounce,
            state: Mutex::new(EngineState {
                last_ac: None,
                last_mode: None,
                last_toggles: None,
                last_caps_lock: None,
                last_num_lock: None,
                last_airplane: None,
                last_mic_muted: None,
                last_rgb_state: None,
                toggles_poll_countdown: 0,
                last_power_apply: None,
                hz_retries_left: 0,
                active_rules: BTreeSet::new(),
                rule_snapshots: BTreeMap::new(),
                cached_wifi_ssid: None,
                wifi_poll_countdown: 0,
            }),
        }
    }

    fn observe_toggles(&self, st: &mut EngineState, settings: &Settings, reason: &str, eager_hw: bool) {
        // Skip ACPI/WMI sysfs reads when OSD notifications are disabled.
        if !settings.notify_power_mode {
            st.last_toggles = None;
            st.last_caps_lock = None;
            st.last_num_lock = None;
            st.last_airplane = None;
            st.last_mic_muted = None;
            st.last_rgb_state = None;
            st.toggles_poll_countdown = 0;
            return;
        }

        // ACPI EC toggle reads (~4-8ms kernel time): immediate on hardware/hotkey/AC events,
        // throttled to every 5th idle poll tick (~10s fallback) so idle CPU stays near zero.
        let check_toggles =
            eager_hw || reason != "ac-poll" || st.toggles_poll_countdown == 0;
        if check_toggles {
            st.toggles_poll_countdown = 4;
            let cur = read_toggles(&self.paths);
            if let Some(ref prev) = st.last_toggles {
                for (name, p, c) in [
                    ("Fn Lock", prev.fn_lock, cur.fn_lock),
                    ("Touchpad", prev.touchpad, cur.touchpad),
                    ("Win Key", prev.winkey, cur.winkey),
                    ("Camera", prev.camera_power, cur.camera_power),
                ] {
                    if let (Some(pv), Some(cv)) = (p, c)
                        && pv != cv
                    {
                        let kind = if cv { OsdKind::ToggleOn } else { OsdKind::ToggleOff };
                        let state_str = if cv { "Enabled" } else { "Disabled" };
                        (self.cb.notify)(kind, &format!("{name} {state_str}"), settings);
                    }
                }
            }
            st.last_toggles = Some(cur);
        } else {
            st.toggles_poll_countdown -= 1;
        }

        // Caps Lock & Num Lock LED sysfs (pure memory-mapped sysfs, ~0.1ms).
        let (caps, num) = read_key_locks(&self.paths);
        if let (Some(prev), Some(curr)) = (st.last_caps_lock, caps)
            && prev != curr
        {
            let kind = if curr { OsdKind::ToggleOn } else { OsdKind::ToggleOff };
            (self.cb.notify)(kind, if curr { "Caps Lock On" } else { "Caps Lock Off" }, settings);
        }
        st.last_caps_lock = caps;

        if let (Some(prev), Some(curr)) = (st.last_num_lock, num)
            && prev != curr
        {
            let kind = if curr { OsdKind::ToggleOn } else { OsdKind::ToggleOff };
            (self.cb.notify)(kind, if curr { "Num Lock On" } else { "Num Lock Off" }, settings);
        }
        st.last_num_lock = num;

        // Airplane mode via rfkill sysfs (wakes immediately via /dev/rfkill in KernelEventWatcher).
        let airplane = read_airplane_mode(&self.paths);
        if let (Some(prev), Some(curr)) = (st.last_airplane, airplane)
            && prev != curr
        {
            let kind = if curr { OsdKind::AirplaneOn } else { OsdKind::AirplaneOff };
            (self.cb.notify)(kind, if curr { "Airplane Mode On" } else { "Airplane Mode Off" }, settings);
        }
        st.last_airplane = airplane;

        // Microphone mute & Spectrum RGB probes only run on startup or Ideapad hotkey events
        // (zero idle wpctl subprocess spawns and zero unrelated HID I/O on AC/Fn+Q events).
        if reason == "hotkey" || reason == "startup" {
            if let Some(curr_mic) = (self.cb.read_mic_muted)() {
                if let Some(prev_mic) = st.last_mic_muted
                    && prev_mic != curr_mic
                {
                    let kind = if curr_mic { OsdKind::MicOff } else { OsdKind::MicOn };
                    (self.cb.notify)(kind, if curr_mic { "Microphone Muted" } else { "Microphone On" }, settings);
                }
                st.last_mic_muted = Some(curr_mic);
            }

            if let Some((br, prof)) = (self.cb.read_rgb_state)() {
                if let Some((prev_br, prev_prof)) = st.last_rgb_state {
                    if prev_br != br {
                        let msg = if br == 0 {
                            "Keyboard Backlight Off".to_owned()
                        } else {
                            format!("Keyboard Brightness {br}")
                        };
                        (self.cb.notify)(OsdKind::Keyboard, &msg, settings);
                    } else if prev_prof != prof {
                        (self.cb.notify)(OsdKind::Keyboard, &format!("Keyboard Profile {prof}"), settings);
                    }
                }
                st.last_rgb_state = Some((br, prof));
            }
        }
    }

    fn handle_mode_observation(
        &self,
        st: &mut EngineState,
        cur_mode: &str,
        settings: &Settings,
        force_quiet: bool,
    ) {
        let mut effective_mode = cur_mode.to_owned();
        if !force_quiet
            && self.paths.root == std::path::Path::new("/")
            && st.last_mode.as_deref().is_some_and(|prev| prev != effective_mode)
        {
            // tuned momentarily rolls back platform_profile to 'balanced' for ~30ms
            // while transitioning profiles. Re-read after 120ms so no wake source
            // (sysfs, netlink, or 2s poll) can react to a transient rollback state.
            std::thread::sleep(Duration::from_millis(120));
            let (confirmed, _) = read_power_mode(&self.paths);
            if !confirmed.is_empty() {
                effective_mode = confirmed;
            }
        }
        let changed = st.last_mode.as_deref().is_some_and(|prev| prev != effective_mode);
        if changed && settings.notify_power_mode {
            (self.cb.notify)(
                OsdKind::from_power_mode(&effective_mode),
                power_mode_label(&effective_mode),
                settings,
            );
        }
        if settings.sync_quiet_power_saver
            && matches!(effective_mode.as_str(), "low-power" | "balanced" | "performance")
            && (force_quiet || st.last_mode.as_deref() != Some(effective_mode.as_str()))
        {
            (self.cb.sync_quiet)(&effective_mode, true);
        }
        st.last_mode = Some(effective_mode);
    }

    fn evaluate_custom_rules(
        &self,
        st: &mut EngineState,
        settings: &Settings,
        ac_online: bool,
        cur_mode: &str,
        actions: &mut Vec<String>,
    ) {
        let needs_wifi = settings
            .rules
            .iter()
            .any(|r| r.enabled && matches!(r.trigger, RuleTrigger::WifiConnected(_)));
        let wifi_ssid = if needs_wifi {
            // Throttle nmcli subprocesses to once every 5 ticks (~10s) when a Wi-Fi rule is active.
            if st.wifi_poll_countdown == 0 {
                st.cached_wifi_ssid = (self.cb.read_wifi_ssid)();
                st.wifi_poll_countdown = 4;
            } else {
                st.wifi_poll_countdown -= 1;
            }
            st.cached_wifi_ssid.clone()
        } else {
            st.wifi_poll_countdown = 0;
            None
        };
        let needs_bat_pct = settings
            .rules
            .iter()
            .any(|r| r.enabled && matches!(r.trigger, RuleTrigger::BatteryBelow(_)));
        let bat_pct = needs_bat_pct
            .then(|| read_battery(&self.paths).percent.map(|v| v.clamp(0, 100) as u8))
            .flatten();
        let now_hhmm = (self.cb.now_hhmm)();

        let mut still_active = BTreeSet::new();
        for rule in &settings.rules {
            if !rule.enabled {
                continue;
            }
            // Key by rule identity instead of Vec index so deleting another rule never re-triggers active rules.
            let key = format!("{}::{}", rule.name, rule.trigger.label());
            let matched = match &rule.trigger {
                RuleTrigger::ProcessRunning(proc_name) => is_process_running(&self.paths, proc_name),
                RuleTrigger::WifiConnected(target) => wifi_ssid
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(target.trim())),
                RuleTrigger::OnAc => ac_online,
                RuleTrigger::OnBattery => !ac_online,
                RuleTrigger::TimeWindow { start_hhmm, end_hhmm } => {
                    in_time_window(now_hhmm, *start_hhmm, *end_hhmm)
                }
                RuleTrigger::BatteryBelow(thresh) => !ac_online && bat_pct.is_some_and(|p| p <= *thresh),
                RuleTrigger::ExternalDisplayConnected => read_external_display_connected(&self.paths),
                RuleTrigger::LidClosed => read_lid_closed(&self.paths),
            };

            if matched {
                still_active.insert(key.clone());
                if !st.active_rules.contains(&key) {
                    let mut snap = if rule.revert_on_exit {
                        Some(RuleSnapshot {
                            rule_name: rule.name.clone(),
                            ..RuleSnapshot::default()
                        })
                    } else {
                        None
                    };
                    let mut parts = Vec::new();
                    if let Some(ref pm) = rule.power_mode {
                        let prev = snap.is_some().then(|| cur_mode.to_owned());
                        let (ok, msg) = (self.cb.apply_power)(pm, settings.sync_quiet_power_saver);
                        if ok {
                            st.last_mode = Some(pm.clone());
                            if let Some(ref mut s) = snap {
                                s.power_mode = prev;
                            }
                        }
                        parts.push(format!("power={pm}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(hz) = rule.refresh_rate_hz {
                        let prev = snap.is_some().then(|| (self.cb.read_current_hz)()).flatten();
                        let (ok, msg) = (self.cb.apply_hz)(hz);
                        if ok && let Some(ref mut s) = snap {
                            s.refresh_rate_hz = prev;
                        }
                        parts.push(format!("hz={hz}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(br) = rule.brightness_pct {
                        let prev = snap.is_some().then(|| read_brightness_percent(&self.paths)).flatten();
                        let (ok, msg) = (self.cb.apply_brightness)(br);
                        if ok && let Some(ref mut s) = snap {
                            s.brightness_pct = prev;
                        }
                        parts.push(format!("bright={br}%:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(rgb) = rule.rgb_brightness {
                        let prev = snap.is_some().then(|| (self.cb.read_rgb_state)().map(|(b, _)| b)).flatten();
                        let (ok, msg) = (self.cb.apply_rgb_brightness)(rgb);
                        if ok && let Some(ref mut s) = snap {
                            s.rgb_brightness = prev;
                        }
                        parts.push(format!("rgb={rgb}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(prof) = rule.rgb_profile {
                        let prev = snap.is_some().then(|| (self.cb.read_rgb_state)().map(|(_, p)| p)).flatten();
                        let (ok, msg) = (self.cb.apply_rgb_profile)(prof);
                        if ok && let Some(ref mut s) = snap {
                            s.rgb_profile = prev;
                        }
                        parts.push(format!("rgb_prof={prof}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(ref bm) = rule.battery_mode {
                        let prev = snap.is_some().then(|| read_battery(&self.paths).mode().to_owned());
                        let (ok, msg) = (self.cb.apply_battery_mode)(bm);
                        if ok && let Some(ref mut s) = snap {
                            s.battery_mode = prev;
                        }
                        parts.push(format!("bat={bm}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(mf) = rule.max_fan {
                        let prev = snap.is_some().then(|| read_fan_fullspeed(&self.paths)).flatten();
                        let (ok, msg) = (self.cb.apply_max_fan)(mf);
                        if ok && let Some(ref mut s) = snap {
                            s.max_fan = prev;
                        }
                        parts.push(format!("max_fan={mf}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(mm) = rule.mic_muted {
                        let prev = snap.is_some().then(|| (self.cb.read_mic_muted)()).flatten();
                        let (ok, msg) = (self.cb.apply_mic_muted)(mm);
                        if ok {
                            st.last_mic_muted = Some(mm);
                            if let Some(ref mut s) = snap {
                                s.mic_muted = prev;
                            }
                        }
                        parts.push(format!("mic_mute={mm}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(sm) = rule.speaker_muted {
                        let prev = snap.is_some().then(|| (self.cb.read_speaker_muted)()).flatten();
                        let (ok, msg) = (self.cb.apply_speaker_muted)(sm);
                        if ok && let Some(ref mut s) = snap {
                            s.speaker_muted = prev;
                        }
                        parts.push(format!("spk_mute={sm}:{}", if ok { "OK" } else { &msg }));
                    }
                    if !parts.is_empty() {
                        if let Some(s) = snap
                            && !s.is_empty()
                        {
                            st.rule_snapshots.insert(key.clone(), s);
                        }
                        if settings.notify_power_mode {
                            (self.cb.notify)(OsdKind::Rule, &format!("Rule: {}", rule.name), settings);
                        }
                        actions.push(format!("[rule:{}] {}", rule.name, parts.join(", ")));
                    }
                }
            }
        }

        // Revert any deactivated rules that opted into `revert_on_exit`.
        let ended_keys: Vec<String> = st
            .active_rules
            .iter()
            .filter(|k| !still_active.contains(*k))
            .cloned()
            .collect();
        for ended in ended_keys {
            if let Some(snap) = st.rule_snapshots.remove(&ended) {
                let mut reverted = Vec::new();
                if let Some(mf) = snap.max_fan {
                    let (ok, _) = (self.cb.apply_max_fan)(mf);
                    reverted.push(format!("max_fan={mf}:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(ref pm) = snap.power_mode {
                    let (ok, _) = (self.cb.apply_power)(pm, settings.sync_quiet_power_saver);
                    if ok {
                        st.last_mode = Some(pm.clone());
                    }
                    reverted.push(format!("power={pm}:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(hz) = snap.refresh_rate_hz {
                    let (ok, _) = (self.cb.apply_hz)(hz);
                    reverted.push(format!("hz={hz}:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(br) = snap.brightness_pct {
                    let (ok, _) = (self.cb.apply_brightness)(br);
                    reverted.push(format!("bright={br}%:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(rgb) = snap.rgb_brightness {
                    let (ok, _) = (self.cb.apply_rgb_brightness)(rgb);
                    reverted.push(format!("rgb={rgb}:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(prof) = snap.rgb_profile {
                    let (ok, _) = (self.cb.apply_rgb_profile)(prof);
                    reverted.push(format!("rgb_prof={prof}:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(ref bm) = snap.battery_mode {
                    let (ok, _) = (self.cb.apply_battery_mode)(bm);
                    reverted.push(format!("bat={bm}:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(mm) = snap.mic_muted {
                    let (ok, _) = (self.cb.apply_mic_muted)(mm);
                    if ok {
                        st.last_mic_muted = Some(mm);
                    }
                    reverted.push(format!("mic_mute={mm}:{}", if ok { "OK" } else { "ERR" }));
                }
                if let Some(sm) = snap.speaker_muted {
                    let (ok, _) = (self.cb.apply_speaker_muted)(sm);
                    reverted.push(format!("spk_mute={sm}:{}", if ok { "OK" } else { "ERR" }));
                }
                if !reverted.is_empty() {
                    if settings.notify_power_mode {
                        (self.cb.notify)(OsdKind::Rule, &format!("Rule Ended: {}", snap.rule_name), settings);
                    }
                    actions.push(format!("[rule-revert:{}] {}", snap.rule_name, reverted.join(", ")));
                }
            }
        }
        st.active_rules = still_active;
    }

    pub fn apply_current_state(&self, reason: &str, force: bool) -> Vec<String> {
        let Ok(mut st) = self.state.lock() else {
            return Vec::new();
        };
        let settings = (self.cb.load_settings)();
        let ac_online = read_ac_online(&self.paths);
        let (cur_mode, _) = read_power_mode(&self.paths);
        let ac_changed = st.last_ac.is_none_or(|prev| prev != ac_online);
        let mut actions = Vec::new();

        if !settings.automation_enabled {
            self.handle_mode_observation(&mut st, &cur_mode, &settings, false);
            self.observe_toggles(&mut st, &settings, reason, force || ac_changed);
            return actions;
        }

        if !force && !ac_changed {
            if st.hz_retries_left > 0 && settings.persist_refresh_rate {
                let target_hz = if ac_online {
                    settings.ac_refresh_rate_hz
                } else {
                    settings.battery_refresh_rate_hz
                };
                let (ok, msg) = (self.cb.apply_hz)(target_hz);
                st.hz_retries_left = if ok { 0 } else { st.hz_retries_left - 1 };
                actions.push(format!(
                    "[{reason}-retry] hz={target_hz}: {} ({msg})",
                    if ok { "OK" } else { "ERR" }
                ));
            }
            self.handle_mode_observation(&mut st, &cur_mode, &settings, false);
            self.observe_toggles(&mut st, &settings, reason, false);
            self.evaluate_custom_rules(&mut st, &settings, ac_online, &cur_mode, &mut actions);
            return actions;
        }

        let prev_ac = st.last_ac;
        st.last_ac = Some(ac_online);
        if prev_ac.is_some_and(|p| p != ac_online) && settings.notify_power_mode {
            let (kind, text) = if ac_online {
                (OsdKind::AcConnected, "AC Adapter Connected")
            } else {
                (OsdKind::AcDisconnected, "AC Adapter Disconnected")
            };
            (self.cb.notify)(kind, text, &settings);
        }

        if settings.persist_refresh_rate {
            let target_hz = if ac_online {
                settings.ac_refresh_rate_hz
            } else {
                settings.battery_refresh_rate_hz
            };
            let (ok, msg) = (self.cb.apply_hz)(target_hz);
            st.hz_retries_left = if ok { 0 } else { 5 };
            if ok && !msg.contains("already at") && settings.notify_power_mode {
                (self.cb.notify)(OsdKind::RefreshRate, &format!("{target_hz} Hz"), &settings);
            }
            actions.push(format!(
                "[{reason}] hz={target_hz}: {} ({msg})",
                if ok { "OK" } else { "ERR" }
            ));
        } else {
            st.hz_retries_left = 0;
        }

        if settings.auto_power_mode {
            let now = Instant::now();
            let debounced = st
                .last_power_apply
                .is_some_and(|prev| now.duration_since(prev) < self.debounce);
            if force || !debounced {
                let target_mode = if ac_online {
                    settings.ac_power_mode.as_str()
                } else {
                    settings.battery_power_mode.as_str()
                };
                if cur_mode != target_mode {
                    let (ok, msg) = (self.cb.apply_power)(target_mode, settings.sync_quiet_power_saver);
                    st.last_power_apply = Some(now);
                    if ok {
                        if settings.notify_power_mode && st.last_mode.is_some() {
                            (self.cb.notify)(
                                OsdKind::from_power_mode(target_mode),
                                power_mode_label(target_mode),
                                &settings,
                            );
                        }
                        st.last_mode = Some(target_mode.to_owned());
                    }
                    actions.push(format!(
                        "[{reason}] power={target_mode}: {} ({msg})",
                        if ok { "OK" } else { "ERR" }
                    ));
                } else {
                    self.handle_mode_observation(&mut st, &cur_mode, &settings, force);
                }
            }
        } else {
            self.handle_mode_observation(&mut st, &cur_mode, &settings, force);
        }

        self.observe_toggles(&mut st, &settings, reason, true);
        let effective_mode = st.last_mode.clone().unwrap_or(cur_mode);
        self.evaluate_custom_rules(&mut st, &settings, ac_online, &effective_mode, &mut actions);
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::{Arc, Mutex as StdMutex};
    use std::sync::atomic::{AtomicU32, Ordering};
    use tempfile::tempdir;

    use crate::config::AutomationRule;

    #[test]
    fn retries_hz_up_to_cap_notifies_on_mode_change_and_runs_edge_rules() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());
        fs::create_dir_all(p.power_supply().join("ACAD")).expect("mkdir");
        fs::write(p.power_supply().join("ACAD/type"), "Mains\n").expect("w");
        fs::write(p.power_supply().join("ACAD/online"), "1\n").expect("w");
        fs::create_dir_all(p.platform_profile().parent().expect("p")).expect("mkdir");
        fs::write(p.platform_profile(), "balanced\n").expect("w");
        fs::create_dir_all(p.proc().join("4242")).expect("mkdir");
        fs::write(p.proc().join("4242/comm"), "cyberpunk\n").expect("w");
        fs::create_dir_all(p.ideapad()).expect("mkdir");
        fs::write(p.ideapad().join("fn_lock"), "0\n").expect("w");
        fs::create_dir_all(p.legion()).expect("mkdir");
        fs::write(p.legion().join("touchpad"), "1\n").expect("w");
        fs::create_dir_all(p.backlight().join("nvidia_wmi_ec_backlight")).expect("mkdir");
        fs::write(p.backlight().join("nvidia_wmi_ec_backlight/brightness"), "400\n").expect("w");
        fs::write(p.backlight().join("nvidia_wmi_ec_backlight/max_brightness"), "800\n").expect("w");
        fs::create_dir_all(p.leds().join("input3::capslock")).expect("mkdir");
        fs::write(p.leds().join("input3::capslock/brightness"), "0\n").expect("w");
        fs::create_dir_all(p.rfkill().join("rfkill0")).expect("mkdir");
        fs::write(p.rfkill().join("rfkill0/type"), "wlan\n").expect("w");
        fs::write(p.rfkill().join("rfkill0/soft"), "0\n").expect("w");

        let attempts = Arc::new(AtomicU32::new(0));
        let last_bright = Arc::new(AtomicU32::new(0));
        let notes: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));

        let settings = Settings {
            rules: vec![AutomationRule {
                name: "Gaming".to_owned(),
                enabled: true,
                trigger: RuleTrigger::ProcessRunning("cyberpunk".to_owned()),
                brightness_pct: Some(90),
                revert_on_exit: true,
                ..AutomationRule::default()
            }],
            ..Settings::default()
        };

        let att_c = Arc::clone(&attempts);
        let br_c = Arc::clone(&last_bright);
        let notes_c = Arc::clone(&notes);
        let engine = AutomationEngine::new(
            p.clone(),
            AutomationCallbacks {
                load_settings: Box::new(move || settings.clone()),
                apply_hz: Box::new(move |_| {
                    att_c.fetch_add(1, Ordering::SeqCst);
                    (false, "not ready".to_owned())
                }),
                apply_power: Box::new(|_, _| (true, "ok".to_owned())),
                sync_quiet: Box::new(|_, _| {}),
                apply_brightness: Box::new(move |b| {
                    br_c.store(u32::from(b), Ordering::SeqCst);
                    (true, "ok".to_owned())
                }),
                apply_rgb_brightness: Box::new(|_| (true, "ok".to_owned())),
                apply_rgb_profile: Box::new(|_| (true, "ok".to_owned())),
                apply_battery_mode: Box::new(|_| (true, "ok".to_owned())),
                apply_max_fan: Box::new(|_| (true, "ok".to_owned())),
                apply_mic_muted: Box::new(|_| (true, "ok".to_owned())),
                apply_speaker_muted: Box::new(|_| (true, "ok".to_owned())),
                read_wifi_ssid: Box::new(|| None),
                read_mic_muted: Box::new(|| None),
                read_speaker_muted: Box::new(|| None),
                read_rgb_state: Box::new(|| None),
                read_current_hz: Box::new(|| Some(144)),
                now_hhmm: Box::new(|| 2300),
                notify: Box::new(move |kind, body, _| {
                    notes_c.lock().expect("lock").push(format!("{kind:?}:{body}"));
                }),
            },
            Duration::from_millis(600),
        );

        engine.apply_current_state("startup", true);
        // Rule fired once on startup (no spurious power mode startup toast)
        assert_eq!(*notes.lock().expect("lock"), vec!["Rule:Rule: Gaming"]);
        assert_eq!(last_bright.load(Ordering::SeqCst), 90);

        // Simulate Fn+Q pressing Performance
        fs::write(p.platform_profile(), "performance\n").expect("w");
        for _ in 0..10 {
            engine.apply_current_state("ac-poll", false);
        }
        assert_eq!(attempts.load(Ordering::SeqCst), 6); // 1 startup + 5 retries max
        assert_eq!(
            *notes.lock().expect("lock"),
            vec!["Rule:Rule: Gaming", "PowerPerformance:Performance"]
        );

        // Process stops -> rule with revert_on_exit restores previous brightness (50%)
        fs::remove_dir_all(p.proc().join("4242")).expect("rm proc");
        engine.apply_current_state("ac-poll", false);
        assert_eq!(last_bright.load(Ordering::SeqCst), 50);
        assert!(notes.lock().expect("lock").iter().any(|n| n == "Rule:Rule Ended: Gaming"));

        // Simulate AC unplug + Fn Lock + Caps Lock + Airplane Mode -> must emit all OSDs
        fs::write(p.power_supply().join("ACAD/online"), "0\n").expect("w");
        fs::write(p.ideapad().join("fn_lock"), "1\n").expect("w");
        fs::write(p.leds().join("input3::capslock/brightness"), "1\n").expect("w");
        fs::write(p.rfkill().join("rfkill0/soft"), "1\n").expect("w");
        engine.apply_current_state("ac-poll", false);
        let captured = notes.lock().expect("lock").clone();
        assert!(captured.iter().any(|n| n == "AcDisconnected:AC Adapter Disconnected"));
        assert!(captured.iter().any(|n| n == "ToggleOn:Fn Lock Enabled"));
        assert!(captured.iter().any(|n| n == "ToggleOn:Caps Lock On"));
        assert!(captured.iter().any(|n| n == "AirplaneOn:Airplane Mode On"));

        // Time window helper (normal + midnight wrap)
        assert!(in_time_window(2330, 2200, 600));
        assert!(in_time_window(530, 2200, 600));
        assert!(!in_time_window(1200, 2200, 600));
        assert!(in_time_window(1030, 900, 1700));
    }

    #[test]
    fn failed_rule_actions_are_not_reverted_and_idle_polls_skip_mic_and_rgb_probes() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());
        fs::create_dir_all(p.power_supply().join("ACAD")).expect("mkdir");
        fs::write(p.power_supply().join("ACAD/type"), "Mains\n").expect("w");
        fs::write(p.power_supply().join("ACAD/online"), "1\n").expect("w");
        fs::create_dir_all(p.platform_profile().parent().expect("p")).expect("mkdir");
        fs::write(p.platform_profile(), "balanced\n").expect("w");
        fs::create_dir_all(p.proc().join("9001")).expect("mkdir");
        fs::write(p.proc().join("9001/comm"), "blender\n").expect("w");
        fs::create_dir_all(p.backlight().join("nvidia_wmi_ec_backlight")).expect("mkdir");
        fs::write(p.backlight().join("nvidia_wmi_ec_backlight/brightness"), "400\n").expect("w");
        fs::write(p.backlight().join("nvidia_wmi_ec_backlight/max_brightness"), "800\n").expect("w");

        let power_calls = Arc::new(AtomicU32::new(0));
        let bright_calls = Arc::new(AtomicU32::new(0));
        let mic_probes = Arc::new(AtomicU32::new(0));
        let rgb_probes = Arc::new(AtomicU32::new(0));

        let settings = Settings {
            persist_refresh_rate: false,
            rules: vec![AutomationRule {
                name: "Render".to_owned(),
                enabled: true,
                trigger: RuleTrigger::ProcessRunning("blender".to_owned()),
                power_mode: Some("performance".to_owned()),
                brightness_pct: Some(85),
                revert_on_exit: true,
                ..AutomationRule::default()
            }],
            ..Settings::default()
        };

        let pc = Arc::clone(&power_calls);
        let bc = Arc::clone(&bright_calls);
        let mp = Arc::clone(&mic_probes);
        let rp = Arc::clone(&rgb_probes);
        let engine = AutomationEngine::new(
            p.clone(),
            AutomationCallbacks {
                load_settings: Box::new(move || settings.clone()),
                apply_hz: Box::new(|_| (true, "ok".to_owned())),
                // Power fails on enter -> must NOT be reverted on exit!
                apply_power: Box::new(move |_, _| {
                    pc.fetch_add(1, Ordering::SeqCst);
                    (false, "helper busy".to_owned())
                }),
                sync_quiet: Box::new(|_, _| {}),
                // Brightness succeeds on enter -> MUST be reverted on exit.
                apply_brightness: Box::new(move |_| {
                    bc.fetch_add(1, Ordering::SeqCst);
                    (true, "ok".to_owned())
                }),
                apply_rgb_brightness: Box::new(|_| (true, "ok".to_owned())),
                apply_rgb_profile: Box::new(|_| (true, "ok".to_owned())),
                apply_battery_mode: Box::new(|_| (true, "ok".to_owned())),
                apply_max_fan: Box::new(|_| (true, "ok".to_owned())),
                apply_mic_muted: Box::new(|_| (true, "ok".to_owned())),
                apply_speaker_muted: Box::new(|_| (true, "ok".to_owned())),
                read_wifi_ssid: Box::new(|| None),
                read_mic_muted: Box::new(move || {
                    mp.fetch_add(1, Ordering::SeqCst);
                    Some(false)
                }),
                read_speaker_muted: Box::new(|| None),
                read_rgb_state: Box::new(move || {
                    rp.fetch_add(1, Ordering::SeqCst);
                    Some((5, 1))
                }),
                read_current_hz: Box::new(|| Some(144)),
                now_hhmm: Box::new(|| 1200),
                notify: Box::new(|_, _, _| {}),
            },
            Duration::from_millis(600),
        );

        engine.apply_current_state("startup", true);
        assert_eq!(power_calls.load(Ordering::SeqCst), 1);
        assert_eq!(bright_calls.load(Ordering::SeqCst), 1);
        assert_eq!(mic_probes.load(Ordering::SeqCst), 1);
        assert_eq!(rgb_probes.load(Ordering::SeqCst), 1);

        // Idle polls & non-hotkey hw-events must NOT probe mic or RGB HID.
        for _ in 0..8 {
            engine.apply_current_state("ac-poll", false);
        }
        engine.apply_current_state("hw-event", false);
        assert_eq!(mic_probes.load(Ordering::SeqCst), 1);
        assert_eq!(rgb_probes.load(Ordering::SeqCst), 1);

        // Hotkey wakes probe both immediately.
        engine.apply_current_state("hotkey", false);
        assert_eq!(mic_probes.load(Ordering::SeqCst), 2);
        assert_eq!(rgb_probes.load(Ordering::SeqCst), 2);

        // Rule exits: brightness reverts (call 2), failed power action does NOT revert (stays 1).
        fs::remove_dir_all(p.proc().join("9001")).expect("rm proc");
        engine.apply_current_state("ac-poll", false);
        assert_eq!(bright_calls.load(Ordering::SeqCst), 2);
        assert_eq!(power_calls.load(Ordering::SeqCst), 1);
    }
}
