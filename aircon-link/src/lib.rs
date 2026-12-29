//! The link between the aircon controller (an ESP32-S3, USB host) and the Kindle wall
//! controller (a CDC-ACM serial gadget, `/dev/ttyGS0`).
//!
//! Each message is one line of JSON ending in `\n`, with its type in `"t"`. Both sides
//! ignore message types they don't know, so the protocol can grow, and drop lines that
//! don't parse or are longer than [`MAX_LINE`].
//!
//! The ESP32 is the source of truth for everything the Kindle shows. On each connection it
//! sends [`ToKindle::Hello`], [`ToKindle::Tablet`], [`ToKindle::State`], [`ToKindle::Rooms`]
//! and (once it has one) [`ToKindle::Weather`], then each again whenever it changes, and
//! `State` at least every [`HEARTBEAT`]. The Kindle sends [`ToEsp::Set`] for each tap and
//! [`ToEsp::Status`] every [`STATUS_INTERVAL`]. Either side treats [`LINK_TIMEOUT`] without
//! a message as a dead link.
//!
//! Times that both sides need to agree on are sent as ages ("this many seconds ago"), so
//! the link works even when the ESP32 has no idea of the time (no Wi-Fi since boot).

use std::fmt;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Bumped on incompatible changes. Sent in `Hello`.
pub const PROTOCOL_VERSION: u32 = 1;

/// USB ids of the Kindle's gadget (set up by `kual/aircon-controller/bin/usb-gadget.sh`):
/// Linux Foundation's "Multifunction Composite Gadget".
pub const USB_VID: u16 = 0x1d6b;
pub const USB_PID: u16 = 0x0104;

/// Longest line either side accepts. A day of hourly forecast is about 4 KB.
pub const MAX_LINE: usize = 32 * 1024;

/// The ESP32 sends `State` at least this often, so the Kindle can tell the link is alive.
pub const HEARTBEAT: Duration = Duration::from_secs(5);
/// The Kindle sends `Status` this often (and straight away when something in it changes
/// that matters, such as Wi-Fi going on or off).
pub const STATUS_INTERVAL: Duration = Duration::from_secs(60);
/// The Kindle pings this often between statuses, so the ESP32 can tell it's alive.
pub const PING_INTERVAL: Duration = Duration::from_secs(5);
/// No message for this long: the link is down.
pub const LINK_TIMEOUT: Duration = Duration::from_secs(15);

// ---------- values ----------

/// The set point's range and the step the Kindle's − / + buttons move it by.
pub const SETPOINT_MIN: f32 = 16.0;
pub const SETPOINT_MAX: f32 = 30.0;
pub const SETPOINT_STEP: f32 = 0.5;
pub const HYSTERESIS_MIN: f32 = 0.1;
pub const HYSTERESIS_MAX: f32 = 3.0;
pub const DEADBAND_MIN: f32 = 0.5;
pub const DEADBAND_MAX: f32 = 5.0;
pub const MIN_RUN_MAX: u8 = 30;
/// Tablet charging: start at or below `charge_start`, stop at or above `charge_stop` (%).
pub const CHARGE_START_MIN: u8 = 10;
pub const CHARGE_START_MAX: u8 = 60;
pub const CHARGE_STOP_MIN: u8 = 50;
pub const CHARGE_STOP_MAX: u8 = 100;
pub const CHARGE_START_DEFAULT: u8 = 40;
pub const CHARGE_STOP_DEFAULT: u8 = 75;

/// What the thermostat's room select shows when it goes by every room.
pub const AVERAGE: &str = "Average";

