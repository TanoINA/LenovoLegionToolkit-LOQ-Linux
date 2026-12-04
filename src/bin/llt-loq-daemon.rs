//! Background user daemon for persistent refresh rate, Wayland Layer-Shell OSD & LOQ rules.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use llt_loq::config::{Settings, default_config_path};
use llt_loq::daemon_logic::{AutomationCallbacks, AutomationEngine, local_now_hhmm};
use llt_loq::hardware::{
    DisplayMode, SysfsPaths, apply_saved_custom_profile, is_dgpu_sleeping, read_active_wifi_ssid,
    read_display_info, read_mic_muted, read_power_mode, read_speaker_state, set_battery_mode,
    set_brightness_percent, set_fan_fullspeed, set_gpu_oc, set_mic_muted, set_power_mode,
    set_refresh_rate_hz, set_speaker_muted, sync_powerprofilesctl,
};
use llt_loq::keyboard_rgb::{
    find_spectrum_hidraw, get_brightness, get_profile, set_brightness, set_profile,
};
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
    HotkeyEvent,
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
                || ps_type.to_ascii_uppercase().starts_with("USB")
                || has_online
                || devpath.contains("/ACAD")
                || devpath.contains("/AC0")
                || devpath.contains("/ADP")
                || devpath.contains("ucsi-source-psy")
        }
        "drm" => true,
        "platform" => devpath.contains("legion") || devpath.contains("VPC2004"),
        "leds" => devpath.contains("fnlock"),
        _ => false,
    }
}

fn open_nonblock_ro(path: &std::path::Path) -> Option<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .ok()
}

