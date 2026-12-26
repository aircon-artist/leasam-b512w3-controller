//! The aircon itself: its settings, the thermostat, the compressor protections, the
//! no-flow interlock, the rooms, and the frame that's sent to the unit.
//!
//! Everything here is driven by the caller: time comes in as `now` (milliseconds since
//! boot), and nothing touches hardware or the network.

use std::collections::VecDeque;

use aircon_link::{
    self as link, AVERAGE, AirconState, Control, DEADBAND_MAX, DEADBAND_MIN, Direction, Fan, HYSTERESIS_MAX,
    HYSTERESIS_MIN, MIN_RUN_MAX, Mode, Operation, Room, SETPOINT_MAX, SETPOINT_MIN, TabletSettings,
};
use serde::{Deserialize, Serialize};

use crate::thermostat::{self, Status};

// ---------- frame bits (gap number 1..8 in transmission order) ----------

const fn bit(gap: u8) -> u8 {
    1 << (gap - 1)
}
pub const BIT_FAN_HIGH: u8 = bit(1);
pub const BIT_FAN_LOW: u8 = bit(6);
pub const BIT_FAN_MED: u8 = bit(8);
pub const COMP_BITS: u8 = bit(4) | bit(5);
pub const HEAT_BIT: u8 = bit(7);

// ---------- protection ----------

pub const COMPRESSOR_MIN_OFF_MS: u64 = 3 * 60 * 1000;
/// Flow interlock thresholds, on the 1 s AUX mean. The gap between them is hysteresis.
pub const NO_FLOW_BELOW_V: f32 = 0.90;
pub const FLOW_OK_ABOVE_V: f32 = 1.00;
/// A new flow state must hold this long.
pub const FLOW_DEBOUNCE_MS: u64 = 5000;

// ---------- rooms ----------

pub const MAX_ROOMS: usize = 4;
/// HA re-sends room temperatures every minute; older than this isn't used.
pub const ROOM_STALE_MS: u64 = 5 * 60 * 1000;
pub const ROOM_NAME_MAX: usize = 32;
pub const ROOM_SENSOR_MAX: usize = 80;
/// Room changes come in bursts.
pub const ROOMS_SETTLE_MS: u64 = 1000;
/// Room history kept for the Kindle's sparklines (a little over the hour they show).
pub const HISTORY_KEEP_MS: u64 = 75 * 60 * 1000;
const HISTORY_MAX_POINTS: usize = 240;

/// A room, as set up by the "Aircon rooms" blueprint.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomConfig {
    pub name: String,
    /// The HA entity id of its temperature sensor.
    pub sensor: String,
}

impl RoomConfig {
    pub fn configured(&self) -> bool {
        !self.name.is_empty()
    }
}

/// What's kept over a reboot. Power isn't: it always starts off.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub fan: Fan,
    pub thermostat: bool,
    #[serde(deserialize_with = "crate::de_f32::f32")]
    pub setpoint: f32,
    #[serde(deserialize_with = "crate::de_f32::f32")]
    pub hysteresis: f32,
    #[serde(deserialize_with = "crate::de_f32::f32")]
    pub deadband: f32,
    /// Minutes.
    pub min_run: u8,
    /// A room's name; empty for the average.
    pub selected_room: String,
    pub rooms: [RoomConfig; MAX_ROOMS],
    pub tablet: TabletSettings,
}

impl Settings {
    /// For flash: `n` counts saves. It's one more field, so firmware from before there were
    /// two copies can read it too.
    pub fn to_saved(&self, n: u32) -> String {
        let json = serde_json::to_string(self).expect("settings serialize");
        format!("{{\"n\":{n},{}", &json[1..])
    }

    /// The settings and their count: 0 if they're from before there were two copies.
    pub fn from_saved(json: &[u8]) -> Result<(u32, Self), serde_json::Error> {
        #[derive(Deserialize)]
        struct Count {
            #[serde(default)]
            n: u32,
        }
        Ok((serde_json::from_slice::<Count>(json)?.n, serde_json::from_slice(json)?))
    }

