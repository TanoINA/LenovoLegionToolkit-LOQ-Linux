//! KDE system tray (ksni), single-instance Unix socket, and on-demand window supervisor.

use std::env;
use std::fs::{self, Permissions};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;

use ksni::blocking::TrayMethods;

use llt_loq::config::{Settings, runtime_user_path};
use llt_loq::hardware::{
    SysfsPaths, power_mode_label, set_battery_mode, set_power_mode, set_refresh_rate_and_persist,
};
use llt_loq::osd::{OsdKind, OsdNotification, trigger_osd};

use super::decode_logo;

static STOP_SUPERVISOR: AtomicBool = AtomicBool::new(false);
static SUPERVISOR_SIG_FD: AtomicI32 = AtomicI32::new(-1);

extern "C" fn handle_supervisor_signal(_sig: libc::c_int) {
    STOP_SUPERVISOR.store(true, Ordering::SeqCst);
    let fd = SUPERVISOR_SIG_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let b = [1u8];
        // SAFETY: writing 1 byte to a non-blocking pipe fd is POSIX async-signal-safe.
        unsafe {
            let _ = libc::write(fd, b.as_ptr().cast(), 1);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SupervisorCmd {
    Show(Option<String>),
    Quit,
}

struct LltTray {
    tx: Sender<SupervisorCmd>,
    icon_argb: Vec<u8>,
    icon_w: i32,
    icon_h: i32,
}

impl LltTray {
    fn show(&self) {
        let _ = self.tx.send(SupervisorCmd::Show(None));
    }

    fn quit(&self) {
        STOP_SUPERVISOR.store(true, Ordering::SeqCst);
        let _ = self.tx.send(SupervisorCmd::Quit);
    }

    fn apply_power(&self, mode: &'static str) {
        thread::spawn(move || {
            let settings = Settings::load(None);
            let (ok, _) = set_power_mode(mode, settings.sync_quiet_power_saver);
            if ok && settings.notify_power_mode {
                trigger_osd(&OsdNotification::new(
                    OsdKind::from_power_mode(mode),
                    power_mode_label(mode),
                    settings.osd_position,
                    settings.osd_duration_ms,
                ));
            }
        });
    }

    fn apply_battery(&self, mode: &'static str, label: &'static str) {
        thread::spawn(move || {
            let settings = Settings::load(None);
            let (ok, _) = set_battery_mode(mode);
            if ok && settings.notify_power_mode {
                trigger_osd(&OsdNotification::new(
                    OsdKind::AcConnected,
                    format!("Battery: {label}"),
                    settings.osd_position,
                    settings.osd_duration_ms,
                ));
            }
        });
    }

    fn apply_hz(&self, hz: u32) {
        thread::spawn(move || {
            let (ok, _) = set_refresh_rate_and_persist(hz, &SysfsPaths::default());
            let settings = Settings::load(None);
            if ok && settings.notify_power_mode {
                trigger_osd(&OsdNotification::new(
                    OsdKind::RefreshRate,
                    format!("{hz} Hz"),
                    settings.osd_position,
                    settings.osd_duration_ms,
                ));
            }
        });
    }
}

impl ksni::Tray for LltTray {
    fn id(&self) -> String {
        "llt-loq".to_owned()
    }

    fn title(&self) -> String {
        "Lenovo Legion Toolkit (LOQ)".to_owned()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![ksni::Icon {
            width: self.icon_w,
            height: self.icon_h,
            data: self.icon_argb.clone(),
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.show();
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::{MenuItem, StandardItem};
        vec![
            StandardItem {
                label: "Open Lenovo Legion Toolkit (LOQ)".to_owned(),
                activate: Box::new(|t: &mut Self| t.show()),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Power: Quiet".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("low-power")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Balance".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("balanced")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Performance".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("performance")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Extreme".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("max-power")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Power: Custom".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_power("custom")),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Battery: Conservation (80%)".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_battery("conservation", "Conservation")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Battery: Normal".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_battery("normal", "Normal")),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Battery: Rapid Charge".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_battery("rapid", "Rapid Charge")),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Refresh Rate: 144 Hz".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_hz(144)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Refresh Rate: 60 Hz".to_owned(),
                activate: Box::new(|t: &mut Self| t.apply_hz(60)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".to_owned(),
                activate: Box::new(|t: &mut Self| t.quit()),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn single_instance_socket_path() -> PathBuf {
    runtime_user_path("llt-loq", "sock")
}

fn parse_socket_cmd(raw: &str) -> SupervisorCmd {
    let trimmed = raw.trim();
    if trimmed == "quit" {
        return SupervisorCmd::Quit;
    }
    if let Some(page) = trimmed.strip_prefix("show:")
        && !page.is_empty()
    {
        return SupervisorCmd::Show(Some(page.to_owned()));
    }
    SupervisorCmd::Show(None)
}

fn try_notify_existing_instance(sock: &Path, page: Option<&str>) -> bool {
    if let Ok(mut stream) = UnixStream::connect(sock) {
        let msg = match page {
            Some(p) => format!("show:{p}\n"),
            None => "show\n".to_owned(),
        };
        let _ = stream.write_all(msg.as_bytes());
        return true;
    }
    false
}

fn spawn_single_instance_listener(sock: PathBuf, tx: Sender<SupervisorCmd>) -> bool {
    let _ = fs::remove_file(&sock);
    let Ok(listener) = UnixListener::bind(&sock) else {
        return false;
    };
    let _ = fs::set_permissions(&sock, Permissions::from_mode(0o600));
    thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let mut buf = [0u8; 64];
            let mut s = conn;
            let n = s.read(&mut buf).unwrap_or(0);
            let cmd = parse_socket_cmd(&String::from_utf8_lossy(&buf[..n]));
            let _ = tx.send(cmd);
        }
    });
    true
}

fn stop_window_child(slot: &mut Option<Child>) {
    let Some(mut child) = slot.take() else {
        return;
    };
    if matches!(child.try_wait(), Ok(Some(_))) {
        return;
    }
    // SAFETY: sending SIGTERM to our own spawned child PID.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    for _ in 0..20 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn spawn_window_child(page: Option<&str>) -> Option<Child> {
    let exe = env::current_exe().ok()?;
    let mut cmd = Command::new(exe);
    cmd.arg("--window");
    if let Some(p) = page {
        cmd.args(["--page", p]);
    }
    cmd.spawn().ok()
}


pub(crate) fn run_tray_supervisor(minimized: bool, initial_page: Option<&str>) {
    let sock = single_instance_socket_path();
    if try_notify_existing_instance(&sock, initial_page) {
        return;
    }

    let (tx, rx) = mpsc::channel();
    // Self-pipe + blocking watcher thread wakes rx.recv() immediately on SIGINT/SIGTERM with 0 idle wakeups.
    let mut sig_fds = [-1 as libc::c_int; 2];
    // SAFETY: valid 2-int buffer for POSIX pipe2 with CLOEXEC + NONBLOCK.
    let has_sig_pipe = unsafe { libc::pipe2(sig_fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } == 0;
    if has_sig_pipe {
        SUPERVISOR_SIG_FD.store(sig_fds[1], Ordering::SeqCst);
        let sig_tx = tx.clone();
        let read_fd = sig_fds[0];
        thread::spawn(move || {
            let mut pfd = libc::pollfd {
                fd: read_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: blocks cleanly in kernel until SIGINT/SIGTERM writes 1 byte to self-pipe.
            unsafe {
                let _ = libc::poll(&mut pfd, 1, -1);
                libc::close(read_fd);
            }
            let _ = sig_tx.send(SupervisorCmd::Quit);
        });
    }

    // SAFETY: registering an async-signal-safe atomic + self-pipe write handler for SIGINT/SIGTERM.
    unsafe {
        libc::signal(libc::SIGINT, handle_supervisor_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, handle_supervisor_signal as *const () as libc::sighandler_t);
    }

    let _ = spawn_single_instance_listener(sock.clone(), tx.clone());

    let tray_icon = match decode_logo() {
        Some((_, w, h, argb)) => (argb, w as i32, h as i32),
        None => (Vec::new(), 0, 0),
    };
    let _tray_handle = LltTray {
        tx,
        icon_argb: tray_icon.0,
        icon_w: tray_icon.1,
        icon_h: tray_icon.2,
    }
    .spawn();

    // Wayland/winit cannot hide or unminimize an existing window (set_visible is a no-op).
    // Running the GUI in an on-demand child window guarantees instant close, 0 MB VRAM in tray,
    // and reliable pop-to-front on every tray click or relaunch.
    let mut window_child: Option<Child> = if minimized {
        None
    } else {
        spawn_window_child(initial_page)
    };

    while !STOP_SUPERVISOR.load(Ordering::SeqCst) {
        if let Some(ref mut child) = window_child
            && matches!(child.try_wait(), Ok(Some(_)))
        {
            window_child = None;
            if !Settings::load(None).minimize_to_tray {
                break;
            }
        }

        // Block with 0 CPU wakeups while idle in tray; only poll 150ms while a child window is open.
        let cmd = if window_child.is_some() {
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok(c) => Some(c),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(c) => Some(c),
                Err(_) => break,
            }
        };

        if let Some(c) = cmd {
            match c {
                SupervisorCmd::Show(page_opt) => {
                    stop_window_child(&mut window_child);
                    window_child = spawn_window_child(page_opt.as_deref());
                }
                SupervisorCmd::Quit => break,
            }
        }
    }

    stop_window_child(&mut window_child);
    let _ = fs::remove_file(&sock);
    if has_sig_pipe {
        SUPERVISOR_SIG_FD.store(-1, Ordering::SeqCst);
        // SAFETY: closing write end of our own self-pipe at exit.
        unsafe {
            libc::close(sig_fds[1]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn single_instance_unix_socket_notifies_and_sets_0600() {
        let dir = tempdir().expect("tempdir");
        let sock = dir.path().join("test.sock");
        assert!(!try_notify_existing_instance(&sock, None));

        let (tx, rx) = mpsc::channel();
        assert!(spawn_single_instance_listener(sock.clone(), tx));

        let mode = fs::metadata(&sock).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        assert!(try_notify_existing_instance(&sock, None));
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).expect("show"), SupervisorCmd::Show(None));

        assert!(try_notify_existing_instance(&sock, Some("keyboard")));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).expect("show page"),
            SupervisorCmd::Show(Some("keyboard".to_owned()))
        );
        assert_eq!(parse_socket_cmd("quit\n"), SupervisorCmd::Quit);
    }
}
