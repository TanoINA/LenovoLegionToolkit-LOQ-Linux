//! Security-hardened, allowlisted root helper logic for Lenovo LOQ 15IRX10 sysfs writes.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::hardware::{
    FanCurvePoint, GPU_OC_CORE_MAX, GPU_OC_CORE_MIN, GPU_OC_MEM_MAX, GPU_OC_MEM_MIN,
    GPU_WORKING_MODES, POWER_MODES, SysfsPaths, WMI_LIMIT_LABELS, build_flip_to_start_bytes,
    find_hwmon, is_dgpu_sleeping, legion_wmi3_powerlimits_available, nvml_set_clock_offsets,
    power_mode_wmi_id, read_int, read_text, wmi_limit_fallback_bounds,
    wmi_limit_legion_sysfs_name,
};

const ALLOWED_TOGGLES: [&str; 4] = ["fn_lock", "camera_power", "touchpad", "winkey"];
const ALLOWED_BATTERY_MODES: [&str; 3] = ["normal", "conservation", "rapid"];

// Linux x86_64 <linux/fs.h> ioctl constants for clearing/restoring FS_IMMUTABLE_FL on efivarfs.
const FS_IOC_GETFLAGS: libc::c_ulong = 0x8008_6601;
const FS_IOC_SETFLAGS: libc::c_ulong = 0x4008_6602;
const FS_IMMUTABLE_FL: libc::c_ulong = 0x0000_0010;

fn write_efivar_bytes(path: &Path, bytes: &[u8], toggle_immutable: bool) -> Result<(), String> {
    if !toggle_immutable {
        return fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()));
    }
    let file = OpenOptions::new()
        .read(true)
        .open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    let fd = file.as_raw_fd();
    let mut orig_flags: libc::c_ulong = 0;
    // SAFETY: valid open efivarfs fd and stack-allocated c_ulong matching FS_IOC_GETFLAGS.
    let got_flags = unsafe { libc::ioctl(fd, FS_IOC_GETFLAGS, &mut orig_flags) } == 0;
    let had_immutable = got_flags && (orig_flags & FS_IMMUTABLE_FL) != 0;
    if had_immutable {
        let mut cleared = orig_flags & !FS_IMMUTABLE_FL;
        // SAFETY: clearing FS_IMMUTABLE_FL on efivarfs before writing the validated 8-byte payload.
        let rc = unsafe { libc::ioctl(fd, FS_IOC_SETFLAGS, &mut cleared) };
        if rc != 0 {
            return Err(format!("could not clear immutable flag on {}: {}", path.display(), std::io::Error::last_os_error()));
        }
    }
    drop(file);

    let write_res = fs::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()));

    if had_immutable
        && let Ok(reopen) = OpenOptions::new().read(true).open(path)
    {
        let mut restore = orig_flags;
        // SAFETY: restoring original FS_IMMUTABLE_FL on efivarfs after write.
        unsafe {
            let _ = libc::ioctl(reopen.as_raw_fd(), FS_IOC_SETFLAGS, &mut restore);
        }
    }
    write_res
}

fn write_sysfs(path: &Path, val: &str) -> Result<(), String> {
    fs::write(path, val).map_err(|e| format!("{}: {e}", path.display()))
}

fn write_power_mode_sysfs(paths: &SysfsPaths, mode: &str) -> Result<(), String> {
    let profile_path = paths.platform_profile();
    match write_sysfs(&profile_path, &format!("{mode}\n")) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            // Fallback to legion-laptop's numeric `powermode` sysfs if legacy platform_profile rejects custom/max-power.
            let pm_path = paths.legion().join("powermode");
            if pm_path.exists()
                && let Some(wmi_id) = power_mode_wmi_id(mode)
            {
                write_sysfs(&pm_path, &format!("{wmi_id}\n")).map_err(|e| format!("{first_err}; fallback {e}"))
            } else {
                Err(first_err)
            }
        }
    }
}