    /// The current copy, and which one it is.
    pub fn newest(copies: [Option<(u32, Self)>; 2]) -> Option<(usize, u32, Self)> {
        let all = copies.into_iter().enumerate().filter_map(|(i, c)| c.map(|(n, s)| (i, n, s)));
        // Of equal ones, the first: that's where they were kept before.
        all.rev().max_by_key(|c| c.1)
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Cool,
            fan: Fan::Low,
            thermostat: false,
            setpoint: 22.0,
            hysteresis: 0.5,
            deadband: 1.0,
            min_run: 3,
            selected_room: String::new(),
            rooms: Default::default(),
            tablet: TabletSettings::default(),
        }
    }
}

impl Settings {
    /// Puts anything out of range (from a corrupt or older save) back in range.
    pub fn sanitize(mut self) -> Self {
        let num = |v: f32, lo: f32, hi: f32, default: f32| if v.is_finite() { v.clamp(lo, hi) } else { default };
        let d = Settings::default();
        self.setpoint = num(self.setpoint, SETPOINT_MIN, SETPOINT_MAX, d.setpoint);
        self.hysteresis = num(self.hysteresis, HYSTERESIS_MIN, HYSTERESIS_MAX, d.hysteresis);
        self.deadband = num(self.deadband, DEADBAND_MIN, DEADBAND_MAX, d.deadband);
        self.min_run = self.min_run.min(MIN_RUN_MAX);
        let t = &mut self.tablet;
        t.charge_start = t.charge_start.clamp(link::CHARGE_START_MIN, link::CHARGE_START_MAX);
        t.charge_stop = t.charge_stop.clamp(link::CHARGE_STOP_MIN, link::CHARGE_STOP_MAX).max(t.charge_start + 5);
        self
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Reading {
    /// The last reading was a number...
    valid: bool,
    temp: f32,
    /// ...received at this time.
    at: u64,
}

#[derive(Default)]
struct FlowDebounce {
    pending_since: Option<u64>,
    same_since: Option<u64>,
}

/// What a control change touched, so the caller knows what to send and save.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// The aircon's settings changed.
    Unit,
    /// The tablet settings changed (Wi-Fi or charge thresholds).
    Tablet,
    /// It was already like that.
    Unchanged,
}

pub struct Controller {
    pub settings: Settings,
    pub power: bool,
    /// False after HA's "offline" on `homeassistant/status`: room readings aren't trusted.
    pub ha_online: bool,
    readings: [Reading; MAX_ROOMS],
    history: [VecDeque<(u64, f32)>; MAX_ROOMS],
    idle: bool,
    dir: Option<Direction>,
    status: Status,
    actual: Option<f32>,
    comp_running: bool,
    run_heat: bool,
    comp_off_since: u64,
    comp_on_since: u64,
    flow_ok: bool,
    /// AUX has held one state for the debounce time since boot.
    flow_known: bool,
    flow: FlowDebounce,
    /// The unit would run, but no flow holds it idle.
    no_flow_hold: bool,
    frame_bits: u8,
    rooms_changed_at: Option<u64>,
    settings_dirty: bool,
}

impl Controller {
    /// Power starts off, and the compressor is locked out from `now`.
    pub fn new(settings: Settings, now: u64) -> Self {
        let mut c = Self {
            settings: settings.sanitize(),
            power: false,
            ha_online: true,
            readings: Default::default(),
            history: Default::default(),
            idle: false,
            dir: None,
            status: Status::Off,
            actual: None,
            comp_running: false,
            run_heat: false,
            comp_off_since: now,
            comp_on_since: 0,
            flow_ok: false,
            flow_known: false,
            flow: FlowDebounce::default(),
            no_flow_hold: false,
            frame_bits: 0,
            rooms_changed_at: None,
            settings_dirty: false,
        };
        c.update(now);
        c
    }

    // ---------- the frame ----------

    /// The frame to send now.
    pub fn frame_bits(&self) -> u8 {
        self.frame_bits
    }

    pub fn lockout_remaining_ms(&self, now: u64) -> u64 {
        COMPRESSOR_MIN_OFF_MS.saturating_sub(now.saturating_sub(self.comp_off_since))
    }

