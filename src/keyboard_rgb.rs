//! 24-zone Lenovo Spectrum RGB keyboard control over Linux hidraw (ITE 048D:C693).
//!
//! Implements the exact 960-byte HID feature report protocol from LenovoLegionToolkit.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const REPORT_SIZE: usize = 960;
pub const REPORT_ID: u8 = 0x07;
pub const ITE_VENDOR_ID: &str = "0000048D";
pub const LOQ_SPECTRUM_PRODUCT_ID: &str = "0000C693";
pub const ALL_LIGHTS_KEYCODE: u16 = 0x0065;
pub const ZONE_24_KEYCODES: [u16; 24] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
];

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpectrumOp {
    ProfileChange = 0xC8,
    ProfileDefault = 0xC9,
    GetProfile = 0xCA,
    EffectChange = 0xCB,
    GetBrightness = 0xCD,
    SetBrightness = 0xCE,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpectrumEffectType {
    SpiralRainbow = 1,
    RainbowWave = 2,
    ColorChange = 3,
    ColorPulse = 4,
    ColorWave = 5,
    Smooth = 6,
    AudioRipple = 9,
    AudioBounce = 10,
    Always = 11,
}

impl SpectrumEffectType {
    pub const ALL: [Self; 9] = [
        Self::Always,
        Self::RainbowWave,
        Self::SpiralRainbow,
        Self::ColorPulse,
        Self::ColorWave,
        Self::ColorChange,
        Self::Smooth,
        Self::AudioBounce,
        Self::AudioRipple,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Always => "Static Color",
            Self::RainbowWave => "Rainbow Wave",
            Self::SpiralRainbow => "Spiral Rainbow",
            Self::ColorPulse => "Color Pulse",
            Self::ColorWave => "Color Wave",
            Self::ColorChange => "Color Change",
            Self::Smooth => "Smooth",
            Self::AudioBounce => "Audio Bounce",
            Self::AudioRipple => "Audio Ripple",
        }
    }

    pub const fn supports_color_mode(self) -> bool {
        matches!(
            self,
            Self::Always | Self::ColorChange | Self::ColorPulse | Self::ColorWave | Self::Smooth
        )
    }

    pub const fn is_all_lights_effect(self) -> bool {
        matches!(self, Self::AudioBounce | Self::AudioRipple)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpectrumEffectLayer {
    pub effect_type: SpectrumEffectType,
    pub colors: Vec<[u8; 3]>,
    pub speed: u8,
    pub direction: u8,
    pub clockwise: u8,
    pub keycodes: Vec<u16>,
}

impl SpectrumEffectLayer {
    pub fn new(effect_type: SpectrumEffectType, colors: Vec<[u8; 3]>, speed: u8, keycodes: Vec<u16>) -> Self {
        Self {
            effect_type,
            colors,
            speed,
            direction: 4,
            clockwise: 1,
            keycodes,
        }
    }
}

pub const DIRECTIONS: [(u8, &str); 4] = [
    (4, "Left to Right"),
    (3, "Right to Left"),
    (1, "Bottom to Top"),
    (2, "Top to Bottom"),
];

pub const CLOCKWISE_MODES: [(u8, &str); 2] = [(1, "Clockwise"), (2, "Counter-Clockwise")];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpectrumDeviceStatus {
    pub hidraw_path: Option<PathBuf>,
    pub readable_writable: bool,
    pub reason: String,
}

const fn ioc(dir: u32, ioc_type: u32, nr: u32, size: u32) -> libc::c_ulong {
    ((dir << 30) | (size << 16) | (ioc_type << 8) | nr) as libc::c_ulong
}

const fn hidiocsfeature(len: usize) -> libc::c_ulong {
    ioc(3, b'H' as u32, 0x06, len as u32)
}

const fn hidiocgfeature(len: usize) -> libc::c_ulong {
    ioc(3, b'H' as u32, 0x07, len as u32)
}

pub fn build_simple_report(op: SpectrumOp, payload: &[u8]) -> [u8; REPORT_SIZE] {
    let mut buf = [0u8; REPORT_SIZE];
    buf[0] = REPORT_ID;
    buf[1] = op as u8;
    buf[2] = 0xC0;
    buf[3] = 0x03;
    let end = (4 + payload.len()).min(REPORT_SIZE);
    buf[4..end].copy_from_slice(&payload[..(end - 4)]);
    buf
}

pub fn build_effects_report(profile: u8, layers: &[SpectrumEffectLayer]) -> Result<[u8; REPORT_SIZE], String> {
    if !(1..=6).contains(&profile) {
        return Err("profile must be between 1 and 6".to_owned());
    }
    if layers.is_empty() || layers.len() > 6 {
        return Err("effect layer count must be between 1 and 6".to_owned());
    }

    let mut body = Vec::with_capacity(128);
    body.extend_from_slice(&[profile, 0x01, 0x01]);

    for (idx, layer) in layers.iter().enumerate() {
        if layer.colors.len() > 4 {
            return Err("maximum 4 colors allowed per RGB effect layer".to_owned());
        }
        let keys: &[u16] = if layer.effect_type.is_all_lights_effect() || layer.keycodes.is_empty() {
            &[ALL_LIGHTS_KEYCODE]
        } else {
            &layer.keycodes
        };
        let colors: &[[u8; 3]] = if layer.effect_type.supports_color_mode() {
            &layer.colors
        } else {
            &[]
        };
        let color_mode = if !colors.is_empty() {
            2
        } else if layer.effect_type.supports_color_mode() {
            1
        } else {
            0
        };
        let eff_speed = if layer.effect_type == SpectrumEffectType::Always {
            0
        } else {
            layer.speed.clamp(1, 3)
        };
        let eff_dir = if matches!(
            layer.effect_type,
            SpectrumEffectType::RainbowWave | SpectrumEffectType::ColorWave
        ) {
            layer.direction
        } else {
            0
        };
        let eff_cw = if layer.effect_type == SpectrumEffectType::SpiralRainbow {
            layer.clockwise
        } else {
            0
        };

        body.push((idx + 1) as u8);
        body.extend_from_slice(&[
            0x06,
            0x01,
            layer.effect_type as u8,
            0x02,
            eff_speed,
            0x03,
            eff_cw,
            0x04,
            eff_dir,
            0x05,
            color_mode,
            0x06,
            0x00,
        ]);
        body.push(colors.len() as u8);
        for [r, g, b] in colors {
            body.extend_from_slice(&[*r, *g, *b]);
        }
        body.push(keys.len() as u8);
        for &kc in keys {
            body.extend_from_slice(&kc.to_le_bytes());
        }
    }

    if 4 + body.len() > REPORT_SIZE {
        return Err("effect layers exceed 960-byte Spectrum HID report limit".to_owned());
    }

    let mut buf = [0u8; REPORT_SIZE];
    buf[0] = REPORT_ID;
    buf[1] = SpectrumOp::EffectChange as u8;
    buf[2..4].copy_from_slice(&(body.len() as u16).to_le_bytes());
    buf[4..4 + body.len()].copy_from_slice(&body);
    Ok(buf)
}

pub fn parse_zone_states(resp: &[u8]) -> BTreeMap<u16, [u8; 3]> {
    let mut zones = BTreeMap::new();
    let limit = resp.len().min(REPORT_SIZE);
    let mut off = 4;
    while off + 5 <= limit {
        let kc = u16::from_le_bytes([resp[off], resp[off + 1]]);
        if kc > 0 {
            zones.entry(kc).or_insert([resp[off + 2], resp[off + 3], resp[off + 4]]);
        }
        off += 5;
    }
    zones
}

fn send_feature(dev_path: &Path, mut report: [u8; REPORT_SIZE], read_response: bool) -> io::Result<[u8; REPORT_SIZE]> {
    let file = OpenOptions::new().read(true).write(true).open(dev_path)?;
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is a valid open hidraw descriptor and `report` is a valid 960-byte buffer matching the ioctl size.
    let rc = unsafe { libc::ioctl(fd, hidiocsfeature(REPORT_SIZE), report.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    if !read_response {
        return Ok(report);
    }
    let mut resp = [0u8; REPORT_SIZE];
    resp[0] = REPORT_ID;
    // SAFETY: `fd` is open and `resp` is a 960-byte writable buffer matching HIDIOCGFEATURE(960).
    let rc2 = unsafe { libc::ioctl(fd, hidiocgfeature(REPORT_SIZE), resp.as_mut_ptr()) };
    if rc2 < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(resp)
}

pub fn get_zone_states(dev_path: &Path) -> io::Result<BTreeMap<u16, [u8; 3]>> {
    let file = OpenOptions::new().read(true).write(true).open(dev_path)?;
    let fd = file.as_raw_fd();
    let mut resp = [0u8; REPORT_SIZE];
    resp[0] = REPORT_ID;
    // SAFETY: `fd` is open and `resp` is a valid 960-byte buffer matching HIDIOCGFEATURE(960).
    let rc = unsafe { libc::ioctl(fd, hidiocgfeature(REPORT_SIZE), resp.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(parse_zone_states(&resp))
}

pub fn get_brightness(dev_path: &Path) -> io::Result<u8> {
    let resp = send_feature(dev_path, build_simple_report(SpectrumOp::GetBrightness, &[]), true)?;
    Ok(resp[4])
}

pub fn set_brightness(dev_path: &Path, level: u8) -> Result<(), String> {
    if level > 9 {
        return Err("brightness must be 0..9".to_owned());
    }
    send_feature(dev_path, build_simple_report(SpectrumOp::SetBrightness, &[level]), false)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn get_profile(dev_path: &Path) -> io::Result<u8> {
    let resp = send_feature(dev_path, build_simple_report(SpectrumOp::GetProfile, &[]), true)?;
    Ok(resp[4].clamp(1, 6))
}

pub fn set_profile(dev_path: &Path, profile: u8) -> Result<(), String> {
    if !(1..=6).contains(&profile) {
        return Err("profile must be 1..6".to_owned());
    }
    send_feature(dev_path, build_simple_report(SpectrumOp::ProfileChange, &[profile]), false)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn reset_profile_default(dev_path: &Path, profile: u8) -> Result<(), String> {
    if !(1..=6).contains(&profile) {
        return Err("profile must be 1..6".to_owned());
    }
    send_feature(dev_path, build_simple_report(SpectrumOp::ProfileDefault, &[profile]), false)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn apply_effects(dev_path: &Path, layers: &[SpectrumEffectLayer], profile: Option<u8>) -> Result<(), String> {
    let active_profile = match profile {
        Some(p) => p,
        None => get_profile(dev_path).map_err(|e| e.to_string())?,
    };
    let normalized: Vec<SpectrumEffectLayer> = layers
        .iter()
        .map(|l| {
            let mut copy = l.clone();
            if copy.effect_type.is_all_lights_effect() {
                copy.keycodes = vec![ALL_LIGHTS_KEYCODE];
                copy.colors.clear();
            } else if copy.keycodes.is_empty() {
                copy.keycodes = ZONE_24_KEYCODES.to_vec();
            }
            copy
        })
        .collect();
    let report = build_effects_report(active_profile, &normalized)?;
    send_feature(dev_path, report, false)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn apply_effect(
    dev_path: &Path,
    effect_type: SpectrumEffectType,
    colors: Vec<[u8; 3]>,
    speed: u8,
    profile: Option<u8>,
    keycodes: Vec<u16>,
) -> Result<(), String> {
    apply_effects(
        dev_path,
        &[SpectrumEffectLayer::new(effect_type, colors, speed, keycodes)],
        profile,
    )
}

pub fn find_spectrum_hidraw() -> SpectrumDeviceStatus {
    find_spectrum_hidraw_with(Path::new("/sys/class/hidraw"), |p| {
        OpenOptions::new().read(true).write(true).open(p).is_ok()
    }, |p| get_brightness(p).map(|_| ()))
}

pub fn find_spectrum_hidraw_with<A, P>(
    sysfs_hidraw: &Path,
    is_accessible: A,
    probe: P,
) -> SpectrumDeviceStatus
where
    A: Fn(&Path) -> bool,
    P: Fn(&Path) -> io::Result<()>,
{
    let Ok(entries) = fs::read_dir(sysfs_hidraw) else {
        return SpectrumDeviceStatus {
            hidraw_path: None,
            readable_writable: false,
            reason: "hidraw subsystem unavailable".to_owned(),
        };
    };

    let mut names: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
    names.sort();

    let mut candidates = Vec::new();
    for entry in names {
        let Ok(text) = fs::read_to_string(entry.join("device/uevent")) else {
            continue;
        };
        let upper = text.to_ascii_uppercase();
        if upper.contains(&format!(":{ITE_VENDOR_ID}:")) && upper.contains(LOQ_SPECTRUM_PRODUCT_ID)
            && let Some(name) = entry.file_name()
        {
            candidates.push(Path::new("/dev").join(name));
        }
    }

    if candidates.is_empty() {
        return SpectrumDeviceStatus {
            hidraw_path: None,
            readable_writable: false,
            reason: "ITE 8258 (048D:C693) keyboard not detected".to_owned(),
        };
    }

    let accessible: Vec<PathBuf> = candidates.iter().filter(|d| is_accessible(d)).cloned().collect();
    if accessible.is_empty() {
        let first = candidates[0].clone();
        return SpectrumDeviceStatus {
            reason: format!(
                "Permission denied on {} — run install-system-integration.sh for udev uaccess rule",
                first.display()
            ),
            hidraw_path: Some(first),
            readable_writable: false,
        };
    }

    let mut last_err = String::new();
    for dev in &accessible {
        match probe(dev) {
            Ok(()) => {
                return SpectrumDeviceStatus {
                    reason: format!("Ready ({})", dev.display()),
                    hidraw_path: Some(dev.clone()),
                    readable_writable: true,
                };
            }
            Err(e) => last_err = format!("{}: {e}", dev.display()),
        }
    }

    SpectrumDeviceStatus {
        hidraw_path: Some(accessible[0].clone()),
        readable_writable: false,
        reason: format!("Spectrum HID probe failed ({last_err})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn simple_brightness_report_matches_llt() {
        let buf = build_simple_report(SpectrumOp::SetBrightness, &[7]);
        assert_eq!(buf.len(), REPORT_SIZE);
        assert_eq!(&buf[..5], &[REPORT_ID, 0xCE, 0xC0, 0x03, 7]);
    }

    #[test]
    fn static_and_multi_layer_effect_layout() {
        let single = build_effects_report(
            1,
            &[SpectrumEffectLayer::new(SpectrumEffectType::Always, vec![[0x10, 0x20, 0x30]], 2, vec![])],
        )
        .expect("single");
        assert_eq!(u16::from_le_bytes([single[2], single[3]]), 24);
        assert_eq!(single[4], 1);
        assert_eq!(single[10], SpectrumEffectType::Always as u8);
        assert_eq!(single[18], 2);
        assert_eq!(&single[21..25], &[1, 0x10, 0x20, 0x30]);

        let multi = build_effects_report(
            2,
            &[
                SpectrumEffectLayer::new(SpectrumEffectType::Always, vec![[255, 0, 0], [0, 255, 0]], 2, vec![1, 2, 3]),
                SpectrumEffectLayer::new(SpectrumEffectType::RainbowWave, vec![], 3, vec![4, 5]),
            ],
        )
        .expect("multi");
        assert_eq!(u16::from_le_bytes([multi[2], multi[3]]), 51);
        assert_eq!(multi[4 + 3 + 28], 2); // EffectNo = 2

        // Reject > 4 colors per layer and > 6 layers
        let too_many_colors = SpectrumEffectLayer::new(
            SpectrumEffectType::Always,
            vec![[1, 2, 3]; 5],
            2,
            vec![1],
        );
        assert!(build_effects_report(1, &[too_many_colors]).is_err());
        let seven_layers = vec![
            SpectrumEffectLayer::new(SpectrumEffectType::Always, vec![[1, 2, 3]], 2, vec![1]);
            7
        ];
        assert!(build_effects_report(1, &seven_layers).is_err());

        // AudioBounce & AudioRipple are all-lights effects (0x0065) with color_mode=0
        let bounce = build_effects_report(
            1,
            &[SpectrumEffectLayer::new(SpectrumEffectType::AudioBounce, vec![[255, 0, 0]], 2, vec![1, 2])],
        )
        .expect("bounce");
        assert_eq!(bounce[10], SpectrumEffectType::AudioBounce as u8);
        assert_eq!(bounce[18], 0); // color_mode = None
        assert_eq!(bounce[21], 0); // 0 colors
        assert_eq!(bounce[22], 1); // 1 keycode (ALL_LIGHTS_KEYCODE)
        assert_eq!(u16::from_le_bytes([bounce[23], bounce[24]]), ALL_LIGHTS_KEYCODE);
    }

    #[test]
    fn parse_24_zone_states_and_probe() {
        let mut resp = [0u8; REPORT_SIZE];
        for idx in 0..24u16 {
            let off = 4 + (idx as usize) * 5;
            resp[off..off + 2].copy_from_slice(&(idx + 1).to_le_bytes());
            resp[off + 2] = (idx * 10) as u8;
            resp[off + 3] = 128;
            resp[off + 4] = (255 - idx * 5) as u8;
        }
        let zones = parse_zone_states(&resp);
        assert_eq!(zones.len(), 24);
        assert_eq!(zones[&1], [0, 128, 255]);
        assert_eq!(zones[&24], [230, 128, 140]);

        let dir = tempdir().expect("tempdir");
        for name in ["hidraw2", "hidraw3"] {
            let p = dir.path().join(name).join("device");
            fs::create_dir_all(&p).expect("mkdir");
            fs::write(p.join("uevent"), "HID_ID=0003:0000048D:0000C693\n").expect("write");
        }
        let st = find_spectrum_hidraw_with(dir.path(), |_| true, |p| {
            if p.ends_with("hidraw3") {
                Err(io::Error::from(io::ErrorKind::BrokenPipe))
            } else {
                Ok(())
            }
        });
        assert!(st.readable_writable);
        assert_eq!(st.hidraw_path, Some(PathBuf::from("/dev/hidraw2")));
    }
}