macro_rules! named_enum {
    ($(#[$m:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            /// The name shown in Home Assistant and sent over the link.
            pub fn name(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            /// Parses a name, ignoring case.
            pub fn parse(s: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|v| v.name().eq_ignore_ascii_case(s.trim()))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

named_enum!(
    /// The aircon's mode.
    Mode { Cool => "Cool", Heat => "Heat", FanOnly => "Fan only", Auto => "Auto" }
);
named_enum!(
    /// The fan speed.
    Fan { Low => "Low", Medium => "Medium", High => "High" }
);
named_enum!(
    /// Which way Auto is working.
    Direction { Heat => "Heat", Cool => "Cool" }
);
named_enum!(
    /// What the unit is really doing.
    Operation { Off => "Off", Heating => "Heating", Cooling => "Cooling", Fan => "Fan", NoFlow => "No flow" }
);

named_enum!(
    /// Something the Kindle (or Home Assistant) can set. The names are the MQTT topics
    /// (`<base>/<name>/set`), and the values are sent as in MQTT: `ON`/`OFF` for switches,
    /// option names for selects, numbers as text.
    Control {
        Power => "power",
        Mode => "mode",
        Fan => "fan",
        Thermostat => "thermostat",
        Setpoint => "setpoint",
        Hysteresis => "hysteresis",
        Deadband => "deadband",
        MinRun => "min_run",
        ThermostatRoom => "thermostat_room",
        TabletWifi => "tablet_wifi",
        ChargeStart => "charge_start",
        ChargeStop => "charge_stop",
    }
);

/// `ON` / `OFF`, as MQTT switches use.
pub fn on_off(on: bool) -> &'static str {
    if on { "ON" } else { "OFF" }
}

/// Parses `ON` / `OFF`, ignoring case.
pub fn parse_on_off(s: &str) -> Option<bool> {
    match s.trim() {
        v if v.eq_ignore_ascii_case("on") => Some(true),
        v if v.eq_ignore_ascii_case("off") => Some(false),
        _ => None,
    }
}

// ---------- ESP32 → Kindle ----------

/// The aircon's state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AirconState {
    pub power: bool,
    pub mode: Mode,
    pub fan: Fan,
    /// On: the thermostat switches the unit on and off around the set point. Off: continuous.
    pub thermostat: bool,
    pub setpoint: f32,
    pub hysteresis: f32,
    pub deadband: f32,
    /// Minutes.
    pub min_run: u8,
    /// [`AVERAGE`] or a room's name.
    pub thermostat_room: String,
    pub compressor: bool,
    /// The building's condenser-water pump isn't proving flow, so the unit is held off.
    pub no_flow: bool,
    pub operation: Operation,
    /// In Auto, once there's a temperature.
    pub auto_direction: Option<Direction>,
    /// What the thermostat goes by, when it has a usable (fresh) reading.
    pub thermostat_temperature: Option<f32>,
    /// e.g. "Running" or "Idle: at set point".
    pub thermostat_status: String,
    /// Seconds until the compressor may start again.
    pub lockout: u32,
    /// The ESP32's own connections.
    pub wifi: bool,
    pub mqtt: bool,
    /// Unix time, once the ESP32 has had it from SNTP. The Kindle sets its clock from it.
    pub time: Option<i64>,
}

impl AirconState {
    /// A control's current value, as `Set` would send it.
    pub fn value(&self, control: Control) -> Option<String> {
        Some(match control {
            Control::Power => on_off(self.power).into(),
            Control::Mode => self.mode.name().into(),
            Control::Fan => self.fan.name().into(),
            Control::Thermostat => on_off(self.thermostat).into(),
            Control::Setpoint => format_number(self.setpoint),
            Control::Hysteresis => format_number(self.hysteresis),
            Control::Deadband => format_number(self.deadband),
            Control::MinRun => self.min_run.to_string(),
            Control::ThermostatRoom => self.thermostat_room.clone(),
            Control::TabletWifi | Control::ChargeStart | Control::ChargeStop => return None,
        })
    }

    /// Whether anything the Kindle draws differs, ignoring the lockout countdown and the
    /// clock (which change every second and are counted locally).
    pub fn same_display(&self, other: &Self) -> bool {
        let strip = |s: &Self| Self { lockout: 0, time: None, ..s.clone() };
        strip(self) == strip(other)
    }
}

/// `22.5`, `22` (no trailing zeros).
pub fn format_number(v: f32) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// One of the rooms the thermostat can go by.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Room {
    pub name: String,
    /// The latest reading, if it's fresh enough for the thermostat to use.
    pub temperature: Option<f32>,
    /// Readings over the last hour or so, oldest first: (seconds ago, °C).
    #[serde(default)]
    pub history: Vec<(u32, f32)>,
}

/// One hour of a weather forecast.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForecastHour {
    /// Unix seconds.
    pub time: i64,
    pub temperature: Option<f32>,
    /// mm in that hour.
    pub precipitation: Option<f32>,
    pub condition: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Weather {
    /// HA's condition, e.g. `partlycloudy`.
    pub condition: String,
    pub temperature: Option<f32>,
    pub forecast: Vec<ForecastHour>,
    /// Seconds since it was fetched from HA.
    pub age: u32,
}

/// What the ESP32 wants of the tablet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabletSettings {
    /// Wi-Fi on (Home Assistant's "Tablet Wi-Fi" switch).
    pub wifi: bool,
    /// Charge at or below this battery level (%)...
    pub charge_start: u8,
    /// ...until it reaches this one.
    pub charge_stop: u8,
}

impl Default for TabletSettings {
    fn default() -> Self {
        Self { wifi: false, charge_start: CHARGE_START_DEFAULT, charge_stop: CHARGE_STOP_DEFAULT }
    }
}

