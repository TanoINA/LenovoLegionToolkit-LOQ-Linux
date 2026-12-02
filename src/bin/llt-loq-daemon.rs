//! Background user daemon for persistent refresh rate, Wayland Layer-Shell OSD & LOQ rules.

use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WakeReason {
    Stop,
    HardwareEvent,
    Timeout,
}

fn acknowledge_sysfs_fd(fd: libc::c_int) {
    let mut buf = [0u8; 64];
    // SAFETY: lseek + read on our valid read-only sysfs descriptor clears kernfs POLLPRI state
    // so subsequent poll() calls block cleanly until the next kernel sysfs_notify().
    unsafe {
        let _ = libc::lseek(fd, 0, libc::SEEK_SET);
        let _ = libc::read(fd, buf.as_mut_ptr().cast(), buf.len());
    }
}

fn open_uevent_socket() -> Option<libc::c_int> {
    // SAFETY: creating an unprivileged CLOEXEC+NONBLOCK NETLINK_KOBJECT_UEVENT datagram socket.
    let fd = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
            libc::NETLINK_KOBJECT_UEVENT,
        )
    };
    if fd < 0 {
        return None;
    }
    // SAFETY: sockaddr_nl is a C POD struct safe to zero-initialize.
    let mut addr: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_pid = 0;
    addr.nl_groups = 1;
    // SAFETY: binding our freshly opened netlink socket with exact sockaddr_nl length.
    let rc = unsafe {
        libc::bind(
            fd,
            (&addr as *const libc::sockaddr_nl).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        // SAFETY: closing our own socket descriptor after bind failure.
        unsafe {
            libc::close(fd);
        }
        return None;
    }
    Some(fd)
}

/// Filter kernel kobject uevents so only AC adapter, platform-profile, and Lenovo hardware events
/// trigger an immediate daemon check (ignoring noisy battery percentage or unrelated device ticks).
fn is_relevant_uevent(raw: &[u8]) -> bool {
    let mut subsystem = "";
    let mut devpath = "";
    let mut ps_type = "";
    let mut has_online = false;

    for part in raw.split(|&b| b == 0) {
        let Ok(s) = std::str::from_utf8(part) else {
            continue;
        };
        if let Some(v) = s.strip_prefix("SUBSYSTEM=") {
            subsystem = v;
        } else if let Some(v) = s.strip_prefix("DEVPATH=") {
            devpath = v;
        } else if let Some(v) = s.strip_prefix("POWER_SUPPLY_TYPE=") {
            ps_type = v;
        } else if s.starts_with("POWER_SUPPLY_ONLINE=") {
            has_online = true;
        }
    }

    match subsystem {
        "platform-profile" => true,
        "power_supply" => {
            ps_type.eq_ignore_ascii_case("Mains")
                || has_online
                || devpath.contains("/ACAD")
                || devpath.contains("/AC0")
                || devpath.contains("/ADP")
                || devpath.contains("ucsi-source-psy")
        }
        "platform" => devpath.contains("legion") || devpath.contains("VPC2004"),
        "leds" => devpath.contains("fnlock"),
        _ => false,
    }
}

struct KernelEventWatcher {
    netlink_fd: Option<libc::c_int>,
    sysfs_files: Vec<File>,
}

impl KernelEventWatcher {
    fn new(paths: &SysfsPaths) -> Self {
        let candidates: [PathBuf; 7] = [
            paths.platform_profile(),
            paths
                .root
                .join("sys/class/platform-profile/platform-profile-0/profile"),
            paths
                .root
                .join("sys/class/leds/platform::fnlock/brightness_hw_changed"),
            paths.ideapad().join("fn_lock"),
            paths.ideapad().join("camera_power"),
            paths.legion().join("touchpad"),
            paths.legion().join("winkey"),
        ];

        let mut sysfs_files = Vec::new();
        for path in candidates {
            if let Ok(file) = File::open(&path) {
                acknowledge_sysfs_fd(file.as_raw_fd());
                sysfs_files.push(file);
            }
        }

        Self {
            netlink_fd: open_uevent_socket(),
            sysfs_files,
        }
    }