fn find_battery_charge_types(paths: &SysfsPaths) -> Option<std::path::PathBuf> {
    let entries = fs::read_dir(paths.power_supply()).ok()?;
    let mut dirs: Vec<std::path::PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        if read_text(&d.join("type")).as_deref() == Some("Battery") {
            let ct = d.join("charge_types");
            if ct.exists() {
                return Some(ct);
            }
        }
    }
    None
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
            match write_power_mode_sysfs(paths, mode) {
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
            let legion_cons = paths.legion().join("battery_conservation");
            let rapid_path = paths.legion().join("rapidcharge");
            if !legion_cons.exists()
                && !rapid_path.exists()
                && let Some(ct_path) = find_battery_charge_types(paths)
            {
                let ct_val = match mode {
                    "conservation" => "Long_Life\n",
                    "rapid" => "Fast\n",
                    _ => "Standard\n",
                };
                return match write_sysfs(&ct_path, ct_val) {
                    Ok(()) => (true, format!("Battery mode set to {mode}")),
                    Err(e) => (false, format!("Failed to set battery mode: {e}")),
                };
            }
            let cons_path = if legion_cons.exists() {
                legion_cons
            } else {
                paths.ideapad().join("conservation_mode")
            };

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
            let legion_wmi3 = legion_wmi3_powerlimits_available(paths);
            let mut validated = Vec::with_capacity(raw_map.len());
            for (key, val) in raw_map {
                if !WMI_LIMIT_LABELS.iter().any(|(k, _, _)| *k == key) {
                    return (false, format!("Invalid WMI limit key: {key}"));
                }
                let attr_dir = paths.wmi_other().join(&key);
                let legion_attr_path = wmi_limit_legion_sysfs_name(&key)
                    .map(|name| paths.legion().join(name))
                    .filter(|p| legion_wmi3 && p.exists());
                let bounds = match (read_int(&attr_dir.join("min_value")), read_int(&attr_dir.join("max_value"))) {
                    (Some(mn), Some(mx)) => Some((mn, mx)),
                    _ if legion_attr_path.is_some() => wmi_limit_fallback_bounds(&key).map(|(mn, mx, _)| (mn, mx)),
                    _ => None,
                };
                let Some((mn, mx)) = bounds else {
                    return (false, format!("WMI attribute '{key}' is not available"));
                };
                if !(mn..=mx).contains(&val) {
                    return (false, format!("Value {val} out of hardware bounds [{mn}, {mx}] for {key}"));
                }
                validated.push((attr_dir.join("current_value"), val, key));
            }
            // Write SPPT (PL2) before SPL (PL1) so coupled PL1/PL2 firmware constraints never reject raising both.
            validated.sort_by_key(|(_, _, k)| match k.as_str() {
                "ppt_pl2_sppt" => 0,
                "ppt_pl1_spl" => 1,
                _ => 2,
            });
            if read_text(&paths.platform_profile()).as_deref() != Some("custom")
                && let Err(e) = write_power_mode_sysfs(paths, "custom")
            {
                return (false, format!("Could not enter custom mode: {e}"));
            }
            let mut used_legion = false;
            for (target, val, key) in &validated {
                let legion_target = wmi_limit_legion_sysfs_name(key)
                    .map(|name| paths.legion().join(name))
                    .filter(|p| legion_wmi3 && p.exists());
                // Prefer legion_laptop WMI3 directly when lenovo-wmi-other is absent or cannot read current_value.
                let prefer_legion = legion_target.is_some() && (!target.exists() || read_int(target).is_none());
                let write_res = if prefer_legion {
                    let lt = legion_target.as_ref().expect("checked is_some");
                    used_legion = true;
                    write_sysfs(lt, &format!("{val}\n"))
                } else {
                    match write_sysfs(target, &format!("{val}\n")) {
                        Ok(()) => Ok(()),
                        Err(e) => {
                            if let Some(ref lt) = legion_target {
                                used_legion = true;
                                write_sysfs(lt, &format!("{val}\n"))
                            } else {
                                Err(e)
                            }
                        }
                    }
                };
                if let Err(e) = write_res {
                    if e.contains("Invalid argument") && paths.legion().exists() {
                        return (
                            false,
                            format!(
                                "Kernel rejected {key} (EINVAL): lenovo-wmi-other cannot verify Custom Mode while legion_laptop holds the Gamezone WMI GUID"
                            ),
                        );
                    }
                    return (false, format!("Failed to write {key}: {e}"));
                }
            }
            let via = if used_legion { " via legion_laptop WMI3" } else { "" };
            (true, format!("Applied {} custom limits{via}", validated.len()))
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
                let gpu_t = pt.gpu_temp_c.unwrap_or(pt.temp_c);
                if !(1..=10).contains(&pt.index) || !(0..=110).contains(&pt.temp_c) || !(0..=110).contains(&gpu_t) {
                    return (false, format!("Point {} out of safe bounds", pt.index));
                }
                if let Some(h) = pt.temp_hyst_c
                    && !(0..=110).contains(&h)
                {
                    return (false, format!("CPU hysteresis out of safe bounds at point {}", pt.index));
                }
                if let Some(h) = pt.gpu_temp_hyst_c
                    && !(0..=110).contains(&h)
                {
                    return (false, format!("GPU hysteresis out of safe bounds at point {}", pt.index));
                }
                // Linux hwmon pwm*_auto_point*_pwm strictly accepts 0..=255 in legion_laptop.
                if !(0..=255).contains(&pt.fan1_rpm) || !(0..=255).contains(&pt.fan2_rpm) {
                    return (false, format!("Fan PWM out of safe bounds [0, 255] at point {}", pt.index));
                }
            }
            if read_text(&paths.platform_profile()).as_deref() != Some("custom")
                && let Err(e) = write_power_mode_sysfs(paths, "custom")
            {
                return (false, format!("Could not enter custom mode for fan curve: {e}"));
            }

            // Build validated write plan including temp hysteresis (keeping min <= max) and skipping unchanged values.
            let mut plan: Vec<(std::path::PathBuf, i64)> = Vec::new();
            let mut push_if_changed = |path: std::path::PathBuf, target_val: i64, required: bool| {
                if !required && !path.exists() {
                    return;
                }
                if read_int(&path) != Some(target_val) {
                    plan.push((path, target_val));
                }
            };
            for pt in &points {
                let idx = pt.index;
                let gpu_t = pt.gpu_temp_c.unwrap_or(pt.temp_c);
                let cpu_hyst_path = legion_hw.join(format!("pwm1_auto_point{idx}_temp_hyst"));
                let gpu_hyst_path = legion_hw.join(format!("pwm2_auto_point{idx}_temp_hyst"));

                let cpu_hyst = match pt.temp_hyst_c {
                    Some(h) => Some(h.clamp(0, pt.temp_c)),
                    None if cpu_hyst_path.exists() => read_int(&cpu_hyst_path).and_then(|cur| {
                        (cur > pt.temp_c).then(|| if idx == 1 { 0 } else { (pt.temp_c - 6).max(0) })
                    }),
                    None => None,
                };
                let gpu_hyst = match pt.gpu_temp_hyst_c {
                    Some(h) => Some(h.clamp(0, gpu_t)),
                    None if gpu_hyst_path.exists() => read_int(&gpu_hyst_path).and_then(|cur| {
                        (cur > gpu_t).then(|| if idx == 1 { 0 } else { (gpu_t - 6).max(0) })
                    }),
                    None => None,
                };

                push_if_changed(legion_hw.join(format!("pwm1_auto_point{idx}_temp")), pt.temp_c, true);
                if let Some(h) = cpu_hyst {
                    push_if_changed(cpu_hyst_path, h, false);
                }
                push_if_changed(legion_hw.join(format!("pwm2_auto_point{idx}_temp")), gpu_t, true);
                if let Some(h) = gpu_hyst {
                    push_if_changed(gpu_hyst_path, h, false);
                }
                push_if_changed(legion_hw.join(format!("pwm1_auto_point{idx}_pwm")), pt.fan1_rpm, true);
                push_if_changed(legion_hw.join(format!("pwm2_auto_point{idx}_pwm")), pt.fan2_rpm, true);
            }

            if plan.is_empty() {
                return (true, format!("Fan curve already active ({} points)", points.len()));
            }

            // Snapshot every file before writing so a mid-curve failure rolls back cleanly like legion.py.
            let snapshots: Vec<(std::path::PathBuf, Option<String>)> = plan
                .iter()
                .map(|(p, _)| (p.clone(), read_text(p)))
                .collect();
            let is_live = paths.root == Path::new("/");
            let mut written_indices: Vec<usize> = Vec::with_capacity(plan.len());
            for (i, (target, val)) in plan.iter().enumerate() {
                if let Err(e) = write_sysfs(target, &format!("{val}\n")) {
                    for &wi in written_indices.iter().rev() {
                        if let Some(ref prev) = snapshots[wi].1 {
                            let _ = write_sysfs(&snapshots[wi].0, &format!("{prev}\n"));
                        }
                    }
                    return (false, format!("Failed writing fan curve ({e}); restored previous values"));
                }
                written_indices.push(i);
                // Allow LOQ EC3 (0xcf02 -> 0xc509 latch on LOQ_CMDR_ADDR bit 4) to settle before next read-modify-write.
                if is_live {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
            }
            (true, format!("Applied {} fan curve updates across {} points", plan.len(), points.len()))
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
                && let Err(e) = write_power_mode_sysfs(paths, "custom")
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
                if let Err(e) = write_power_mode_sysfs(paths, "custom") {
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

        "set-flip-to-start" => {
            if argv.len() != 2 || !matches!(argv[1].as_str(), "0" | "1") {
                return (false, "Usage: set-flip-to-start <0|1>".to_owned());
            }
            let target = paths.flip_to_start();
            if !target.exists() {
                return (false, "Flip to Start UEFI variable (FBSWIF) not available".to_owned());
            }
            let enabled = argv[1] == "1";
            let payload = build_flip_to_start_bytes(enabled);
            let is_live = paths.root == Path::new("/");
            match write_efivar_bytes(&target, &payload, is_live) {
                Ok(()) => (
                    true,
                    if enabled { "Flip to Start enabled" } else { "Flip to Start disabled" }.to_owned(),
                ),
                Err(e) => (false, format!("Failed to set Flip to Start: {e}")),
            }
        }

        "set-gpu-oc" => {
            if argv.len() < 2 || argv.len() > 4 || !matches!(argv[1].as_str(), "0" | "1") {
                return (false, "Usage: set-gpu-oc <0|1> [core_mhz] [mem_mhz]".to_owned());
            }
            if read_int(&paths.legion().join("issupportgpuoc")).unwrap_or(0) <= 0 {
                return (false, "GPU Overclock is not supported by BIOS on this hardware".to_owned());
            }
            let target = paths.legion().join("gpu_oc");
            if !target.exists() {
                return (false, "gpu_oc sysfs attribute not available".to_owned());
            }
            let enabled = argv[1] == "1";
            let (core_mhz, mem_mhz) = if enabled {
                let c = match argv.get(2) {
                    Some(s) => match s.parse::<i32>() {
                        Ok(v) if (GPU_OC_CORE_MIN..=GPU_OC_CORE_MAX).contains(&v) => v,
                        _ => {
                            return (
                                false,
                                format!("GPU core offset out of bounds [{GPU_OC_CORE_MIN}, {GPU_OC_CORE_MAX}] MHz"),
                            );
                        }
                    },
                    None => 0,
                };
                let m = match argv.get(3) {
                    Some(s) => match s.parse::<i32>() {
                        Ok(v) if (GPU_OC_MEM_MIN..=GPU_OC_MEM_MAX).contains(&v) => v,
                        _ => {
                            return (
                                false,
                                format!("GPU memory offset out of bounds [{GPU_OC_MEM_MIN}, {GPU_OC_MEM_MAX}] MHz"),
                            );
                        }
                    },
                    None => 0,
                };
                (c, m)
            } else {
                (0, 0)
            };

            if let Err(e) = write_sysfs(&target, if enabled { "1\n" } else { "0\n" }) {
                return (false, format!("Failed to write gpu_oc: {e}"));
            }

            if paths.root == Path::new("/") {
                if is_dgpu_sleeping(paths) {
                    return (
                        true,
                        if enabled {
                            "BIOS GPU OC enabled (dGPU sleeping in D3cold; offsets apply when active)".to_owned()
                        } else {
                            "GPU Overclock disabled (dGPU sleeping)".to_owned()
                        },
                    );
                }
                if let Err(e) = nvml_set_clock_offsets(core_mhz, mem_mhz) {
                    return (false, format!("BIOS gpu_oc updated, but {e}"));
                }
            }
            if enabled {
                (true, format!("GPU OC enabled (Core {core_mhz:+} MHz, VRAM {mem_mhz:+} MHz)"))
            } else {
                (true, "GPU Overclock disabled (offsets reset to 0 MHz)".to_owned())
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

        let curve_json = r#"[{"index":1,"temp_c":50,"gpu_temp_c":55,"fan1_rpm":84,"fan2_rpm":91}]"#;
        assert!(apply_action(&svec(&["set-fan-curve", curve_json]), &p).0);
        assert_eq!(read_text(&p.platform_profile()).as_deref(), Some("custom"));
        assert_eq!(read_text(&p.hwmon().join("hwmon1/pwm1_auto_point1_pwm")).as_deref(), Some("84"));
        assert_eq!(read_text(&p.hwmon().join("hwmon1/pwm2_auto_point1_temp")).as_deref(), Some("55"));
        let bad_curve = r#"[{"index":1,"temp_c":50,"fan1_rpm":256,"fan2_rpm":91}]"#;
        assert!(!apply_action(&svec(&["set-fan-curve", bad_curve]), &p).0);

        // Flip to Start UEFI var + GPU OC allowlist & bounds
        fs::create_dir_all(p.flip_to_start().parent().expect("parent")).expect("mkdir");
        fs::write(p.flip_to_start(), build_flip_to_start_bytes(false)).expect("efivar");
        assert!(apply_action(&svec(&["set-flip-to-start", "1"]), &p).0);
        assert_eq!(crate::hardware::read_flip_to_start(&p), Some(true));
        assert!(!apply_action(&svec(&["set-flip-to-start", "2"]), &p).0);

        write_f(p.legion().join("issupportgpuoc"), "5\n");
        write_f(p.legion().join("gpu_oc"), "0\n");
        assert!(apply_action(&svec(&["set-gpu-oc", "1", "100", "200"]), &p).0);
        assert_eq!(read_text(&p.legion().join("gpu_oc")).as_deref(), Some("1"));
        assert!(!apply_action(&svec(&["set-gpu-oc", "1", "999", "0"]), &p).0);
        assert!(apply_action(&svec(&["set-gpu-oc", "0"]), &p).0);
        assert_eq!(read_text(&p.legion().join("gpu_oc")).as_deref(), Some("0"));
    }

    #[test]
    fn prefers_class_platform_profile_clamps_hysteresis_and_supports_charge_types() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());

        // Legacy path + legion class path both exist: class path must win (Linux 6.14+ custom mode fix).
        let legacy = dir.path().join("sys/firmware/acpi/platform_profile");
        let class_prof = p.legion().join("platform-profile/platform-profile-0/profile");
        let class_choices = p.legion().join("platform-profile/platform-profile-0/choices");
        write_f(legacy.clone(), "balanced\n");
        write_f(class_prof.clone(), "balanced\n");
        write_f(class_choices, "low-power balanced performance max-power custom\n");
        assert_eq!(p.platform_profile(), class_prof);

        assert!(apply_action(&svec(&["set-power-mode", "custom"]), &p).0);
        assert_eq!(read_text(&class_prof).as_deref(), Some("custom"));
        assert_eq!(read_text(&legacy).as_deref(), Some("balanced"));

        // Fan curve must lower existing temp_hyst when temp drops below it (min <= max EC invariant).
        write_f(p.hwmon().join("hwmon1/name"), "legion_hwmon\n");
        write_f(p.hwmon().join("hwmon1/pwm1_auto_point5_temp"), "66\n");
        write_f(p.hwmon().join("hwmon1/pwm1_auto_point5_temp_hyst"), "58\n");
        write_f(p.hwmon().join("hwmon1/pwm2_auto_point5_temp"), "66\n");
        write_f(p.hwmon().join("hwmon1/pwm2_auto_point5_temp_hyst"), "58\n");
        write_f(p.hwmon().join("hwmon1/pwm1_auto_point5_pwm"), "48\n");
        write_f(p.hwmon().join("hwmon1/pwm2_auto_point5_pwm"), "56\n");
        let lowered = r#"[{"index":5,"temp_c":52,"gpu_temp_c":50,"fan1_rpm":84,"fan2_rpm":91}]"#;
        assert!(apply_action(&svec(&["set-fan-curve", lowered]), &p).0);
        assert_eq!(read_int(&p.hwmon().join("hwmon1/pwm1_auto_point5_temp_hyst")), Some(46));
        assert_eq!(read_int(&p.hwmon().join("hwmon1/pwm2_auto_point5_temp_hyst")), Some(44));

        // Battery charge_types fallback when legion conservation/rapidcharge are absent.
        let ct = p.power_supply().join("BAT1/charge_types");
        write_f(p.power_supply().join("BAT1/type"), "Battery\n");
        write_f(ct.clone(), "Fast [Standard] Long_Life\n");
        assert!(apply_action(&svec(&["set-battery-mode", "conservation"]), &p).0);
        assert_eq!(read_text(&ct).as_deref(), Some("Long_Life"));
    }

    #[test]
    fn custom_limits_fall_back_to_legion_wmi3_when_wmi_other_unreadable() {
        let dir = tempdir().expect("tempdir");
        let p = SysfsPaths::new(dir.path());
        write_f(p.legion().join("platform-profile/platform-profile-0/profile"), "balanced\n");
        write_f(
            p.legion().join("platform-profile/platform-profile-0/choices"),
            "low-power balanced performance max-power custom\n",
        );

        // Expose BIOS bounds via lenovo-wmi-other-0, but omit readable current_value (simulates EINVAL).
        write_f(p.wmi_other().join("ppt_pl1_spl/min_value"), "50\n");
        write_f(p.wmi_other().join("ppt_pl1_spl/max_value"), "85\n");
        write_f(p.wmi_other().join("ppt_pl1_spl/default_value"), "55\n");
        write_f(p.wmi_other().join("ppt_pl2_sppt/min_value"), "60\n");
        write_f(p.wmi_other().join("ppt_pl2_sppt/max_value"), "157\n");
        write_f(p.wmi_other().join("ppt_pl2_sppt/default_value"), "125\n");
        write_f(p.wmi_other().join("gpu_nv_cpu_boost/min_value"), "0\n");
        write_f(p.wmi_other().join("gpu_nv_cpu_boost/max_value"), "15\n");
        write_f(p.wmi_other().join("gpu_nv_cpu_boost/default_value"), "10\n");

        // Before WMI3 is enabled on legion_laptop, zero-valued legacy attrs stay non-writable.
        write_f(p.legion().join("cpu_longterm_powerlimit"), "0\n");
        let before = crate::hardware::read_wmi_limits(&p);
        assert_eq!(before.len(), 3);
        assert!(before.iter().all(|l| !l.writable && l.current.is_none()));

        // Once ACCESS_METHOD_WMI3 is active, cpu_temperature_limit exists and powerlimit reads real values.
        write_f(p.legion().join("cpu_temperature_limit"), "97\n");
        write_f(p.legion().join("cpu_longterm_powerlimit"), "65\n");
        write_f(p.legion().join("cpu_shortterm_powerlimit"), "120\n");
        let after = crate::hardware::read_wmi_limits(&p);
        let pl1 = after.iter().find(|l| l.key == "ppt_pl1_spl").expect("pl1");
        assert!(pl1.writable);
        assert_eq!(pl1.backend, "legion_laptop");
        assert_eq!(pl1.current, Some(65));
        let boost = after.iter().find(|l| l.key == "gpu_nv_cpu_boost").expect("boost");
        assert!(!boost.writable);

        let (ok, msg) = apply_action(&svec(&["set-custom-limits", r#"{"ppt_pl1_spl":75,"ppt_pl2_sppt":135}"#]), &p);
        assert!(ok, "expected ok, got: {msg}");
        assert!(msg.contains("legion_laptop WMI3"));
        assert_eq!(read_int(&p.legion().join("cpu_longterm_powerlimit")), Some(75));
        assert_eq!(read_int(&p.legion().join("cpu_shortterm_powerlimit")), Some(135));
    }
}
