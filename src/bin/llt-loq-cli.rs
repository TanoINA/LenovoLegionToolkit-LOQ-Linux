//! Command-line interface for LenovoLegionToolkit-LOQ (Pure Rust).

use std::process::ExitCode;

use llt_loq::config::Settings;
use llt_loq::hardware::{
    GpuState, SysfsPaths, gpu_mode_label, kill_dgpu_processes, power_mode_label, read_battery,
    read_display_info, read_flip_to_start, read_gpu_info, read_gpu_oc_info, read_gpu_working_mode,
    read_machine_info, read_power_mode, read_system_metrics, set_battery_mode,
    set_brightness_percent, set_fan_fullspeed, set_flip_to_start, set_gpu_oc, set_gpu_working_mode,
    set_power_mode, set_refresh_rate_and_persist, set_speaker_muted, set_speaker_volume,
    turn_off_screen,
};
use llt_loq::keyboard_rgb::{
    SpectrumEffectType, apply_effect, find_spectrum_hidraw, get_profile, reset_profile_default,
    set_brightness, set_profile,
};
use llt_loq::osd::{OsdKind, OsdNotification, trigger_osd};

fn parse_power_alias(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "quiet" | "low-power" => Some("low-power"),
        "balance" | "balanced" => Some("balanced"),
        "performance" => Some("performance"),
        "extreme" | "max-power" => Some("max-power"),
        "custom" => Some("custom"),
        _ => None,
    }
}

fn parse_hex_rgb(raw: &str) -> Option<[u8; 3]> {
    let s = raw.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    Some([
        u8::from_str_radix(&s[0..2], 16).ok()?,
        u8::from_str_radix(&s[2..4], 16).ok()?,
        u8::from_str_radix(&s[4..6], 16).ok()?,
    ])
}

fn cmd_status() -> ExitCode {
    let paths = SysfsPaths::default();
    let info = read_machine_info(&paths);
    let (cur_mode, _) = read_power_mode(&paths);
    let bat = read_battery(&paths);
    let m = read_system_metrics(&paths);
    let gpu = read_gpu_info(&paths);
    let disp = read_display_info();
    let gpu_mode = read_gpu_working_mode(&paths).unwrap_or("");

    println!("Device      : {} ({}, BIOS {})", info.model, info.product_name, info.bios);
    println!("Power Mode  : {}", power_mode_label(&cur_mode));
    println!("GPU Mode    : {}", gpu_mode_label(gpu_mode));
    println!(
        "Battery     : {}% ({}, {}, mode={}, health={}%, cycles={})",
        bat.percent.map_or_else(|| "?".to_owned(), |v| v.to_string()),
        bat.status,
        if bat.ac_online { "AC" } else { "Battery" },
        bat.mode(),
        bat.health_percent.map_or_else(|| "?".to_owned(), |v| format!("{v:.1}")),
        bat.cycle_count.map_or_else(|| "?".to_owned(), |v| v.to_string()),
    );
    println!(
        "CPU & Fans  : {} | {}C | Fan1={} RPM | Fan2={} RPM",
        m.cpu_model,
        m.cpu_temp_c.map_or_else(|| "?".to_owned(), |v| format!("{v:.1}")),
        m.fan1_rpm.map_or_else(|| "?".to_owned(), |v| v.to_string()),
        m.fan2_rpm.map_or_else(|| "?".to_owned(), |v| v.to_string()),
    );
    println!(
        "RAM & Disks : {}/{} GiB (RAM {}C) | NVMe={:?}",
        m.ram_used_gb.map_or_else(|| "?".to_owned(), |v| format!("{v:.1}")),
        m.ram_total_gb.map_or_else(|| "?".to_owned(), |v| format!("{v:.1}")),
        m.ram_temp_c.map_or_else(|| "?".to_owned(), |v| format!("{v:.1}")),
        m.disk_temps_c,
    );
    match gpu.state {
        GpuState::Sleeping => println!("Discrete GPU: Powered Off (D3cold)"),
        GpuState::Active => println!(
            "Discrete GPU: {} | {}C | {}W | {} MHz | {}/{} MiB",
            gpu.name,
            gpu.temp_c.unwrap_or(0),
            gpu.power_w.unwrap_or(0.0),
            gpu.clock_mhz.unwrap_or(0),
            gpu.vram_used_mb.unwrap_or(0),
            gpu.vram_total_mb.unwrap_or(0),
        ),
        GpuState::Unavailable => println!("Discrete GPU: Unavailable"),
    }
    if let Some(d) = disp
        && let Some(cm) = d.current_mode
    {
        println!("Display     : {} {}x{}@{}Hz", d.output_name, cm.width, cm.height, cm.rounded_hz());
    }
    if let Some(fts) = read_flip_to_start(&paths) {
        println!("Flip2Start  : {}", if fts { "Enabled" } else { "Disabled" });
    }
    let oc = read_gpu_oc_info(&paths);
    if oc.supported {
        if oc.enabled && !oc.offsets_live {
            println!("GPU OC      : Enabled (dGPU sleeping)");
        } else {
            println!(
                "GPU OC      : {} (Core {:+} MHz, VRAM {:+} MHz)",
                if oc.enabled { "Enabled" } else { "Disabled" },
                oc.core_offset_mhz,
                oc.mem_offset_mhz,
            );
        }
    }
    ExitCode::SUCCESS
}

