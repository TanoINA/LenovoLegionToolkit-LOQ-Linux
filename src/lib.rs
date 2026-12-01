//! Pure Rust Lenovo Legion Toolkit (LOQ 15IRX10 Edition) core library.

pub mod config;
pub mod daemon_logic;
pub mod hardware;
pub mod helper_logic;
pub mod keyboard_rgb;
pub mod osd;
pub mod ui_widgets;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