    /// Runs the thermostat, applies the compressor lockout and flow interlock, and works out
    /// the frame. Call it after any change, and at least once a second (lockouts end).
    pub fn update(&mut self, now: u64) {
        self.update_thermostat(now);
        let mut req = self.requested_bits();
        // No flow idles the whole unit, fan too, and stops the compressor regardless of the
        // minimum run time: running without condenser water risks high head pressure.
        self.no_flow_hold = req != 0 && !self.flow_ok && self.flow_known;
        if !self.flow_ok {
            req = 0;
        }
        let want_comp = req & COMP_BITS != 0;
        let want_heat = req & HEAT_BIT != 0;
        if self.comp_running && (!want_comp || want_heat != self.run_heat) {
            self.comp_running = false;
            self.comp_off_since = now;
        } else if !self.comp_running && want_comp && self.lockout_remaining_ms(now) == 0 {
            self.comp_running = true;
            self.comp_on_since = now;
            self.run_heat = want_heat;
        }
        let mut b = req & !(COMP_BITS | HEAT_BIT);
        if self.comp_running {
            b |= req & (COMP_BITS | HEAT_BIT);
        }
        self.frame_bits = b;
    }

    fn update_thermostat(&mut self, now: u64) {
        self.actual = self.actual_temperature(now);
        let s = &self.settings;
        let inputs = thermostat::Inputs {
            power: self.power,
            thermostat: s.thermostat,
            mode: s.mode,
            any_rooms: s.rooms.iter().any(RoomConfig::configured),
            actual: self.actual,
            setpoint: s.setpoint,
            hysteresis: s.hysteresis,
            deadband: s.deadband,
            min_run_held: self.comp_running && now - self.comp_on_since < u64::from(s.min_run) * 60_000,
        };
        let o = thermostat::step(self.idle, &inputs, self.dir);
        self.idle = o.idle;
        self.status = o.status;
        self.dir = o.dir;
    }

    fn requested_bits(&self) -> u8 {
        if !self.power || self.idle {
            return 0;
        }
        let s = &self.settings;
        let mut b = match s.fan {
            Fan::High => BIT_FAN_HIGH,
            Fan::Medium => BIT_FAN_MED,
            Fan::Low => BIT_FAN_LOW,
        };
        let heat = s.mode == Mode::Heat || (s.mode == Mode::Auto && self.dir == Some(Direction::Heat));
        let cool = s.mode == Mode::Cool || (s.mode == Mode::Auto && self.dir == Some(Direction::Cool));
        if s.mode == Mode::Auto && !heat && !cool {
            return 0; // no direction yet (the thermostat idles it anyway)
        }
        if cool {
            b |= COMP_BITS;
        }
        if heat {
            b |= COMP_BITS | HEAT_BIT;
        }
        b
    }

    // ---------- flow interlock ----------

    /// Takes each new 1 s AUX mean. Returns whether the flow state (or whether it's known)
    /// changed; `update` has then already been run.
    pub fn on_aux_second(&mut self, aux: f32, now: u64) -> bool {
        let ok = if self.flow_ok { aux >= NO_FLOW_BELOW_V } else { aux > FLOW_OK_ABOVE_V };
        if ok == self.flow_ok {
            self.flow.pending_since = None;
            // At boot flow_ok starts false without a reading behind it. Only report No flow
            // once AUX has actually stayed low for the debounce time, so a reboot doesn't
            // flash the error on the wall controller. The unit is held idle either way.
            if !self.flow_known {
                let since = *self.flow.same_since.get_or_insert(now);
                if now - since >= FLOW_DEBOUNCE_MS {
                    self.flow_known = true;
                    self.update(now);
                    return true;
                }
            }
            return false;
        }
        self.flow.same_since = None;
        let since = *self.flow.pending_since.get_or_insert(now);
        if now - since < FLOW_DEBOUNCE_MS {
            return false;
        }
        self.flow.pending_since = None;
        self.flow_ok = ok;
        self.flow_known = true;
        self.update(now);
        true
    }

    /// No flow is known (not during the boot check).
    pub fn no_flow(&self) -> Option<bool> {
        self.flow_known.then_some(!self.flow_ok)
    }

    // ---------- controls ----------

