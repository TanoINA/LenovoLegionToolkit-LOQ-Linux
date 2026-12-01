//! Background user daemon for persistent refresh rate, Wayland Layer-Shell OSD & LOQ rules.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use llt_loq::config::{Settings, default_config_path};
use llt_loq::daemon_logic::{AutomationCallbacks, AutomationEngine, local_now_hhmm};
use llt_loq::hardware::{
    SysfsPaths, read_active_wifi_ssid, set_brightness_percent, set_power_mode, set_refresh_rate_hz,
    sync_powerprofilesctl,
};
use llt_loq::keyboard_rgb::{find_spectrum_hidraw, set_brightness};
use llt_loq::osd::{OsdNotification, run_osd_overlay, trigger_osd};

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
static SIGNAL_PIPE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_signal(_sig: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
    let fd = SIGNAL_PIPE_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte = [1u8];
        // SAFETY: libc::write of 1 byte to a non-blocking pipe fd is POSIX async-signal-safe.
        unsafe {
            let _ = libc::write(fd, byte.as_ptr().cast(), 1);
        }
    }
}

fn create_signal_pipe() -> Option<(libc::c_int, libc::c_int)> {
    let mut fds = [-1 as libc::c_int; 2];
    // SAFETY: valid 2-int buffer for POSIX pipe2 with CLOEXEC + NONBLOCK.
    let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) };
    if rc == 0 { Some((fds[0], fds[1])) } else { None }
}

fn wait_interruptible(pipe_read_fd: libc::c_int, timeout_ms: libc::c_int) {
    if pipe_read_fd < 0 {
        thread::sleep(Duration::from_millis(timeout_ms.max(0) as u64));
        return;
    }
    let mut pfd = libc::pollfd {
        fd: pipe_read_fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: single valid stack-allocated pollfd; wakes immediately on SIGINT/SIGTERM self-pipe write.
    unsafe {
        let _ = libc::poll(&mut pfd, 1, timeout_ms);
    }
}

fn watch_login1_resume(
    engine: Arc<AutomationEngine>,
    child_holder: Arc<Mutex<Option<Child>>>,
    pipe_read_fd: libc::c_int,
) {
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
            wait_interruptible(pipe_read_fd, 1500);
            if STOP_REQUESTED.load(Ordering::SeqCst) {
                return;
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

    let sig_pipe = create_signal_pipe();
    let pipe_read_fd = sig_pipe.map_or(-1, |(r, w)| {
        SIGNAL_PIPE_WRITE_FD.store(w, Ordering::SeqCst);
        r
    });

    // SAFETY: registering an async-signal-safe atomic + self-pipe write handler for SIGINT/SIGTERM.
    unsafe {
        libc::signal(libc::SIGINT, handle_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_signal as *const () as libc::sighandler_t);
    }

    // Cache settings.json by file mtime so the 2s poll loop avoids disk reads & JSON parsing when unchanged.
    let cfg_path = default_config_path();
    let settings_cache: Mutex<(Option<SystemTime>, Settings)> =
        Mutex::new((fs::metadata(&cfg_path).and_then(|m| m.modified()).ok(), Settings::load(Some(&cfg_path))));

    let engine = Arc::new(AutomationEngine::new(
        SysfsPaths::default(),
        AutomationCallbacks {
            load_settings: Box::new(move || {
                let mtime = fs::metadata(&cfg_path).and_then(|m| m.modified()).ok();
                if let Ok(mut guard) = settings_cache.lock() {
                    if guard.0 != mtime {
                        guard.0 = mtime;
                        guard.1 = Settings::load(Some(&cfg_path));
                    }
                    return guard.1.clone();
                }
                Settings::load(Some(&cfg_path))
            }),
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
    let resume_thread = thread::spawn(move || watch_login1_resume(resume_engine, resume_child, pipe_read_fd));

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        for msg in engine.apply_current_state("ac-poll", false) {
            eprintln!("{msg}");
        }
        wait_interruptible(pipe_read_fd, 2000);
    }

    if let Ok(mut slot) = child_holder.lock()
        && let Some(mut child) = slot.take()
    {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = resume_thread.join();
    if let Some((r, w)) = sig_pipe {
        SIGNAL_PIPE_WRITE_FD.store(-1, Ordering::SeqCst);
        // SAFETY: closing our own valid pipe descriptors at clean shutdown.
        unsafe {
            libc::close(r);
            libc::close(w);
        }
    }
    eprintln!("llt-loq-daemon (rust) stopped");
}