/// How far setting up the board's Wi-Fi from a phone has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupStage {
    /// The hotspot is being turned on.
    Starting,
    /// Waiting for a phone to join the hotspot.
    Join,
    /// A phone has joined, and can open the page.
    Page,
    /// Trying the settings from the page.
    Trying,
    /// They work, and are saved.
    Done,
    /// Setup is over without new settings.
    Closed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub stage: SetupStage,
    /// The hotspot's name and password, and the page's address, once it's on.
    #[serde(default)]
    pub ssid: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub url: String,
    /// The network being tried, or now in use.
    #[serde(default)]
    pub network: String,
    /// Why the last attempt failed, or why setup closed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// A Wi-Fi network for the Kindle to use. `Debug` leaves the password out.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WifiNetwork {
    pub ssid: String,
    /// Empty for an open network.
    pub password: String,
}

impl fmt::Debug for WifiNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.ssid)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToKindle {
    Hello { proto: u32, fw: String },
    State(AirconState),
    Rooms { rooms: Vec<Room> },
    Weather(Weather),
    Tablet(TabletSettings),
    /// How setup is going, when that changes.
    Setup(Setup),
    /// The network the board uses. The Kindle uses it too.
    Wifi(WifiNetwork),
    /// The answer to a `Set`.
    Ack { id: u32, ok: bool, #[serde(default, skip_serializing_if = "Option::is_none")] err: Option<String> },
    /// A message type this side doesn't know (from a newer peer).
    #[serde(other)]
    Unknown,
}

// ---------- Kindle → ESP32 ----------

/// The tablet's health, published on the aircon's device in Home Assistant.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TabletStatus {
    pub battery: Option<u8>,
    /// As sysfs reports it: "Charging", "Discharging", "Full", "Not charging" or "Unknown".
    pub charging: Option<String>,
    /// Average battery current in mA: positive while charging.
    pub current: Option<i32>,
    /// Battery temperature in °C.
    pub battery_temp: Option<i32>,
    /// Seconds.
    pub uptime: Option<u64>,
    /// Whether Wi-Fi is enabled.
    pub wifi: bool,
    /// Signal strength in dBm, while connected.
    pub rssi: Option<i32>,
    /// Its IPv4 address, while connected (even if Wi-Fi should be off).
    pub ip: Option<String>,
    /// The Kindle has paused charging because the battery is within its thresholds.
    pub charge_paused: bool,
    /// The controller's version.
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToEsp {
    /// Set a control, as if from Home Assistant. Answered with `Ack`.
    Set { id: u32, key: Control, value: String },
    Status(TabletStatus),
    /// Start setting up Wi-Fi from a phone, or stop. Answered with `Setup`.
    Setup { on: bool },
    Ping,
    #[serde(other)]
    Unknown,
}

// ---------- framing ----------

/// One message as a line, `\n` included.
pub fn encode<T: Serialize>(msg: &T) -> String {
    let mut s = serde_json::to_string(msg).expect("link messages always serialize");
    s.push('\n');
    s
}

/// Parses one line (without its `\n`).
pub fn decode<T: DeserializeOwned>(line: &[u8]) -> Result<T, serde_json::Error> {
    serde_json::from_slice(line)
}

/// Splits a byte stream into lines, dropping any longer than [`MAX_LINE`] (and the bytes
/// up to the next newline after one). Carriage returns are ignored.
#[derive(Default)]
pub struct LineBuffer {
    buf: Vec<u8>,
    /// Skipping the rest of an overlong line.
    discarding: bool,
}

impl LineBuffer {
    pub const fn new() -> Self {
        Self { buf: Vec::new(), discarding: false }
    }

    /// Adds bytes and calls `line` for each complete, non-empty line.
    pub fn push(&mut self, bytes: &[u8], mut line: impl FnMut(&[u8])) {
        for &b in bytes {
            match b {
                b'\n' => {
                    if !self.discarding && !self.buf.is_empty() {
                        line(&self.buf);
                    }
                    self.buf.clear();
                    self.discarding = false;
                }
                b'\r' => {}
                _ if self.discarding => {}
                _ if self.buf.len() >= MAX_LINE => {
                    self.buf.clear();
                    self.discarding = true;
                }
                _ => self.buf.push(b),
            }
        }
    }