    /// Sets a control from Home Assistant or the Kindle. `value` is as MQTT sends it.
    pub fn apply(&mut self, control: Control, value: &str, now: u64) -> Result<Applied, String> {
        let value = value.trim();
        let bad = || format!("bad value for {control}: {value:?}");
        let number = || value.parse::<f32>().ok().filter(|f| f.is_finite()).ok_or_else(bad);
        let s = &mut self.settings;
        let before = (self.power, s.clone());
        match control {
            Control::Power => self.power = link::parse_on_off(value).ok_or_else(bad)?,
            Control::Thermostat => s.thermostat = link::parse_on_off(value).ok_or_else(bad)?,
            Control::Setpoint => s.setpoint = number()?.clamp(SETPOINT_MIN, SETPOINT_MAX),
            Control::Hysteresis => s.hysteresis = number()?.clamp(HYSTERESIS_MIN, HYSTERESIS_MAX),
            Control::Deadband => s.deadband = number()?.clamp(DEADBAND_MIN, DEADBAND_MAX),
            Control::MinRun => s.min_run = number()?.round().clamp(0.0, f32::from(MIN_RUN_MAX)) as u8,
            Control::ThermostatRoom => {
                if value.eq_ignore_ascii_case(AVERAGE) {
                    s.selected_room.clear();
                } else if s.rooms.iter().any(|r| r.configured() && r.name == value) {
                    s.selected_room = value.to_string();
                } else {
                    return Err(format!("no room called {value:?}"));
                }
            }
            Control::Mode => {
                let m = Mode::parse(value).ok_or_else(bad)?;
                if m != s.mode {
                    // Decide afresh.
                    self.idle = false;
                    self.dir = None;
                }
                s.mode = m;
            }
            Control::Fan => s.fan = Fan::parse(value).ok_or_else(bad)?,
            Control::TabletWifi | Control::ChargeStart | Control::ChargeStop => {
                let t = &mut s.tablet;
                let old = *t;
                match control {
                    Control::TabletWifi => t.wifi = link::parse_on_off(value).ok_or_else(bad)?,
                    Control::ChargeStart => {
                        t.charge_start = number()?.round().clamp(link::CHARGE_START_MIN.into(), link::CHARGE_START_MAX.into()) as u8;
                        t.charge_stop = t.charge_stop.max(t.charge_start + 5);
                    }
                    _ => {
                        t.charge_stop = number()?.round().clamp(link::CHARGE_STOP_MIN.into(), link::CHARGE_STOP_MAX.into()) as u8;
                        t.charge_start = t.charge_start.min(t.charge_stop - 5);
                    }
                }
                if *t == old {
                    return Ok(Applied::Unchanged);
                }
                self.settings_dirty = true;
                return Ok(Applied::Tablet);
            }
        }
        if (self.power, &self.settings) == (before.0, &before.1) {
            return Ok(Applied::Unchanged);
        }
        if self.settings != before.1 {
            self.settings_dirty = true;
        }
        self.update(now);
        Ok(Applied::Unit)
    }

    /// Whether the settings changed since this was last called (so they need saving).
    pub fn take_settings_dirty(&mut self) -> bool {
        std::mem::take(&mut self.settings_dirty)
    }

    /// Home Assistant went offline or came back: room readings aren't trusted while it's away.
    pub fn set_ha_online(&mut self, online: bool, now: u64) {
        self.ha_online = online;
        self.update(now);
    }

    // ---------- rooms ----------

    /// The selected room's index, or None for the average (also when its name isn't a room).
    pub fn selected_room_index(&self) -> Option<usize> {
        let sel = &self.settings.selected_room;
        if sel.is_empty() {
            return None;
        }
        self.settings.rooms.iter().position(|r| r.configured() && &r.name == sel)
    }

    /// The thermostat room select's value.
    pub fn selected_room_name(&self) -> String {
        match self.selected_room_index() {
            Some(i) => self.settings.rooms[i].name.clone(),
            None => AVERAGE.into(),
        }
    }

    /// "Average" plus each configured room's name (duplicates left out).
    pub fn room_options(&self) -> Vec<String> {
        let mut out = vec![AVERAGE.to_string()];
        for r in self.settings.rooms.iter().filter(|r| r.configured()) {
            if !out.contains(&r.name) {
                out.push(r.name.clone());
            }
        }
        out
    }