fn drain_fd_nonblock(fd: libc::c_int) -> usize {
    let mut buf = [0u8; 512];
    let mut total = 0usize;
    for _ in 0..32 {
        // SAFETY: reading from our own O_NONBLOCK fd into a valid stack buffer.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    total
}

fn find_ideapad_hotkey_input(paths: &SysfsPaths) -> Option<PathBuf> {
    let input_dir = paths.root.join("sys/class/input");
    let entries = fs::read_dir(input_dir).ok()?;
    let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    dirs.sort();
    for entry in dirs {
        let Some(fname) = entry.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.starts_with("event") {
            continue;
        }
        if let Ok(name) = fs::read_to_string(entry.join("device/name"))
            && name.trim().eq_ignore_ascii_case("Ideapad extra buttons")
        {
            return Some(PathBuf::from("/dev/input").join(fname));
        }
    }
    None
}

struct KernelEventWatcher {
    netlink_fd: Option<libc::c_int>,
    sysfs_files: Vec<File>,
    rfkill_file: Option<File>,
    hotkey_file: Option<File>,
}

impl KernelEventWatcher {
    fn new(paths: &SysfsPaths) -> Self {
        // Only register sysfs attributes whose kernel drivers actually invoke sysfs_notify().
        // Deduplicate canonical paths so legion's platform-profile-0 is watched once.
        let raw_candidates: [PathBuf; 3] = [
            paths.platform_profile(),
            paths
                .root
                .join("sys/firmware/acpi/platform_profile"),
            paths
                .root
                .join("sys/class/leds/platform::fnlock/brightness_hw_changed"),
        ];

        let mut sysfs_files = Vec::new();
        let mut seen = Vec::new();
        for path in raw_candidates {
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if seen.contains(&canon) {
                continue;
            }
            if let Ok(file) = File::open(&path) {
                acknowledge_sysfs_fd(file.as_raw_fd());
                sysfs_files.push(file);
                seen.push(canon);
            }
        }

        let rfkill_file = open_nonblock_ro(&paths.root.join("dev/rfkill")).inspect(|f| {
            // Drain initial rfkill state snapshot so poll() only wakes on future toggles.
            let _ = drain_fd_nonblock(f.as_raw_fd());
        });

        let hotkey_file = find_ideapad_hotkey_input(paths)
            .and_then(|p| open_nonblock_ro(&p))
            .inspect(|f| {
                let _ = drain_fd_nonblock(f.as_raw_fd());
            });

        Self {
            netlink_fd: open_uevent_socket(),
            sysfs_files,
            rfkill_file,
            hotkey_file,
        }
    }

    fn wait(&self, pipe_read_fd: libc::c_int, max_wait: Duration) -> WakeReason {
        let deadline = Instant::now() + max_wait;
        let mut pollfds = Vec::with_capacity(4 + self.sysfs_files.len());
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

            let rfkill_idx = if let Some(ref rf) = self.rfkill_file {
                let idx = pollfds.len();
                pollfds.push(libc::pollfd {
                    fd: rf.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                });
                Some(idx)
            } else {
                None
            };

            let hotkey_idx = if let Some(ref hk) = self.hotkey_file {
                let idx = pollfds.len();
                pollfds.push(libc::pollfd {
                    fd: hk.as_raw_fd(),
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
            let mut sysfs_event = false;
            let mut hotkey_event = false;
            for pfd in &pollfds[sysfs_start..] {
                if (pfd.revents & (libc::POLLPRI | libc::POLLERR)) != 0 {
                    acknowledge_sysfs_fd(pfd.fd);
                    hw_event = true;
                    sysfs_event = true;
                }
            }

            if let Some(idx) = rfkill_idx
                && (pollfds[idx].revents & libc::POLLIN) != 0
                && drain_fd_nonblock(pollfds[idx].fd) > 0
            {
                hw_event = true;
            }

            if let Some(idx) = hotkey_idx
                && (pollfds[idx].revents & libc::POLLIN) != 0
                && drain_fd_nonblock(pollfds[idx].fd) > 0
            {
                // Brief 25ms settle so EC/PipeWire registers hotkey toggle before we read sysfs.
                thread::sleep(Duration::from_millis(25));
                hotkey_event = true;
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
                    let slice = &uevent_buf[..n as usize];
                    if is_relevant_uevent(slice) {
                        hw_event = true;
                        if slice.windows(b"platform-profile".len()).any(|w| w == b"platform-profile") {
                            sysfs_event = true;
                        }
                    }
                }
            }

            if hotkey_event {
                return WakeReason::HotkeyEvent;
            }
            if hw_event {
                // Coalesce transient sysfs transitions (e.g. tuned rolling back platform_profile
                // to 'balanced' for ~30ms before writing 'low-power'/'performance') so the daemon
                // never reacts to an intermediate state and reverts the user's mode.
                if sysfs_event {
                    // Trailing-edge debounce: reset the 180ms quiet window whenever another
                    // sysfs change arrives (up to 650ms total) so back-to-back tuned transitions
                    // never finish mid-rollback.
                    let max_deadline = Instant::now() + Duration::from_millis(650);
                    let mut settle_deadline = Instant::now() + Duration::from_millis(180);
                    loop {
                        let now = Instant::now();
                        let eff_deadline = settle_deadline.min(max_deadline);
                        let rem = eff_deadline.saturating_duration_since(now);
                        if rem.is_zero() || STOP_REQUESTED.load(Ordering::SeqCst) {
                            break;
                        }
                        let mut drain_fds = Vec::with_capacity(1 + self.sysfs_files.len());
                        let p_idx = if pipe_read_fd >= 0 {
                            drain_fds.push(libc::pollfd {
                                fd: pipe_read_fd,
                                events: libc::POLLIN,
                                revents: 0,
                            });
                            Some(0)
                        } else {
                            None
                        };
                        let s_start = drain_fds.len();
                        for file in &self.sysfs_files {
                            drain_fds.push(libc::pollfd {
                                fd: file.as_raw_fd(),
                                events: libc::POLLPRI | libc::POLLERR,
                                revents: 0,
                            });
                        }
                        // SAFETY: drain_fds holds valid open descriptors for the duration of poll().
                        let r = unsafe {
                            libc::poll(
                                drain_fds.as_mut_ptr(),
                                drain_fds.len() as libc::nfds_t,
                                rem.as_millis().min(180) as libc::c_int,
                            )
                        };
                        if r <= 0 {
                            break;
                        }
                        if let Some(i) = p_idx
                            && (drain_fds[i].revents & libc::POLLIN) != 0
                        {
                            return WakeReason::Stop;
                        }
                        let mut saw_sysfs = false;
                        for pfd in &drain_fds[s_start..] {
                            if (pfd.revents & (libc::POLLPRI | libc::POLLERR)) != 0 {
                                acknowledge_sysfs_fd(pfd.fd);
                                saw_sysfs = true;
                            }
                        }
                        if saw_sysfs {
                            settle_deadline = Instant::now() + Duration::from_millis(180);
                        }
                    }
                }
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

fn reapply_saved_hardware_state(tag: &str) {
    let paths = SysfsPaths::default();
    let settings = Settings::load(None);
    let (cur_mode, _) = read_power_mode(&paths);
    if cur_mode == "custom" {
        let notes = apply_saved_custom_profile(&settings);
        if !notes.is_empty() {
            eprintln!("[{tag}] custom-profile: {}", notes.join(", "));
        }
    }
    if settings.gpu_oc_enabled
        && (settings.gpu_oc_core_mhz != 0 || settings.gpu_oc_mem_mhz != 0)
        && !is_dgpu_sleeping(&paths)
    {
        let (ok, msg) = set_gpu_oc(true, settings.gpu_oc_core_mhz, settings.gpu_oc_mem_mhz);
        eprintln!("[{tag}] gpu-oc: {} ({msg})", if ok { "OK" } else { "ERR" });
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
            reapply_saved_hardware_state("resume");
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
            apply_rgb_profile: Box::new(|prof| {
                let st = find_spectrum_hidraw();
                match st.hidraw_path.filter(|_| st.readable_writable) {
                    Some(dev) => match set_profile(&dev, prof) {
                        Ok(()) => (true, format!("RGB profile {prof}")),
                        Err(e) => (false, e),
                    },
                    None => (false, st.reason),
                }
            }),
            apply_battery_mode: Box::new(set_battery_mode),
            apply_max_fan: Box::new(set_fan_fullspeed),
            apply_mic_muted: Box::new(set_mic_muted),
            apply_speaker_muted: Box::new(set_speaker_muted),
            read_wifi_ssid: Box::new(read_active_wifi_ssid),
            read_mic_muted: Box::new(read_mic_muted),
            read_speaker_muted: Box::new(|| read_speaker_state().map(|(_, m)| m)),
            read_rgb_state: Box::new(|| {
                let st = find_spectrum_hidraw();
                let dev = st.hidraw_path.filter(|_| st.readable_writable)?;
                let br = get_brightness(&dev).ok()?.min(9);
                let prof = get_profile(&dev).ok()?;
                Some((br, prof))
            }),
            read_current_hz: Box::new(|| {
                read_display_info()
                    .and_then(|d| d.current_mode)
                    .map(|m| DisplayMode::rounded_hz(&m))
            }),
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
    reapply_saved_hardware_state("startup");

    let child_holder: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));
    let resume_engine = Arc::clone(&engine);
    let resume_child = Arc::clone(&child_holder);
    let resume_thread = thread::spawn(move || watch_login1_resume(resume_engine, resume_child, pipe_read_fd));

    let hw_watcher = KernelEventWatcher::new(&SysfsPaths::default());
    eprintln!(
        "llt-loq-daemon event watcher ready (netlink={}, sysfs_watches={}, rfkill={}, hotkeys={})",
        hw_watcher.netlink_fd.is_some(),
        hw_watcher.sysfs_files.len(),
        hw_watcher.rfkill_file.is_some(),
        hw_watcher.hotkey_file.is_some()
    );

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        let reason = match hw_watcher.wait(pipe_read_fd, Duration::from_secs(2)) {
            WakeReason::Stop => break,
            WakeReason::HotkeyEvent => "hotkey",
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

        let usbc_pd = b"change@/devices/platform/USBC000:00/power_supply/ucsi-source-psy-USBC000:001\0SUBSYSTEM=power_supply\0DEVPATH=/devices/platform/USBC000:00/power_supply/ucsi-source-psy-USBC000:001\0POWER_SUPPLY_TYPE=USB\0";
        assert!(is_relevant_uevent(usbc_pd));

        let drm = b"change@/devices/pci0000:00/drm/card1\0SUBSYSTEM=drm\0DEVPATH=/devices/pci0000:00/drm/card1\0";
        assert!(is_relevant_uevent(drm));
    }

    #[test]
    fn watcher_wakes_on_signal_pipe_and_respects_timeout() {
        let watcher = KernelEventWatcher {
            netlink_fd: None,
            sysfs_files: Vec::new(),
            rfkill_file: None,
            hotkey_file: None,
        };
        let (r, w) = create_signal_pipe().expect("pipe");

        let t0 = Instant::now();
        assert_eq!(watcher.wait(r, Duration::from_millis(40)), WakeReason::Timeout);
        assert!(t0.elapsed() >= Duration::from_millis(30));

        let b = [1u8];
        // SAFETY: writing 1 byte to our own test pipe fd.
        unsafe {
            let _ = libc::write(w, b.as_ptr().cast(), 1);
        }
        let t1 = Instant::now();
        assert_eq!(watcher.wait(r, Duration::from_secs(2)), WakeReason::Stop);
        assert!(t1.elapsed() < Duration::from_millis(200));

        // SAFETY: closing test pipe fds.
        unsafe {
            libc::close(r);
            libc::close(w);
        }
    }
}
