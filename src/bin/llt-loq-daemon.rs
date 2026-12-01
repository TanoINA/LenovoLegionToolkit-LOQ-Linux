//! Background user daemon for persistent refresh rate, Wayland Layer-Shell OSD & LOQ rules.

use std::env;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use llt_loq::config::Settings;
use llt_loq::daemon_logic::{AutomationCallbacks, AutomationEngine, local_now_hhmm};
use llt_loq::hardware::{
    SysfsPaths, read_active_wifi_ssid, set_brightness_percent, set_power_mode, set_refresh_rate_hz,
    sync_powerprofilesctl,
};
use llt_loq::keyboard_rgb::{find_spectrum_hidraw, set_brightness};
use llt_loq::osd::{OsdNotification, run_osd_overlay, trigger_osd};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

fn watch_login1_resume(engine: Arc<AutomationEngine>, child_holder: Arc<Mutex<Option<Child>>>) {
    let Ok(mut child) = Command::new("gdbus")
        .args([
            "monitor",
            "--system",
            "--dest",
            "org.freedesktop.login1",
            "--object-path",
            "/org/freedesktop/login1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        return;
    };
    if let Ok(mut slot) = child_holder.lock() {
        *slot = Some(child);
    }

    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(Result::ok) {
        if STOP_REQUESTED.load(Ordering::SeqCst) {
            break;
        }
        if line.contains("PrepareForSleep") && line.to_ascii_lowercase().contains("false") {
            // Give KWin/EDID a moment to settle after resume before enforcing Hz.
            for _ in 0..15 {
                if STOP_REQUESTED.load(Ordering::SeqCst) {
                    return;
                }
                thread::sleep(Duration::from_millis(100));
            }
            for msg in engine.apply_current_state("resume", true) {
                eprintln!("{msg}");
            }
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if let Some(json) = args.windows(2).find(|w| w[0] == "--osd").map(|w| w[1].as_str()) {
        if let Ok(notif) = serde_json::from_str::<OsdNotification>(json) {
            run_osd_overlay(notif);
        }
        return;
    }

    // SAFETY: registering an async-signal-safe atomic store handler for SIGINT/SIGTERM.
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }

    let engine = Arc::new(AutomationEngine::new(
        SysfsPaths::default(),
        AutomationCallbacks {
            load_settings: Box::new(|| Settings::load(None)),
            apply_hz: Box::new(set_refresh_rate_hz),
            apply_power: Box::new(set_power_mode),
            sync_quiet: Box::new(sync_powerprofilesctl),
            apply_brightness: Box::new(set_brightness_percent),
            apply_rgb_brightness: Box::new(|lvl| {
                let st = find_spectrum_hidraw();
                match st.hidraw_path.filter(|_| st.readable_writable) {
                    Some(dev) => match set_brightness(&dev, lvl) {
                        Ok(()) => (true, format!("RGB brightness {lvl}")),
                        Err(e) => (false, e),
                    },
                    None => (false, st.reason),
                }
            }),
            read_wifi_ssid: Box::new(read_active_wifi_ssid),
            now_hhmm: Box::new(local_now_hhmm),
            notify: Box::new(|kind, body, settings| {
                trigger_osd(&OsdNotification::new(
                    kind,
                    body,
                    settings.osd_position,
                    settings.osd_duration_ms,
                ));
            }),
        },
        Duration::from_millis(600),
    ));

    eprintln!("llt-loq-daemon (rust) started");
    for msg in engine.apply_current_state("startup", true) {
        eprintln!("{msg}");
    }

    let child_holder: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let resume_engine = Arc::clone(&engine);
    let resume_child = Arc::clone(&child_holder);
    let resume_thread = thread::spawn(move || watch_login1_resume(resume_engine, resume_child));

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        for msg in engine.apply_current_state("ac-poll", false) {
            eprintln!("{msg}");
        }
        for _ in 0..20 {
            if STOP_REQUESTED.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    if let Ok(mut slot) = child_holder.lock()
        && let Some(mut child) = slot.take()
    {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = resume_thread.join();
    eprintln!("llt-loq-daemon (rust) stopped");
}