    fn fresh(&self, i: usize, now: u64) -> Option<f32> {
        let r = &self.readings[i];
        (self.ha_online && self.settings.rooms[i].configured() && r.valid && now - r.at < ROOM_STALE_MS).then_some(r.temp)
    }

    /// The temperature the thermostat works from: the selected room's, or the average of every
    /// configured room with a fresh reading.
    pub fn actual_temperature(&self, now: u64) -> Option<f32> {
        if let Some(i) = self.selected_room_index() {
            return self.fresh(i, now);
        }
        let temps: Vec<f32> = (0..MAX_ROOMS).filter_map(|i| self.fresh(i, now)).collect();
        (!temps.is_empty()).then(|| temps.iter().sum::<f32>() / temps.len() as f32)
    }

    /// `<base>/room/<1-4>/name`, `/sensor` (retained, from the blueprint) and `/temperature`.
    /// `rest` is the part after `room/`.
    pub fn on_room_message(&mut self, rest: &str, value: &str, now: u64) {
        let Some((n, field)) = rest.split_once('/') else { return };
        let Some(i) = n.parse::<usize>().ok().filter(|n| (1..=MAX_ROOMS).contains(n)).map(|n| n - 1) else { return };
        let value = value.trim();
        match field {
            "temperature" => {
                let t = value.parse::<f32>().ok().filter(|t| t.is_finite());
                self.readings[i] = Reading { valid: t.is_some(), temp: t.unwrap_or(0.0), at: now };
                if let Some(t) = t {
                    self.push_history(i, now, t);
                }
                self.update(now);
            }
            "name" | "sensor" => {
                let max = if field == "name" { ROOM_NAME_MAX } else { ROOM_SENSOR_MAX };
                let value: String = value.chars().take(max).collect();
                let room = &mut self.settings.rooms[i];
                let was_configured = room.configured();
                let target = if field == "name" { &mut room.name } else { &mut room.sensor };
                if *target == value {
                    return; // HA re-sends these every minute
                }
                *target = value;
                if room.configured() != was_configured || field == "sensor" {
                    self.readings[i] = Reading::default();
                    self.history[i].clear();
                }
                self.settings_dirty = true;
                self.rooms_changed_at = Some(now);
                self.update(now);
            }
            _ => {}
        }
    }

    /// Once room changes have settled: true once per burst. A selected room that's gone
    /// then falls back to the average.
    pub fn take_rooms_settled(&mut self, now: u64) -> bool {
        match self.rooms_changed_at {
            Some(t) if now - t >= ROOMS_SETTLE_MS => {
                self.rooms_changed_at = None;
                if !self.settings.selected_room.is_empty() && self.selected_room_index().is_none() {
                    self.settings.selected_room.clear();
                    self.settings_dirty = true;
                    self.update(now);
                }
                true
            }
            _ => false,
        }
    }

    fn push_history(&mut self, i: usize, at: u64, t: f32) {
        let h = &mut self.history[i];
        h.push_back((at, t));
        while h.len() > HISTORY_MAX_POINTS || h.front().is_some_and(|p| at.saturating_sub(p.0) > HISTORY_KEEP_MS) {
            h.pop_front();
        }
    }

    /// Adds readings from HA's history (`(ms since boot, °C)`, oldest first) before any
    /// received live, e.g. after a reboot.
    pub fn backfill_history(&mut self, sensor: &str, points: &[(u64, f32)], now: u64) {
        for i in 0..MAX_ROOMS {
            if self.settings.rooms[i].sensor != sensor || !self.settings.rooms[i].configured() {
                continue;
            }
            let first_live = self.history[i].front().map_or(u64::MAX, |p| p.0);
            let old: Vec<(u64, f32)> = points
                .iter()
                .copied()
                .filter(|&(at, t)| at < first_live && now.saturating_sub(at) <= HISTORY_KEEP_MS && t.is_finite())
                .collect();
            for p in old.into_iter().rev() {
                self.history[i].push_front(p);
            }
        }
    }

