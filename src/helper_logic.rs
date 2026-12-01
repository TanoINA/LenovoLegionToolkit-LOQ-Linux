//! Security-hardened, allowlisted root helper logic for Lenovo LOQ 15IRX10 sysfs writes.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::hardware::{
    FanCurvePoint, GPU_WORKING_MODES, POWER_MODES, SysfsPaths, WMI_LIMIT_LABELS, find_hwmon,
    power_mode_wmi_id, read_int, read_text,
};

const ALLOWED_TOGGLES: [&str; 4] = ["fn_lock", "camera_power", "touchpad", "winkey"];
const ALLOWED_BATTERY_MODES: [&str; 3] = ["normal", "conservation", "rapid"];

fn write_sysfs(path: &Path, val: &str) -> Result<(), String> {
    fs::write(path, val).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn apply_action(argv: &[String], paths: &SysfsPaths) -> (bool, String) {
    let Some(action) = argv.first().map(String::as_str) else {
        return (false, "Missing action".to_owned());
    };

    match action {
        "set-power-mode" => {
            let Some(mode) = (argv.len() == 2).then(|| argv[1].as_str()) else {
                return (false, format!("Invalid power mode; expected one of {}", POWER_MODES.join(", ")));
            };
            if !POWER_MODES.contains(&mode) {
                return (false, format!("Invalid power mode; expected one of {}", POWER_MODES.join(", ")));
            }
            let choices_raw = read_text(&paths.platform_profile_choices()).unwrap_or_default();
            let choices: Vec<&str> = choices_raw.split_whitespace().collect();
            if !choices.is_empty() && !choices.contains(&mode) {
                return (false, format!("Power mode '{mode}' not supported by kernel ({})", choices.join(", ")));
            }
            match write_sysfs(&paths.platform_profile(), &format!("{mode}\n")) {
                Ok(()) => (true, format!("Power mode set to {mode}")),
                Err(e) => (false, format!("Failed to set power mode: {e}")),
            }
        }

        "set-battery-mode" => {
            let Some(mode) = (argv.len() == 2).then(|| argv[1].as_str()) else {
                return (false, format!("Invalid battery mode; expected one of {}", ALLOWED_BATTERY_MODES.join(", ")));
            };
            if !ALLOWED_BATTERY_MODES.contains(&mode) {
                return (false, format!("Invalid battery mode; expected one of {}", ALLOWED_BATTERY_MODES.join(", ")));
            }
            let mut cons_path = paths.legion().join("battery_conservation");
            if !cons_path.exists() {
                cons_path = paths.ideapad().join("conservation_mode");
            }
            let rapid_path = paths.legion().join("rapidcharge");

            // Mutual exclusion: disable conflicting mode first.
            let res = match mode {
                "conservation" => {
                    if rapid_path.exists() {
                        write_sysfs(&rapid_path, "0\n")
                    } else {
                        Ok(())
                    }
                    .and_then(|()| write_sysfs(&cons_path, "1\n"))
                }
                "rapid" => {
                    if cons_path.exists() {
                        write_sysfs(&cons_path, "0\n")
                    } else {
                        Ok(())
                    }
                    .and_then(|()| write_sysfs(&rapid_path, "1\n"))
                }
                _ => {
                    let r1 = if cons_path.exists() { write_sysfs(&cons_path, "0\n") } else { Ok(()) };
                    r1.and_then(|()| if rapid_path.exists() { write_sysfs(&rapid_path, "0\n") } else { Ok(()) })
                }
            };
            match res {
                Ok(()) => (true, format!("Battery mode set to {mode}")),
                Err(e) => (false, format!("Failed to set battery mode: {e}")),
            }
        }

        "set-gpu-mode" => {
            let Some(mode) = (argv.len() == 2).then(|| argv[1].as_str()) else {
                return (false, "Invalid GPU mode".to_owned());
            };
            if !GPU_WORKING_MODES.iter().any(|(k, _)| *k == mode) {
                return (false, format!("Invalid GPU mode: {mode}"));
            }
            let gsync = paths.legion().join("gsync");
            let igpu = paths.legion().join("igpumode");
            if !gsync.exists() || !igpu.exists() {
                return (false, "GPU working mode sysfs not available".to_owned());
            }
            if mode == "dgpu" {
                return match write_sysfs(&gsync, "0\n") {
                    Ok(()) => (true, "GPU mode set to dGPU Only (reboot required)".to_owned()),
                    Err(e) => (false, format!("Failed to set GPU mode: {e}")),
                };
            }
            let igpu_val = match mode {
                "hybrid" => "0\n",
                "hybrid-igpu" => "1\n",
                _ => "2\n",
            };
            match write_sysfs(&gsync, "1\n").and_then(|()| write_sysfs(&igpu, igpu_val)) {
                Ok(()) => (true, format!("GPU mode set to {mode} (reboot may be required)")),
                Err(e) => (false, format!("Failed to set GPU mode: {e}")),
            }
        }

        "set-toggle" => {
            if argv.len() != 3 || !ALLOWED_TOGGLES.contains(&argv[1].as_str()) || !matches!(argv[2].as_str(), "0" | "1") {
                return (false, "Usage: set-toggle <fn_lock|camera_power|touchpad|winkey> <0|1>".to_owned());
            }
            let (name, val) = (argv[1].as_str(), argv[2].as_str());
            let target = if matches!(name, "fn_lock" | "camera_power") {
                paths.ideapad().join(name)
            } else {
                paths.legion().join(name)
            };
            if !target.exists() {
                return (false, format!("Toggle '{name}' not available on this hardware"));
            }
            match write_sysfs(&target, &format!("{val}\n")) {
                Ok(()) => (true, format!("{name}={val}")),
                Err(e) => (false, format!("Failed to set {name}: {e}")),
            }
        }

        "set-custom-limits" => {
            if argv.len() != 2 {
                return (false, "Usage: set-custom-limits <json_map>".to_owned());
            }
            let Ok(raw_map) = serde_json::from_str::<BTreeMap<String, i64>>(&argv[1]) else {
                return (false, "Invalid JSON limits map".to_owned());
            };
            if raw_map.is_empty() {
                return (false, "Limits map must be a non-empty JSON object".to_owned());
            }
            let mut validated = Vec::with_capacity(raw_map.len());
            for (key, val) in raw_map {
                if !WMI_LIMIT_LABELS.iter().any(|(k, _, _)| *k == key) {
                    return (false, format!("Invalid WMI limit key: {key}"));
                }
                let attr_dir = paths.wmi_other().join(&key);
                let (Some(mn), Some(mx)) = (read_int(&attr_dir.join("min_value")), read_int(&attr_dir.join("max_value"))) else {
                    return (false, format!("WMI attribute '{key}' is not available"));
                };
                if !(mn..=mx).contains(&val) {
                    return (false, format!("Value {val} out of hardware bounds [{mn}, {mx}] for {key}"));
                }
                validated.push((attr_dir.join("current_value"), val, key));
            }
            if read_text(&paths.platform_profile()).as_deref() != Some("custom")
                && let Err(e) = write_sysfs(&paths.platform_profile(), "custom\n")
            {
                return (false, format!("Could not enter custom mode: {e}"));
            }
            for (target, val, key) in &validated {
                if let Err(e) = write_sysfs(target, &format!("{val}\n")) {
                    return (false, format!("Failed to write {key}: {e}"));
                }
            }
            (true, format!("Applied {} custom limits", validated.len()))
        }

        "set-fan-curve" => {
            if argv.len() != 2 {
                return (false, "Usage: set-fan-curve <json_points>".to_owned());
            }
            let Ok(points) = serde_json::from_str::<Vec<FanCurvePoint>>(&argv[1]) else {
                return (false, "Invalid JSON fan curve".to_owned());
            };
            if points.is_empty() || points.len() > 10 {
                return (false, "Fan curve must be a list of 1..10 points".to_owned());
            }
            let Some(legion_hw) = find_hwmon("legion_hwmon", paths) else {
                return (false, "legion_hwmon not found".to_owned());
            };

            for pt in &points {
                if !(1..=10).contains(&pt.index) || !(0..=110).contains(&pt.temp_c) {
                    return (false, format!("Point {} out of safe bounds", pt.index));
                }
                // Linux hwmon pwm*_auto_point*_pwm strictly accepts 0..=255 in legion_laptop.
                if !(0..=255).contains(&pt.fan1_rpm) || !(0..=255).contains(&pt.fan2_rpm) {
                    return (false, format!("Fan PWM out of safe bounds [0, 255] at point {}", pt.index));
                }
            }
            if read_text(&paths.platform_profile()).as_deref() != Some("custom")
                && let Err(e) = write_sysfs(&paths.platform_profile(), "custom\n")
            {
                return (false, format!("Could not enter custom mode for fan curve: {e}"));
            }
            let mut written = 0usize;
            let mut warnings = Vec::new();
            for pt in &points {
                let idx = pt.index;
                let res = write_sysfs(&legion_hw.join(format!("pwm1_auto_point{idx}_temp")), &format!("{}\n", pt.temp_c))
                    .and_then(|()| write_sysfs(&legion_hw.join(format!("pwm2_auto_point{idx}_temp")), &format!("{}\n", pt.temp_c)))
                    .and_then(|()| write_sysfs(&legion_hw.join(format!("pwm1_auto_point{idx}_pwm")), &format!("{}\n", pt.fan1_rpm)))
                    .and_then(|()| write_sysfs(&legion_hw.join(format!("pwm2_auto_point{idx}_pwm")), &format!("{}\n", pt.fan2_rpm)));
                match res {
                    Ok(()) => written += 1,
                    Err(e) => warnings.push(format!("pt{idx}:{e}")),
                }
            }
            if written == 0 {
                return (false, format!("Failed writing fan curve: {}", warnings.join("; ")));
            }
            let mut msg = format!("Applied {written} fan curve points");
            if !warnings.is_empty() {
                msg.push_str(&format!(" (skipped: {})", warnings.join(", ")));
            }
            (true, msg)
        }

        "reset-fan-curve" => {
            let Some(wmi_id) = (argv.len() == 2).then(|| power_mode_wmi_id(&argv[1])).flatten() else {
                return (false, format!("Invalid power mode; expected one of {}", POWER_MODES.join(", ")));
            };
            let Some(legion_hw) = find_hwmon("legion_hwmon", paths) else {
                return (false, "legion_hwmon not found".to_owned());
            };
            let target = legion_hw.join("fancurve_defaults_powermode");
            if !target.exists() {
                return (false, "Firmware fan curve defaults not supported on this hardware".to_owned());
            }
            if read_text(&paths.platform_profile()).as_deref() == Some("max-power")
                && let Err(e) = write_sysfs(&paths.platform_profile(), "custom\n")
            {
                return (false, format!("Could not leave Extreme mode before resetting fan curve: {e}"));
            }
            match write_sysfs(&target, &format!("{wmi_id}\n")) {
                Ok(()) => (true, format!("Fan curve reset to {} defaults", argv[1])),
                Err(e) => (false, format!("Failed to reset fan curve: {e}")),
            }
        }

        "set-fan-fullspeed" => {
            if argv.len() != 2 || !matches!(argv[1].as_str(), "0" | "1") {
                return (false, "Usage: set-fan-fullspeed <0|1>".to_owned());
            }
            let target = paths.legion().join("fan_fullspeed");
            if !target.exists() {
                return (false, "fan_fullspeed not available on this hardware".to_owned());
            }
            let val = argv[1].as_str();
            let cur_mode = read_text(&paths.platform_profile());
            // LOQ 15IRX10 (EC 0x5508) safety guard: fan_fullspeed writes are only safe in Custom mode.
            if val == "0" && cur_mode.as_deref() != Some("custom") {
                return (true, "Max Fan already inactive outside Custom Mode".to_owned());
            }
            if val == "1" && cur_mode.as_deref() != Some("custom") {
                if let Err(e) = write_sysfs(&paths.platform_profile(), "custom\n") {
                    return (false, format!("Could not enter custom mode for Max Fan: {e}"));
                }
                if read_text(&paths.platform_profile()).as_deref() != Some("custom") {
                    return (false, "Refused Max Fan: system did not enter custom mode".to_owned());
                }
            }
            match write_sysfs(&target, &format!("{val}\n")) {
                Ok(()) => (
                    true,
                    if val == "1" { "Max Fan enabled (Custom Mode)" } else { "Max Fan disabled" }.to_owned(),
                ),
                Err(e) => (false, format!("Failed to set Max Fan: {e}")),
            }
        }

        _ => (false, format!("Unknown action: {action}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_f(p: std::path::PathBuf, s: &str) {
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(p, s).expect("write");
    }

    fn svec(items: &[&str]) -> Vec<String> {
        items.iter().map(|&s| s.to_owned()).collect()
    }

    #[test]
    fn rejects_unknown_and_out_of_bounds_and_enforces_ec_guards() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());
        write_f(p.platform_profile(), "max-power\n");
        write_f(p.legion().join("battery_conservation"), "0\n");
        write_f(p.legion().join("rapidcharge"), "1\n");
        write_f(p.legion().join("fan_fullspeed"), "0\n");
        write_f(p.wmi_other().join("ppt_pl1_spl/min_value"), "50\n");
        write_f(p.wmi_other().join("ppt_pl1_spl/max_value"), "85\n");
        write_f(p.wmi_other().join("ppt_pl1_spl/current_value"), "60\n");
        write_f(p.hwmon().join("hwmon1/name"), "legion_hwmon\n");
        write_f(p.hwmon().join("hwmon1/fancurve_defaults_powermode"), "0\n");

        assert!(!apply_action(&svec(&["rm-rf"]), &p).0);
        assert!(!apply_action(&svec(&["set-toggle", "../etc/passwd", "1"]), &p).0);
        assert!(!apply_action(&svec(&["set-custom-limits", r#"{"ppt_pl1_spl":999}"#]), &p).0);
        assert!(
            !apply_action(
                &svec(&["set-fan-curve", r#"[{"index":1,"temp_c":50,"fan1_rpm":256,"fan2_rpm":0}]"#]),
                &p
            )
            .0
        );

        // Battery mutual exclusion
        assert!(apply_action(&svec(&["set-battery-mode", "conservation"]), &p).0);
        assert_eq!(read_text(&p.legion().join("rapidcharge")).as_deref(), Some("0"));
        assert_eq!(read_text(&p.legion().join("battery_conservation")).as_deref(), Some("1"));

        // Reset fan curve leaves max-power first
        assert!(apply_action(&svec(&["reset-fan-curve", "balanced"]), &p).0);
        assert_eq!(read_text(&p.platform_profile()).as_deref(), Some("custom"));
        assert_eq!(read_text(&p.hwmon().join("hwmon1/fancurve_defaults_powermode")).as_deref(), Some("2"));

        // Max fan on custom works, and disabling outside custom is a safe no-op
        assert!(apply_action(&svec(&["set-fan-fullspeed", "1"]), &p).0);
        assert_eq!(read_text(&p.legion().join("fan_fullspeed")).as_deref(), Some("1"));
        write_f(p.platform_profile(), "balanced\n");
        assert!(apply_action(&svec(&["set-fan-fullspeed", "0"]), &p).0);

        // GPU working mode + fan curve + toggles
        write_f(p.legion().join("gsync"), "1\n");
        write_f(p.legion().join("igpumode"), "0\n");
        write_f(p.legion().join("touchpad"), "1\n");
        write_f(p.hwmon().join("hwmon1/fan1_max"), "5500\n");
        write_f(p.hwmon().join("hwmon1/fan2_max"), "5500\n");

        assert!(apply_action(&svec(&["set-gpu-mode", "hybrid-igpu"]), &p).0);
        assert_eq!(read_text(&p.legion().join("igpumode")).as_deref(), Some("1"));
        assert!(apply_action(&svec(&["set-gpu-mode", "dgpu"]), &p).0);
        assert_eq!(read_text(&p.legion().join("gsync")).as_deref(), Some("0"));
        assert!(apply_action(&svec(&["set-toggle", "touchpad", "0"]), &p).0);
        assert_eq!(read_text(&p.legion().join("touchpad")).as_deref(), Some("0"));

        let curve_json = r#"[{"index":1,"temp_c":50,"fan1_rpm":84,"fan2_rpm":91}]"#;
        assert!(apply_action(&svec(&["set-fan-curve", curve_json]), &p).0);
        assert_eq!(read_text(&p.platform_profile()).as_deref(), Some("custom"));
        assert_eq!(read_text(&p.hwmon().join("hwmon1/pwm1_auto_point1_pwm")).as_deref(), Some("84"));
        let bad_curve = r#"[{"index":1,"temp_c":50,"fan1_rpm":256,"fan2_rpm":91}]"#;
        assert!(!apply_action(&svec(&["set-fan-curve", bad_curve]), &p).0);
    }
}