    /// Forgets a partial line, e.g. when the link drops.
    pub fn clear(&mut self) {
        self.buf.clear();
        self.discarding = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> AirconState {
        AirconState {
            power: true,
            mode: Mode::Cool,
            fan: Fan::Low,
            thermostat: true,
            setpoint: 22.5,
            hysteresis: 0.5,
            deadband: 1.0,
            min_run: 3,
            thermostat_room: AVERAGE.into(),
            compressor: true,
            no_flow: false,
            operation: Operation::Cooling,
            auto_direction: None,
            thermostat_temperature: Some(23.1),
            thermostat_status: "Running".into(),
            lockout: 0,
            wifi: true,
            mqtt: true,
            time: Some(1_796_000_000),
        }
    }

    #[test]
    fn messages_round_trip() {
        let msgs = vec![
            ToKindle::Hello { proto: PROTOCOL_VERSION, fw: "1.0".into() },
            ToKindle::State(state()),
            ToKindle::Rooms { rooms: vec![Room { name: "Lounge".into(), temperature: Some(19.5), history: vec![(600, 19.0)] }] },
            ToKindle::Tablet(TabletSettings::default()),
            ToKindle::Ack { id: 3, ok: false, err: Some("bad value".into()) },
        ];
        for m in msgs {
            let line = encode(&m);
            assert!(line.ends_with('\n') && !line[..line.len() - 1].contains('\n'));
            assert_eq!(decode::<ToKindle>(line.trim_end().as_bytes()).unwrap(), m);
        }
        let set = ToEsp::Set { id: 7, key: Control::Power, value: "ON".into() };
        assert_eq!(encode(&set), "{\"t\":\"set\",\"id\":7,\"key\":\"power\",\"value\":\"ON\"}\n");
        assert_eq!(decode::<ToEsp>(encode(&set).trim_end().as_bytes()).unwrap(), set);
    }

    #[test]
    fn setup_messages() {
        let s = Setup {
            stage: SetupStage::Join,
            ssid: "Aircon setup".into(),
            password: "p".into(),
            url: "http://192.168.71.1".into(),
            network: String::new(),
            message: None,
        };
        let m = ToKindle::Setup(s);
        assert_eq!(decode::<ToKindle>(encode(&m).trim_end().as_bytes()).unwrap(), m);
        let ToKindle::Setup(s) = decode(br#"{"t":"setup","stage":"some_new_stage"}"#).unwrap() else { panic!() };
        assert_eq!(s.stage, SetupStage::Unknown);
        assert_eq!(encode(&ToEsp::Setup { on: true }), "{\"t\":\"setup\",\"on\":true}\n");
        let w = ToKindle::Wifi(WifiNetwork { ssid: "Home".into(), password: "hunter2hunter2".into() });
        assert_eq!(decode::<ToKindle>(encode(&w).trim_end().as_bytes()).unwrap(), w);
        assert!(!format!("{w:?}").contains("hunter2"));
    }

    #[test]
    fn unknown_types_and_extra_fields_are_tolerated() {
        assert_eq!(decode::<ToKindle>(br#"{"t":"fancy_new_thing","x":1}"#).unwrap(), ToKindle::Unknown);
        assert_eq!(decode::<ToEsp>(br#"{"t":"ping","extra":true}"#).unwrap(), ToEsp::Ping);
        assert!(decode::<ToEsp>(b"not json").is_err());
    }

    #[test]
    fn values_match_mqtt() {
        let s = state();
        assert_eq!(s.value(Control::Power).as_deref(), Some("ON"));
        assert_eq!(s.value(Control::Setpoint).as_deref(), Some("22.5"));
        assert_eq!(s.value(Control::Deadband).as_deref(), Some("1"));
        assert_eq!(Mode::parse("fan ONLY"), Some(Mode::FanOnly));
        assert_eq!(Control::parse("thermostat_room"), Some(Control::ThermostatRoom));
        assert_eq!(serde_json::to_string(&Mode::FanOnly).unwrap(), "\"Fan only\"");
        assert_eq!(parse_on_off(" off "), Some(false));
    }

    #[test]
    fn same_display_ignores_lockout_and_time() {
        let a = state();
        let b = AirconState { lockout: 120, time: Some(5), ..a.clone() };
        assert!(a.same_display(&b));
        assert!(!a.same_display(&AirconState { fan: Fan::High, ..a.clone() }));
    }

    #[test]
    fn line_buffer_splits_and_drops_overlong_lines() {
        let mut lb = LineBuffer::new();
        let mut lines = Vec::new();
        lb.push(b"{\"a\":1}\r\n{\"b\"", |l| lines.push(l.to_vec()));
        lb.push(b":2}\n\n", |l| lines.push(l.to_vec()));
        assert_eq!(lines, vec![b"{\"a\":1}".to_vec(), b"{\"b\":2}".to_vec()]);

        lines.clear();
        let long = vec![b'x'; MAX_LINE + 10];
        lb.push(&long, |l| lines.push(l.to_vec()));
        lb.push(b"tail\nok\n", |l| lines.push(l.to_vec()));
        assert_eq!(lines, vec![b"ok".to_vec()]);
    }
}