    /// The configured rooms' temperature sensors.
    pub fn room_sensors(&self) -> Vec<String> {
        let mut s: Vec<String> =
            self.settings.rooms.iter().filter(|r| r.configured() && !r.sensor.is_empty()).map(|r| r.sensor.clone()).collect();
        s.dedup();
        s
    }

    /// The rooms, for the Kindle.
    pub fn rooms(&self, now: u64) -> Vec<Room> {
        (0..MAX_ROOMS)
            .filter(|&i| self.settings.rooms[i].configured())
            .map(|i| Room {
                name: self.settings.rooms[i].name.clone(),
                temperature: self.fresh(i, now).map(round1),
                history: self.history[i].iter().map(|&(at, t)| (((now.saturating_sub(at)) / 1000) as u32, round1(t))).collect(),
            })
            .collect()
    }

    // ---------- reporting ----------

    pub fn compressor_running(&self) -> bool {
        self.comp_running
    }

    pub fn thermostat_status(&self) -> Status {
        self.status
    }

    pub fn auto_direction(&self) -> Option<Direction> {
        self.dir
    }

    /// What the thermostat goes by, as last worked out.
    pub fn thermostat_temperature(&self) -> Option<f32> {
        self.actual
    }

    /// What the unit is really doing.
    pub fn operation(&self) -> Operation {
        let b = self.frame_bits;
        if self.no_flow_hold {
            Operation::NoFlow
        } else if b == 0 {
            Operation::Off
        } else if b & COMP_BITS == 0 {
            Operation::Fan // fan only, or the compressor locked out
        } else if b & HEAT_BIT != 0 {
            Operation::Heating
        } else {
            Operation::Cooling
        }
    }

