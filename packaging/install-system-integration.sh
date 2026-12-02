#!/usr/bin/env bash
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN_DIR="${HOME}/.local/bin"
APP_DIR="${HOME}/.local/share/llt-loq"
TARGET_DIR="${CARGO_TARGET_DIR:-${HOME}/.cache/llt-loq-rust-target}"

echo "============================================================"
echo " Installing LenovoLegionToolkit-LOQ (Pure Rust / egui)"
echo "============================================================"

# 1. Build optimized Rust release binaries (uses local btrfs/ext4 cache for fast builds on NTFS repos)
export PATH="${HOME}/.cargo/bin:${PATH}"
(cd "${PROJECT_DIR}" && CARGO_TARGET_DIR="${TARGET_DIR}" cargo build --release)

mkdir -p "${BIN_DIR}" "${APP_DIR}/assets"
rm -rf "${APP_DIR}/llt_loq"
install -m 0755 "${TARGET_DIR}/release/llt-loq" "${BIN_DIR}/llt-loq"
install -m 0755 "${TARGET_DIR}/release/llt-loq-cli" "${BIN_DIR}/llt-loq-cli"
install -m 0755 "${TARGET_DIR}/release/llt-loq-daemon" "${BIN_DIR}/llt-loq-daemon"
if [ -f "${PROJECT_DIR}/assets/logo.png" ]; then
  install -m 0644 "${PROJECT_DIR}/assets/logo.png" "${APP_DIR}/assets/logo.png"
fi
echo "[1/5] Installed native Rust binaries in ${BIN_DIR}"

# 2. Install root-owned allowlisted helper binary (prevents unprivileged tampering)
sudo -v
sudo install -d -m 0755 /usr/local/libexec
sudo install -m 0755 "${TARGET_DIR}/release/llt-loq-helper" /usr/local/libexec/llt-loq-helper
echo "[2/5] Installed root-owned Rust helper at /usr/local/libexec/llt-loq-helper"

# 3. Install Polkit action + passwordless rule for local active wheel users
sudo tee /usr/share/polkit-1/actions/io.github.tanoina.llt-loq.policy >/dev/null <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE policyconfig PUBLIC
 "-//freedesktop//DTD PolicyKit Policy Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/PolicyKit/1/policyconfig.dtd">
<policyconfig>
  <action id="io.github.tanoina.llt-loq.helper">
    <description>Control Lenovo LOQ hardware settings</description>
    <message>Authentication is required to adjust Lenovo LOQ hardware settings</message>
    <defaults>
      <allow_any>auth_admin</allow_any>
      <allow_inactive>auth_admin</allow_inactive>
      <allow_active>auth_admin_keep</allow_active>
    </defaults>
    <annotate key="org.freedesktop.policykit.exec.path">/usr/local/libexec/llt-loq-helper</annotate>
  </action>
</policyconfig>
EOF

sudo tee /etc/polkit-1/rules.d/50-llt-loq.rules >/dev/null <<'EOF'
// Allow local active wheel users to invoke the strictly allowlisted llt-loq-helper without repeated prompts.
polkit.addRule(function(action, subject) {
    if (action.id == "io.github.tanoina.llt-loq.helper" &&
        subject.local &&
        subject.active &&
        subject.isInGroup("wheel")) {
        return polkit.Result.YES;
    }
});
EOF
echo "[3/5] Installed Polkit policy & local wheel rule"

# 4. Install udev rules for 24-zone Spectrum RGB keyboard (ITE 048D:C693) and Ideapad hotkey input
sudo tee /etc/udev/rules.d/60-loq-15irx10-rgb.rules >/dev/null <<'EOF'
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="048d", ATTRS{idProduct}=="c693", TAG+="uaccess"
SUBSYSTEM=="input", KERNEL=="event*", ATTRS{name}=="Ideapad extra buttons", TAG+="uaccess"
EOF
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=hidraw --subsystem-match=input
echo "[4/5] Installed udev uaccess rules for ITE 8258 RGB keyboard & Ideapad hotkeys"

# 5. Install KDE desktop entry & user systemd daemon
mkdir -p "${HOME}/.local/share/applications" "${HOME}/.config/systemd/user"
cat > "${HOME}/.local/share/applications/llt-loq.desktop" <<EOF
[Desktop Entry]
Name=Lenovo Legion Toolkit (LOQ)
Comment=Hardware control for Lenovo LOQ 15IRX10 on Linux
Exec=${BIN_DIR}/llt-loq
Icon=${APP_DIR}/assets/logo.png
Type=Application
Terminal=false
Categories=System;Settings;HardwareSettings;
StartupWMClass=llt-loq
EOF

cat > "${HOME}/.config/systemd/user/llt-loq-daemon.service" <<EOF
[Unit]
Description=LLT-LOQ Persistent Refresh Rate & Power Automation Daemon
PartOf=graphical-session.target
After=graphical-session.target plasma-workspace.target

[Service]
Type=simple
ExecStart=${BIN_DIR}/llt-loq-daemon
Restart=on-failure
RestartSec=3

[Install]
WantedBy=graphical-session.target
EOF

update-desktop-database "${HOME}/.local/share/applications" 2>/dev/null || true
command -v kbuildsycoca6 >/dev/null && kbuildsycoca6 2>/dev/null || true
systemctl --user daemon-reload
systemctl --user disable llt-loq-daemon.service 2>/dev/null || true
systemctl --user enable llt-loq-daemon.service
systemctl --user restart llt-loq-daemon.service
echo "[5/5] Installed desktop launcher & restarted llt-loq-daemon.service"

echo ""
echo "============================================================"
echo " Done! Launch from KDE Application Menu or run: llt-loq"
echo "============================================================"