fn cmd_rgb(args: &[String]) -> (bool, String) {
    let st = find_spectrum_hidraw();
    let Some(dev) = st.hidraw_path.filter(|_| st.readable_writable) else {
        return (false, st.reason);
    };
    let Some(sub) = args.first().map(String::as_str) else {
        return (false, "Usage: llt-loq-cli rgb <off|brightness <0..9>|profile <1..6>|reset [1..6]|static <#RRGGBB>>".to_owned());
    };
    match sub {
        "off" => match set_brightness(&dev, 0) {
            Ok(()) => (true, "Keyboard RGB turned off".to_owned()),
            Err(e) => (false, e),
        },
        "brightness" => match args.get(1).and_then(|s| s.parse::<u8>().ok()) {
            Some(lvl) => match set_brightness(&dev, lvl) {
                Ok(()) => (true, format!("Keyboard RGB brightness set to {lvl}")),
                Err(e) => (false, e),
            },
            None => (false, "Usage: llt-loq-cli rgb brightness <0..9>".to_owned()),
        },
        "profile" => match args.get(1).and_then(|s| s.parse::<u8>().ok()) {
            Some(num) => match set_profile(&dev, num) {
                Ok(()) => (true, format!("Keyboard RGB profile switched to {num}")),
                Err(e) => (false, e),
            },
            None => (false, "Usage: llt-loq-cli rgb profile <1..6>".to_owned()),
        },
        "reset" => {
            let prof = match args.get(1).and_then(|s| s.parse::<u8>().ok()) {
                Some(p) => p,
                None => match get_profile(&dev) {
                    Ok(p) => p,
                    Err(e) => return (false, e.to_string()),
                },
            };
            match reset_profile_default(&dev, prof) {
                Ok(()) => (true, format!("Keyboard RGB profile {prof} reset to default")),
                Err(e) => (false, e),
            }
        }
        "static" => match args.get(1).and_then(|s| parse_hex_rgb(s)) {
            Some(col) => match apply_effect(&dev, SpectrumEffectType::Always, vec![col], 2, None, vec![]) {
                Ok(()) => (true, format!("Keyboard RGB static color set to #{:02X}{:02X}{:02X}", col[0], col[1], col[2])),
                Err(e) => (false, e),
            },
            None => (false, "Usage: llt-loq-cli rgb static <#RRGGBB>".to_owned()),
        },
        _ => (false, format!("Unknown rgb subcommand: {sub}")),
    }
}