    /// The state for the Kindle.
    pub fn aircon_state(&self, now: u64, wifi: bool, mqtt: bool, time: Option<i64>) -> AirconState {
        let s = &self.settings;
        AirconState {
            power: self.power,
            mode: s.mode,
            fan: s.fan,
            thermostat: s.thermostat,
            setpoint: s.setpoint,
            hysteresis: s.hysteresis,
            deadband: s.deadband,
            min_run: s.min_run,
            thermostat_room: self.selected_room_name(),
            compressor: self.comp_running,
            no_flow: self.no_flow() == Some(true),
            operation: self.operation(),
            auto_direction: self.dir,
            thermostat_temperature: self.actual.map(round1),
            thermostat_status: self.status.name().into(),
            lockout: self.lockout_remaining_ms(now).div_ceil(1000) as u32,
            wifi,
            mqtt,
            time,
        }
    }
}

fn round1(v: f32) -> f32 {
    (v * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_settings_have_a_count_that_old_firmware_ignores() {
        let s = Settings { setpoint: 23.5, selected_room: "Study".into(), ..Default::default() };
        let json = s.to_saved(7);
        assert_eq!(Settings::from_saved(json.as_bytes()).unwrap(), (7, s.clone()));
        assert_eq!(serde_json::from_str::<Settings>(&json).unwrap(), s, "old firmware");
        let old = serde_json::to_vec(&s).unwrap();
        assert_eq!(Settings::from_saved(&old).unwrap(), (0, s.clone()), "written by old firmware");
        assert!(Settings::from_saved(&json.as_bytes()[..40]).is_err());

        let d = Settings::default();
        assert_eq!(Settings::newest([None, None]), None);
        assert_eq!(Settings::newest([Some((0, s.clone())), None]), Some((0, 0, s.clone())));
        assert_eq!(Settings::newest([Some((3, d.clone())), Some((4, s.clone()))]), Some((1, 4, s.clone())));
        assert_eq!(Settings::newest([Some((5, s.clone())), Some((4, d.clone()))]), Some((0, 5, s.clone())));
        assert_eq!(Settings::newest([Some((0, s.clone())), Some((0, d))]), Some((0, 0, s)));
    }

    const MIN: u64 = 60_000;

    fn rooms() -> Settings {
        let mut s = Settings::default();
        s.rooms[0] = RoomConfig { name: "Lounge".into(), sensor: "sensor.lounge".into() };
        s.rooms[1] = RoomConfig { name: "Study".into(), sensor: "sensor.study".into() };
        s
    }

    /// Boots with flow proven (AUX high for the debounce time).
    fn booted(settings: Settings) -> (Controller, u64) {
        let mut c = Controller::new(settings, 0);
        let mut now = 0;
        while c.no_flow().is_none() {
            now += 1000;
            c.on_aux_second(1.3, now);
        }
        (c, now)
    }

    #[test]
    fn power_starts_off_and_the_compressor_waits_out_the_boot_lockout() {
        let (mut c, now) = booted(Settings::default());
        assert_eq!(c.frame_bits(), 0);
        assert_eq!(c.apply(Control::Power, "ON", now), Ok(Applied::Unit));
        // Fan runs; the compressor waits for the lockout from boot.
        assert_eq!(c.frame_bits(), BIT_FAN_LOW);
        assert_eq!(c.operation(), Operation::Fan);
        c.update(COMPRESSOR_MIN_OFF_MS);
        assert_eq!(c.frame_bits(), BIT_FAN_LOW | COMP_BITS);
        assert_eq!(c.operation(), Operation::Cooling);
        // Switching to heat stops the compressor and starts a new lockout.
        c.apply(Control::Mode, "Heat", COMPRESSOR_MIN_OFF_MS + 1).unwrap();
        assert_eq!(c.frame_bits() & COMP_BITS, 0);
        assert_eq!(c.lockout_remaining_ms(COMPRESSOR_MIN_OFF_MS + 1), COMPRESSOR_MIN_OFF_MS);
    }

    #[test]
    fn no_flow_holds_everything_off_after_the_debounce() {
        let (mut c, mut now) = booted(Settings::default());
        c.apply(Control::Power, "ON", now).unwrap();
        now += COMPRESSOR_MIN_OFF_MS;
        c.update(now);
        assert!(c.compressor_running());
        // A short dip is ignored.
        assert!(!c.on_aux_second(0.5, now + 1000));
        assert!(!c.on_aux_second(1.3, now + 2000));
        for k in 1..=6 {
            c.on_aux_second(0.5, now + 2000 + k * 1000);
        }
        assert_eq!(c.no_flow(), Some(true));
        assert_eq!(c.frame_bits(), 0);
        assert!(!c.compressor_running());
        assert_eq!(c.operation(), Operation::NoFlow);
    }

    #[test]
    fn boot_without_flow_is_reported_only_after_the_debounce() {
        let mut c = Controller::new(Settings::default(), 0);
        c.apply(Control::Power, "ON", 0).unwrap();
        assert_eq!(c.no_flow(), None);
        assert_eq!(c.frame_bits(), 0, "held idle while unknown");
        for k in 1..=6 {
            c.on_aux_second(0.4, k * 1000);
        }
        assert_eq!(c.no_flow(), Some(true));
    }

    #[test]
    fn thermostat_follows_rooms_and_stale_readings_idle_it() {
        let mut s = rooms();
        s.thermostat = true;
        let (mut c, now) = booted(s);
        c.apply(Control::Power, "ON", now).unwrap();
        c.on_room_message("1/temperature", "25.0", now);
        c.on_room_message("2/temperature", "23.0", now);
        assert_eq!(c.actual_temperature(now), Some(24.0));
        assert_eq!(c.thermostat_status(), Status::Running);
        // Pick a room.
        assert_eq!(c.apply(Control::ThermostatRoom, "Study", now), Ok(Applied::Unit));
        assert_eq!(c.actual_temperature(now), Some(23.0));
        assert!(c.apply(Control::ThermostatRoom, "Attic", now).is_err());
        // Stale.
        let later = now + ROOM_STALE_MS;
        c.update(later);
        assert_eq!(c.thermostat_status(), Status::NoTemperature);
        assert_eq!(c.frame_bits(), 0);
        let st = c.aircon_state(later, false, false, None);
        assert_eq!(st.thermostat_temperature, None);
        assert_eq!(st.thermostat_status, "Idle: no temperature");
        assert!(c.rooms(later).iter().all(|r| r.temperature.is_none()));
    }

    #[test]
    fn ha_going_offline_makes_readings_unusable() {
        let (mut c, now) = booted(rooms());
        c.on_room_message("1/temperature", "21.5", now);
        assert_eq!(c.actual_temperature(now), Some(21.5));
        c.set_ha_online(false, now);
        assert_eq!(c.actual_temperature(now), None);
    }

    #[test]
    fn room_changes_settle_and_a_removed_selected_room_falls_back_to_average() {
        let (mut c, now) = booted(rooms());
        c.apply(Control::ThermostatRoom, "Study", now).unwrap();
        c.take_settings_dirty();
        c.on_room_message("2/name", "", now);
        assert!(!c.take_rooms_settled(now + 10));
        assert!(c.take_rooms_settled(now + ROOMS_SETTLE_MS));
        assert_eq!(c.selected_room_name(), AVERAGE);
        assert!(c.take_settings_dirty());
        assert_eq!(c.room_options(), vec!["Average", "Lounge"]);
        // Re-sent unchanged: nothing to do.
        c.on_room_message("1/name", "Lounge", now);
        assert!(!c.take_rooms_settled(now + 10 * ROOMS_SETTLE_MS));
    }

    #[test]
    fn history_is_kept_for_the_sparklines_and_backfilled_before_live_points() {
        let (mut c, now) = booted(rooms());
        let now = now + 2 * HISTORY_KEEP_MS;
        c.on_room_message("1/temperature", "20.0", now);
        c.on_room_message("1/temperature", "20.4", now + MIN);
        c.backfill_history("sensor.lounge", &[(now - 100 * MIN, 1.0), (now - 30 * MIN, 19.0), (now + MIN, 99.0)], now + MIN);
        let rooms = c.rooms(now + MIN);
        assert_eq!(rooms[0].history, vec![(1860, 19.0), (60, 20.0), (0, 20.4)]);
        assert_eq!(rooms[0].temperature, Some(20.4));
        // A new sensor starts afresh.
        c.on_room_message("1/sensor", "sensor.other", now + MIN);
        assert!(c.rooms(now + MIN)[0].history.is_empty());
    }

    #[test]
    fn values_are_checked_and_clamped() {
        let (mut c, now) = booted(Settings::default());
        assert!(c.apply(Control::Power, "maybe", now).is_err());
        assert!(c.apply(Control::Setpoint, "nan", now).is_err());
        c.apply(Control::Setpoint, "40", now).unwrap();
        assert_eq!(c.settings.setpoint, SETPOINT_MAX);
        assert_eq!(c.apply(Control::Setpoint, "30.0", now), Ok(Applied::Unchanged));
        assert_eq!(c.apply(Control::Mode, "fan only", now), Ok(Applied::Unit));
        assert_eq!(c.settings.mode, Mode::FanOnly);
        assert!(c.take_settings_dirty());
        // Power isn't saved.
        c.apply(Control::Power, "ON", now).unwrap();
        assert!(!c.take_settings_dirty());
    }

    #[test]
    fn tablet_settings_keep_the_thresholds_apart() {
        let (mut c, now) = booted(Settings::default());
        assert_eq!(c.apply(Control::TabletWifi, "ON", now), Ok(Applied::Tablet));
        assert_eq!(c.apply(Control::TabletWifi, "on", now), Ok(Applied::Unchanged));
        c.apply(Control::ChargeStop, "50", now).unwrap();
        assert_eq!((c.settings.tablet.charge_start, c.settings.tablet.charge_stop), (40, 50));
        c.apply(Control::ChargeStart, "60", now).unwrap();
        assert_eq!((c.settings.tablet.charge_start, c.settings.tablet.charge_stop), (60, 65));
    }

    #[test]
    fn settings_survive_a_json_round_trip_and_bad_values_are_fixed() {
        let mut s = rooms();
        s.setpoint = 99.0;
        s.tablet.charge_start = 0;
        let s = s.sanitize();
        let back: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.setpoint, SETPOINT_MAX);
        assert_eq!(back.tablet.charge_start, link::CHARGE_START_MIN);
        // Older saves without some fields still load.
        let partial: Settings = serde_json::from_str(r#"{"mode":"Heat"}"#).unwrap();
        assert_eq!(partial.mode, Mode::Heat);
        assert_eq!(partial.setpoint, 22.0);
    }
}
