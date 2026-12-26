//! `config.toml`: everything that differs between installs. See `config.example.toml`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub link: LinkConfig,
    #[serde(default)]
    pub display: DisplayConfig,
    #[serde(default)]
    pub touch: TouchConfig,
    #[serde(default)]
    pub framework: FrameworkConfig,
    #[serde(default)]
    pub wifi: WifiConfig,
    /// Sections from before the USB link, when the controller talked to Home Assistant
    /// itself. Accepted so older config files still load; their contents are ignored.
    #[serde(rename = "home_assistant")]
    old_home_assistant: Option<toml::Value>,
    #[serde(rename = "device")]
    old_device: Option<toml::Value>,
    #[serde(rename = "dashboard")]
    old_dashboard: Option<toml::Value>,
    #[serde(rename = "aircon")]
    old_aircon: Option<toml::Value>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading config file {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("parsing config file {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    /// The names of sections that are no longer used, to warn about.
    pub fn old_sections(&self) -> Vec<&'static str> {
        [
            ("home_assistant", &self.old_home_assistant),
            ("device", &self.old_device),
            ("dashboard", &self.old_dashboard),
            ("aircon", &self.old_aircon),
        ]
        .into_iter()
        .filter(|(_, v)| v.is_some())
        .map(|(n, _)| n)
        .collect()
    }
}

/// The USB link to the aircon board.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinkConfig {
    /// The serial gadget's device (set up by `bin/usb-gadget.sh`).
    pub device: PathBuf,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self { device: "/dev/ttyGS0".into() }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayConfig {
    pub framebuffer: PathBuf,
    /// TTF/OTF font. If unset, we pick one from the Kindle's own fonts.
    pub font: Option<PathBuf>,
    /// Flash an area of the screen once it has had this many partial refreshes, to clear
    /// ghosting. The whole screen flashes only when over half of it is due.
    pub full_refresh_every: u32,
    /// FBInk waveform names for the three kinds of update we do.
    pub waveform_fast: String,
    pub waveform_partial: String,
    pub waveform_full: String,
    /// Set if black and white come out swapped.
    pub invert: bool,
    /// Clockwise rotation of the UI on the panel: 0 or 180 for portrait, 90 or 270 for
    /// landscape.
    pub rotation: u32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            framebuffer: "/dev/fb0".into(),
            font: None,
            full_refresh_every: 20,
            waveform_fast: "DU".into(),
            waveform_partial: "GL16".into(),
            waveform_full: "GC16".into(),
            invert: false,
            rotation: 90,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TouchConfig {
    /// e.g. `/dev/input/event1`. If unset, the first multitouch device is used.
    pub device: Option<PathBuf>,
    /// Coordinate fix-ups, applied after scaling to 0..1 (swap first, then invert).
    pub swap_xy: bool,
    pub invert_x: bool,
    pub invert_y: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FrameworkMode {
    /// Leave the Kindle UI running, but hide its status bar and pause the processes
    /// listed in `pause_processes` so they don't draw over us.
    Coexist,
    /// Stop the Kindle UI entirely (`stop lab126_gui`) and restart it on exit.
    Stop,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FrameworkConfig {
    pub mode: FrameworkMode,
    pub pause_processes: Vec<String>,
    /// Swallow power-button presses so the Kindle can't be put to sleep (sleep turns the
    /// touchscreen off). With this and powerd's `preventScreenSaver`, it never sleeps.
    pub block_power_button: bool,
}

impl Default for FrameworkConfig {
    fn default() -> Self {
        Self {
            mode: FrameworkMode::Stop,
            // Resumed in reverse order. Pausing Xorg is what stops existing windows (e.g.
            // blanket's battery indicator) being repainted over us; kindle_browser is started by
            // appmgrd rather than the UI job, and otherwise keeps running (and logging).
            pause_processes: ["awesome", "cvm", "blanket", "Xorg", "kindle_browser"].map(String::from).to_vec(),
            block_power_button: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WifiConfig {
    /// Join the aircon board's Wi-Fi network rather than the one in the Kindle's settings.
    pub from_board: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_uses_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.framework.mode, FrameworkMode::Stop);
        assert_eq!(c.display.rotation, 90);
        assert!(!c.wifi.from_board);
        assert_eq!(c.link.device, PathBuf::from("/dev/ttyGS0"));
        assert!(c.old_sections().is_empty());
    }

    #[test]
    fn example_config_parses() {
        let c = Config::parse(include_str!("../config.example.toml")).unwrap();
        assert_eq!(c.framework.mode, FrameworkMode::Stop);
        assert!(c.old_sections().is_empty());
    }

    #[test]
    fn old_home_assistant_configs_still_load() {
        let c = Config::parse(
            r#"
            [home_assistant]
            url = "http://192.168.1.10:8123"
            token = "abc"
            [device]
            name = "Wall"
            [dashboard]
            weather = "weather.home"
            [[dashboard.rooms]]
            name = "Lounge"
            sensor = "sensor.lounge"
            [aircon]
            power = "switch.aircon_power"
            [aircon.mode_options]
            heat = "Heat"
            [display]
            rotation = 270
            "#,
        )
        .unwrap();
        assert_eq!(c.display.rotation, 270);
        assert_eq!(c.old_sections(), ["home_assistant", "device", "dashboard", "aircon"]);
    }

    #[test]
    fn unknown_sections_are_still_errors() {
        assert!(Config::parse("[displya]
rotation = 90
").is_err());
    }
}
