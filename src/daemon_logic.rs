//! Background automation state machine for persistent refresh rate, Fn+Q notifications & custom rules.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::config::{RuleTrigger, Settings};
use crate::hardware::{
    HardwareToggles, SysfsPaths, is_process_running, power_mode_label, read_battery,
    read_power_mode, read_toggles,
};
use crate::osd::OsdKind;

pub type ApplyPowerFn = Box<dyn Fn(&str, bool) -> (bool, String) + Send + Sync>;
pub type SyncQuietFn = Box<dyn Fn(&str, bool) + Send + Sync>;
pub type NotifyFn = Box<dyn Fn(OsdKind, &str, &Settings) + Send + Sync>;

pub struct AutomationCallbacks {
    pub load_settings: Box<dyn Fn() -> Settings + Send + Sync>,
    pub apply_hz: Box<dyn Fn(u32) -> (bool, String) + Send + Sync>,
    pub apply_power: ApplyPowerFn,
    pub sync_quiet: SyncQuietFn,
    pub apply_brightness: Box<dyn Fn(u8) -> (bool, String) + Send + Sync>,
    pub apply_rgb_brightness: Box<dyn Fn(u8) -> (bool, String) + Send + Sync>,
    pub read_wifi_ssid: Box<dyn Fn() -> Option<String> + Send + Sync>,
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

struct EngineState {
    last_ac: Option<bool>,
    last_mode: Option<String>,
    last_toggles: Option<HardwareToggles>,
    last_power_apply: Option<Instant>,
    hz_retries_left: u8,
    active_rules: BTreeSet<String>,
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
                last_power_apply: None,
                hz_retries_left: 0,
                active_rules: BTreeSet::new(),
            }),
        }
    }

    fn observe_toggles(&self, st: &mut EngineState, settings: &Settings) {
        let cur = read_toggles(&self.paths);
        if let Some(ref prev) = st.last_toggles
            && settings.notify_power_mode
        {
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
    }

    fn handle_mode_observation(
        &self,
        st: &mut EngineState,
        cur_mode: &str,
        settings: &Settings,
        force_quiet: bool,
    ) {
        let changed = st.last_mode.as_deref().is_some_and(|prev| prev != cur_mode);
        if changed && settings.notify_power_mode {
            (self.cb.notify)(OsdKind::from_power_mode(cur_mode), power_mode_label(cur_mode), settings);
        }
        if settings.sync_quiet_power_saver
            && cur_mode == "low-power"
            && (force_quiet || st.last_mode.as_deref() != Some("low-power"))
        {
            (self.cb.sync_quiet)(cur_mode, true);
        }
        st.last_mode = Some(cur_mode.to_owned());
    }

    fn evaluate_custom_rules(
        &self,
        st: &mut EngineState,
        settings: &Settings,
        ac_online: bool,
        actions: &mut Vec<String>,
    ) {
        if settings.rules.is_empty() {
            st.active_rules.clear();
            return;
        }
        let needs_wifi = settings
            .rules
            .iter()
            .any(|r| r.enabled && matches!(r.trigger, RuleTrigger::WifiConnected(_)));
        let wifi_ssid = if needs_wifi {
            (self.cb.read_wifi_ssid)()
        } else {
            None
        };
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
            };

            if matched {
                still_active.insert(key.clone());
                if !st.active_rules.contains(&key) {
                    let mut parts = Vec::new();
                    if let Some(ref pm) = rule.power_mode {
                        let (ok, msg) = (self.cb.apply_power)(pm, settings.sync_quiet_power_saver);
                        if ok {
                            st.last_mode = Some(pm.clone());
                        }
                        parts.push(format!("power={pm}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(hz) = rule.refresh_rate_hz {
                        let (ok, msg) = (self.cb.apply_hz)(hz);
                        parts.push(format!("hz={hz}:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(br) = rule.brightness_pct {
                        let (ok, msg) = (self.cb.apply_brightness)(br);
                        parts.push(format!("bright={br}%:{}", if ok { "OK" } else { &msg }));
                    }
                    if let Some(rgb) = rule.rgb_brightness {
                        let (ok, msg) = (self.cb.apply_rgb_brightness)(rgb);
                        parts.push(format!("rgb={rgb}:{}", if ok { "OK" } else { &msg }));
                    }
                    if !parts.is_empty() {
                        if settings.notify_power_mode {
                            (self.cb.notify)(OsdKind::Rule, &format!("Rule: {}", rule.name), settings);
                        }
                        actions.push(format!("[rule:{}] {}", rule.name, parts.join(", ")));
                    }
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
        let bat = read_battery(&self.paths);
        let (cur_mode, _) = read_power_mode(&self.paths);
        let ac_changed = st.last_ac.is_none_or(|prev| prev != bat.ac_online);
        let mut actions = Vec::new();

        if !settings.automation_enabled {
            self.handle_mode_observation(&mut st, &cur_mode, &settings, false);
            self.observe_toggles(&mut st, &settings);
            return actions;
        }

        if !force && !ac_changed {
            if st.hz_retries_left > 0 && settings.persist_refresh_rate {
                let target_hz = if bat.ac_online {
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
            self.observe_toggles(&mut st, &settings);
            self.evaluate_custom_rules(&mut st, &settings, bat.ac_online, &mut actions);
            return actions;
        }

        let prev_ac = st.last_ac;
        st.last_ac = Some(bat.ac_online);
        if prev_ac.is_some_and(|p| p != bat.ac_online) && settings.notify_power_mode {
            let (kind, text) = if bat.ac_online {
                (OsdKind::AcConnected, "AC Adapter Connected")
            } else {
                (OsdKind::AcDisconnected, "AC Adapter Disconnected")
            };
            (self.cb.notify)(kind, text, &settings);
        }

        if settings.persist_refresh_rate {
            let target_hz = if bat.ac_online {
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
                let target_mode = if bat.ac_online {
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

        self.observe_toggles(&mut st, &settings);
        self.evaluate_custom_rules(&mut st, &settings, bat.ac_online, &mut actions);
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

        let attempts = Arc::new(AtomicU32::new(0));
        let rule_bright = Arc::new(AtomicU32::new(0));
        let notes: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));

        let settings = Settings {
            rules: vec![AutomationRule {
                name: "Gaming".to_owned(),
                enabled: true,
                trigger: RuleTrigger::ProcessRunning("cyberpunk".to_owned()),
                brightness_pct: Some(90),
                ..AutomationRule::default()
            }],
            ..Settings::default()
        };

        let att_c = Arc::clone(&attempts);
        let br_c = Arc::clone(&rule_bright);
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
                    br_c.fetch_add(u32::from(b), Ordering::SeqCst);
                    (true, "ok".to_owned())
                }),
                apply_rgb_brightness: Box::new(|_| (true, "ok".to_owned())),
                read_wifi_ssid: Box::new(|| None),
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
        assert_eq!(rule_bright.load(Ordering::SeqCst), 90);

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
        // Rule did not refire while process stayed running
        assert_eq!(rule_bright.load(Ordering::SeqCst), 90);

        // Time window helper (normal + midnight wrap)
        assert!(in_time_window(2330, 2200, 600));
        assert!(in_time_window(530, 2200, 600));
        assert!(!in_time_window(1200, 2200, 600));
        assert!(in_time_window(1030, 900, 1700));
    }
}
