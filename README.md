# Lenovo Legion Toolkit (LOQ Linux Edition)

A Rust desktop utility, CLI, and background daemon for controlling Lenovo LOQ hardware on Linux. The application implements the core workflow of [Lenovo Legion Toolkit](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit) and [LenovoLegionToolkit-LOQ](https://github.com/TanoINA/LenovoLegionToolkit-LOQ), developed and verified on a Lenovo LOQ 15IRX10 (`83JE`, Intel Core i5-13450HX, NVIDIA RTX 5050 Laptop GPU, 144Hz, BIOS `R3CN44WW`) running Fedora 45 with KDE Plasma 6 (Wayland).

Hardware access uses `legion_laptop` from [LenovoLegionLinux](https://github.com/johnfanv2/LenovoLegionLinux), `lenovo-wmi-other`, `ideapad_acpi`, and direct `hidraw` `ioctl` feature reports for the 24-zone ITE 8258 RGB keyboard. The GUI (`egui` / `eframe`), CLI, and daemon run as unprivileged native binaries; privileged `sysfs` writes are isolated inside a root-owned, allowlisted helper invoked through `pkexec`.

## Features

- Live telemetry strip for CPU, GPU, motherboard PCH, RAM, NVMe drives, fans, and battery, with PCI D3cold state checks before querying `nvidia-smi`.
- Power mode switching (Quiet, Balance, Performance, Extreme, Custom) via `/sys/firmware/acpi/platform_profile`, with optional Quiet to `power-saver` synchronization on `tuned-ppd`.
- GPU working mode selection (Hybrid, Hybrid-iGPU Only, Hybrid-Auto, dGPU Only) through `gsync` and `igpumode`, along with a Deactivate menu to inspect active dGPU processes, terminate user processes without affecting `kwin_wayland` or `Xwayland`, or switch to Hybrid-iGPU Only for the next boot.
- Battery charging profiles (Conservation at 80%, Normal, and Rapid Charge with mutual exclusion), cycle count, capacity health, live wattage, session min/max rate, and on-battery duration.
- Hardware toggles for Fn Lock, Touchpad, Win Key, Camera Power, and Flip to Start (`FBSWIF` UEFI variable), plus PipeWire speaker volume/mute and microphone mute controls.
- Display controls for refresh rate (144Hz/60Hz), resolution, KDE Wayland scaling, panel brightness, and DPMS screen off via `kscreen-doctor`, backed by `llt-loq-daemon` so refresh rate preferences persist across login, AC/USB-C PD transitions, and sleep/resume cycles.
- Custom mode with `lenovo-wmi-other` power and thermal limits clamped to BIOS bounds (including CPU Tau, GPU Dynamic Boost PPAB, GPU-to-CPU Boost, and GPU AC Offset), a 10-point `legion_hwmon` fan curve editor (separate CPU/GPU temperature thresholds with RPM readout), firmware fan curve reset per power mode, Custom-mode-guarded Max Fan (`EC 0x5508`), Discrete GPU Overclock (`gpu_oc` + NVML Core/VRAM offsets), and named presets.
- 24-zone Spectrum RGB keyboard control (`048D:C693`) with a live zone visualizer, brightness (0 to 9), profiles (1 to 6), factory reset (`0xC9`), wave direction and spiral spin options, `Audio Bounce` and `Audio Ripple` firmware effects, up to 4 colors per effect, multi-layer zone stacking, and JSON profile save/load.
- Edge-triggered automation rules with optional auto-revert on exit (Process/Proton `.exe`, Wi-Fi SSID, AC/USB-C PD, Battery percentage threshold, External Display, Lid Closed, and Time Window), HiDPI-aware Wayland Layer-Shell floating OSD notifications (power modes, AC/USB-C, refresh rate, hardware toggles, Caps/Num Lock, Microphone, Airplane Mode, and keyboard backlight), Quick Actions (Battery Saver, Balanced Daily, Gaming Mode), XDG autostart options, Wayland-native KDE tray integration (`ksni`), and single-instance Unix socket activation.
- Terminal CLI (`llt-loq-cli`) covering status, power modes, battery modes, refresh rate, panel brightness, speaker volume/mute, GPU working mode, GPU overclock, Flip to Start, Max Fan, screen off, dGPU process cleanup, OSD triggers, and keyboard RGB.

## Requirements

- Linux with KDE Plasma 6 (Wayland) and `kscreen-doctor` for display management
- Rust 1.85+ (`cargo`) for building from source
- `legion_laptop` kernel module from [LenovoLegionLinux](https://github.com/johnfanv2/LenovoLegionLinux)
- `polkit` (`pkexec`) and `systemd --user`
- Optional: `nvidia-smi` for RTX telemetry, `wpctl` (PipeWire) for speaker and microphone controls, `busctl` (`tuned-ppd`) or `powerprofilesctl` for Quiet profile sync, `notify-send` for Fn+Q notifications, and `nmcli` for Wi-Fi automation rules

## Installation

```bash
./packaging/install-system-integration.sh
```

The installer compiles release binaries for `llt-loq`, `llt-loq-cli`, `llt-loq-daemon`, and `llt-loq-helper`, copies the user binaries to `~/.local/bin`, installs the root-owned helper and Polkit rules, configures the `udev` `uaccess` rule for the `048D:C693` keyboard, and enables `llt-loq-daemon.service` under `graphical-session.target`. Once installation finishes, launch the application from the KDE application menu or run `llt-loq`.

## Command-line interface

```bash
llt-loq-cli status
llt-loq-cli power quiet            # quiet | balance | performance | extreme | custom
llt-loq-cli battery conservation   # conservation | normal | rapid
llt-loq-cli hz 144
llt-loq-cli brightness 60          # 0..100
llt-loq-cli speaker 70             # mute | unmute | 0..100
llt-loq-cli gpu-mode hybrid-auto   # hybrid | hybrid-igpu | hybrid-auto | dgpu
llt-loq-cli gpu-oc on 100 200      # off | on [core_mhz] [mem_mhz]
llt-loq-cli flip-to-start on       # on | off
llt-loq-cli max-fan on             # on | off
llt-loq-cli screen-off
llt-loq-cli kill-dgpu-apps
llt-loq-cli rgb brightness 6       # 0..9
llt-loq-cli rgb profile 1          # 1..6
llt-loq-cli rgb static "#4CC2FF"
llt-loq-cli rgb reset
llt-loq-cli rgb off
```

## Testing

```bash
cargo test
```

## Credits

- Bartosz Cichecki and the [LenovoLegionToolkit-Team](https://github.com/LenovoLegionToolkit-Team/LenovoLegionToolkit) contributors for the original Windows Lenovo Legion Toolkit, its interface design, and the Spectrum HID protocol.
- johnfanv2 and contributors for [LenovoLegionLinux](https://github.com/johnfanv2/LenovoLegionLinux), providing the kernel driver interface for fan curves, battery modes, MUX switching, and EC controls on Linux.
- [LenovoLegionToolkit-LOQ](https://github.com/TanoINA/LenovoLegionToolkit-LOQ), the Windows LOQ fork that this Linux edition parallels for LOQ 15IRX10 behavior.

## License

GNU General Public License v3.0.