    fn wait(&self, pipe_read_fd: libc::c_int, max_wait: Duration) -> WakeReason {
        let deadline = Instant::now() + max_wait;
        let mut pollfds = Vec::with_capacity(2 + self.sysfs_files.len());
        let mut uevent_buf = [0u8; 4096];

        loop {
            if STOP_REQUESTED.load(Ordering::SeqCst) {
                return WakeReason::Stop;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return WakeReason::Timeout;
            }

            pollfds.clear();
            let pipe_idx = if pipe_read_fd >= 0 {
                let idx = pollfds.len();
                pollfds.push(libc::pollfd {
                    fd: pipe_read_fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
                Some(idx)
            } else {
                None
            };

            let nl_idx = if let Some(nl_fd) = self.netlink_fd {
                let idx = pollfds.len();
                pollfds.push(libc::pollfd {
                    fd: nl_fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
                Some(idx)
            } else {
                None
            };

            let sysfs_start = pollfds.len();
            for file in &self.sysfs_files {
                pollfds.push(libc::pollfd {
                    fd: file.as_raw_fd(),
                    events: libc::POLLPRI | libc::POLLERR,
                    revents: 0,
                });
            }

            if pollfds.is_empty() {
                thread::sleep(remaining);
                return WakeReason::Timeout;
            }

            let timeout_ms = remaining.as_millis().min(i32::MAX as u128) as libc::c_int;
            // SAFETY: pollfds holds valid open fds owned by this process for the duration of poll().
            let ready = unsafe { libc::poll(pollfds.as_mut_ptr(), pollfds.len() as libc::nfds_t, timeout_ms) };
            if ready < 0 {
                if STOP_REQUESTED.load(Ordering::SeqCst) {
                    return WakeReason::Stop;
                }
                continue;
            }
            if ready == 0 {
                return WakeReason::Timeout;
            }

            if let Some(idx) = pipe_idx
                && (pollfds[idx].revents & libc::POLLIN) != 0
            {
                return WakeReason::Stop;
            }

            let mut hw_event = false;
            for pfd in &pollfds[sysfs_start..] {
                if (pfd.revents & (libc::POLLPRI | libc::POLLERR)) != 0 {
                    acknowledge_sysfs_fd(pfd.fd);
                    hw_event = true;
                }
            }

            if let Some(idx) = nl_idx
                && (pollfds[idx].revents & libc::POLLIN) != 0
            {
                let nl_fd = pollfds[idx].fd;
                // Drain all queued uevents so POLLIN clears cleanly and rapid bursts coalesce.
                for _ in 0..64 {
                    // SAFETY: valid buffer and non-blocking netlink socket fd.
                    let n = unsafe {
                        libc::recv(
                            nl_fd,
                            uevent_buf.as_mut_ptr().cast(),
                            uevent_buf.len(),
                            libc::MSG_DONTWAIT,
                        )
                    };
                    if n <= 0 {
                        break;
                    }
                    if is_relevant_uevent(&uevent_buf[..n as usize]) {
                        hw_event = true;
                    }
                }
            }

            if hw_event {
                return WakeReason::HardwareEvent;
            }
        }
    }
}

impl Drop for KernelEventWatcher {
    fn drop(&mut self) {
        if let Some(fd) = self.netlink_fd.take() {
            // SAFETY: closing our own netlink socket descriptor on drop.
            unsafe {
                libc::close(fd);
            }
        }
    }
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

    let hw_watcher = KernelEventWatcher::new(&SysfsPaths::default());
    eprintln!(
        "llt-loq-daemon event watcher ready (netlink={}, sysfs_watches={})",
        hw_watcher.netlink_fd.is_some(),
        hw_watcher.sysfs_files.len()
    );

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        let reason = match hw_watcher.wait(pipe_read_fd, Duration::from_secs(2)) {
            WakeReason::Stop => break,
            WakeReason::HardwareEvent => "hw-event",
            WakeReason::Timeout => "ac-poll",
        };
        for msg in engine.apply_current_state(reason, false) {
            eprintln!("{msg}");
        }
    }

    drop(hw_watcher);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uevent_filter_matches_ac_and_lenovo_and_ignores_battery_noise() {
        let ac = b"change@/devices/pci0000:00/ACPI0003:00/power_supply/ACAD\0SUBSYSTEM=power_supply\0DEVPATH=/devices/pci0000:00/ACPI0003:00/power_supply/ACAD\0POWER_SUPPLY_TYPE=Mains\0POWER_SUPPLY_ONLINE=1\0";
        assert!(is_relevant_uevent(ac));

        let profile = b"change@/devices/platform/legion/platform-profile/platform-profile-0\0SUBSYSTEM=platform-profile\0DEVPATH=/devices/platform/legion/platform-profile/platform-profile-0\0";
        assert!(is_relevant_uevent(profile));

        let fnlock = b"change@/devices/pci0000:00/VPC2004:00/leds/platform::fnlock\0SUBSYSTEM=leds\0DEVPATH=/devices/pci0000:00/VPC2004:00/leds/platform::fnlock\0";
        assert!(is_relevant_uevent(fnlock));

        let battery_tick = b"change@/devices/LNXSYSTM:00/power_supply/BAT1\0SUBSYSTEM=power_supply\0DEVPATH=/devices/LNXSYSTM:00/power_supply/BAT1\0POWER_SUPPLY_TYPE=Battery\0POWER_SUPPLY_CAPACITY=79\0";
        assert!(!is_relevant_uevent(battery_tick));

        let usb_mouse = b"change@/devices/pci0000:00/usb1/1-2\0SUBSYSTEM=usb\0DEVPATH=/devices/pci0000:00/usb1/1-2\0";
        assert!(!is_relevant_uevent(usb_mouse));
    }
}