fn usage() -> ExitCode {
    eprintln!(
        "Usage: llt-loq-cli <command>\n\
         Commands:\n  \
         status\n  \
         power <quiet|balance|performance|extreme|custom>\n  \
         battery <conservation|normal|rapid>\n  \
         hz <rate>\n  \
         brightness <0..100>\n  \
         speaker <mute|unmute|<0..100>>\n  \
         gpu-mode <hybrid|hybrid-igpu|hybrid-auto|dgpu>\n  \
         gpu-oc <off|on [core_mhz] [mem_mhz]>\n  \
         flip-to-start <on|off>\n  \
         max-fan <on|off>\n  \
         screen-off\n  \
         kill-dgpu-apps\n  \
         osd <quiet|balance|performance|extreme|custom|ac|hz|mic|airplane> [text]\n  \
         rgb <off|brightness <0..9>|profile <1..6>|reset [1..6]|static <#RRGGBB>>"
    );
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        return usage();
    };
    if cmd == "status" {
        return cmd_status();
    }
    let (ok, msg) = match cmd {
        "power" => match args.get(1).and_then(|s| parse_power_alias(s)) {
            Some(mode) => {
                let settings = Settings::load(None);
                set_power_mode(mode, settings.sync_quiet_power_saver)
            }
            None => return usage(),
        },
        "battery" => match args.get(1).map(String::as_str) {
            Some(m @ ("conservation" | "normal" | "rapid")) => set_battery_mode(m),
            _ => return usage(),
        },
        "hz" => match args.get(1).and_then(|s| s.parse::<u32>().ok()) {
            Some(rate) => set_refresh_rate_and_persist(rate, &SysfsPaths::default()),
            None => return usage(),
        },
        "brightness" => match args.get(1).and_then(|s| s.parse::<u8>().ok()) {
            Some(pct) if pct <= 100 => set_brightness_percent(pct),
            _ => return usage(),
        },
        "speaker" => match args.get(1).map(String::as_str) {
            Some("mute") => set_speaker_muted(true),
            Some("unmute") => set_speaker_muted(false),
            Some(num) => match num.parse::<u8>() {
                Ok(pct) if pct <= 100 => set_speaker_volume(pct),
                _ => return usage(),
            },
            None => return usage(),
        },
        "gpu-mode" => match args.get(1).map(String::as_str) {
            Some(m @ ("hybrid" | "hybrid-igpu" | "hybrid-auto" | "dgpu")) => set_gpu_working_mode(m),
            _ => return usage(),
        },
        "gpu-oc" => match args.get(1).map(String::as_str) {
            Some("off") => {
                let res = set_gpu_oc(false, 0, 0);
                if res.0 {
                    let mut s = Settings::load(None);
                    s.gpu_oc_enabled = false;
                    s.gpu_oc_core_mhz = 0;
                    s.gpu_oc_mem_mhz = 0;
                    let _ = s.save(None);
                }
                res
            }
            Some("on") => {
                let core = match args.get(2) {
                    Some(s) => match s.parse::<i32>() {
                        Ok(v) => v,
                        Err(_) => return usage(),
                    },
                    None => 0,
                };
                let mem = match args.get(3) {
                    Some(s) => match s.parse::<i32>() {
                        Ok(v) => v,
                        Err(_) => return usage(),
                    },
                    None => 0,
                };
                let res = set_gpu_oc(true, core, mem);
                if res.0 {
                    let mut s = Settings::load(None);
                    s.gpu_oc_enabled = true;
                    s.gpu_oc_core_mhz = core;
                    s.gpu_oc_mem_mhz = mem;
                    let _ = s.save(None);
                }
                res
            }
            _ => return usage(),
        },
        "flip-to-start" => match args.get(1).map(String::as_str) {
            Some("on") => set_flip_to_start(true),
            Some("off") => set_flip_to_start(false),
            _ => return usage(),
        },
        "max-fan" => match args.get(1).map(String::as_str) {
            Some("on") => set_fan_fullspeed(true),
            Some("off") => set_fan_fullspeed(false),
            _ => return usage(),
        },
        "screen-off" => turn_off_screen(),
        "kill-dgpu-apps" => kill_dgpu_processes(&SysfsPaths::default()),
        "osd" => {
            let Some(kind_arg) = args.get(1).map(String::as_str) else {
                return usage();
            };
            let (kind, default_txt) = match kind_arg {
                "quiet" => (OsdKind::PowerQuiet, "Quiet"),
                "balance" => (OsdKind::PowerBalance, "Balance"),
                "performance" => (OsdKind::PowerPerformance, "Performance"),
                "extreme" => (OsdKind::PowerExtreme, "Extreme"),
                "custom" => (OsdKind::PowerCustom, "Custom"),
                "ac" => (OsdKind::AcConnected, "AC Adapter Connected"),
                "hz" => (OsdKind::RefreshRate, "144 Hz"),
                "mic" => (OsdKind::MicOff, "Microphone Muted"),
                "airplane" => (OsdKind::AirplaneOn, "Airplane Mode On"),
                _ => return usage(),
            };
            let text = if args.len() > 2 {
                args[2..].join(" ")
            } else {
                default_txt.to_owned()
            };
            let settings = Settings::load(None);
            trigger_osd(&OsdNotification::new(
                kind,
                text.clone(),
                settings.osd_position,
                settings.osd_duration_ms,
            ));
            (true, format!("OSD triggered: {text}"))
        }
        "rgb" => cmd_rgb(&args[1..]),
        _ => return usage(),
    };
    if ok {
        println!("{msg}");
        ExitCode::SUCCESS
    } else {
        eprintln!("{msg}");
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_power_aliases_and_hex_rgb() {
        assert_eq!(parse_power_alias("quiet"), Some("low-power"));
        assert_eq!(parse_power_alias("Quiet"), Some("low-power"));
        assert_eq!(parse_power_alias(" PERFORMANCE "), Some("performance"));
        assert_eq!(parse_power_alias("extreme"), Some("max-power"));
        assert_eq!(parse_power_alias("invalid"), None);
        assert_eq!(parse_hex_rgb("#4CC2FF"), Some([76, 194, 255]));
        assert_eq!(parse_hex_rgb("00ff10"), Some([0, 255, 16]));
        assert_eq!(parse_hex_rgb("bad"), None);
    }
}
