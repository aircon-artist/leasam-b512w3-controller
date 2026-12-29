//! Home Assistant MQTT discovery, and the values published on each state topic.
//!
//! The device "Aircon" appears under Settings > Devices once the MQTT integration is set
//! up. Object ids and unique ids are the same as the old Arduino firmware's, so Home
//! Assistant keeps the entity ids and their history.

use aircon_link::{self as link, Control, Mode, on_off};
use serde_json::{Map, Value, json};

use crate::unit::Controller;

pub struct Device<'a> {
    /// e.g. `aircon_3c6105145424`: the MQTT client id and unique id prefix.
    pub node_id: &'a str,
    /// Topic prefix for the device's own topics (the same as `node_id`).
    pub base: &'a str,
    pub model: &'a str,
    pub sw_version: &'a str,
}

/// The topic for one of the device's own values, e.g. `aircon_x/power`.
pub fn topic(base: &str, t: &str) -> String {
    format!("{base}/{t}")
}

impl Device<'_> {
    fn t(&self, t: &str) -> String {
        topic(self.base, t)
    }

    /// One discovery message: (config topic, payload).
    fn entity(&self, component: &str, object_id: &str, name: &str, fields: Value, tablet: bool) -> (String, String) {
        let mut p = Map::new();
        p.insert("name".into(), name.into());
        p.insert("uniq_id".into(), format!("{}_{object_id}", self.node_id).into());
        if tablet {
            // The tablet's values are only there while its USB link is up.
            p.insert(
                "avty".into(),
                json!([{"t": self.t("status")}, {"t": self.t("tablet_link"), "pl_avail": "ON", "pl_not_avail": "OFF"}]),
            );
            p.insert("avty_mode".into(), "all".into());
        } else {
            p.insert("avty_t".into(), self.t("status").into());
        }
        p.insert(
            "dev".into(),
            json!({"ids": [self.node_id], "name": "Aircon", "mf": "DIY", "mdl": self.model, "sw": self.sw_version}),
        );
        if let Value::Object(f) = fields {
            p.extend(f);
        }
        (format!("homeassistant/{component}/{}/{object_id}/config", self.node_id), Value::Object(p).to_string())
    }

    fn switch(&self, id: &str, name: &str, extra: Value, tablet: bool) -> (String, String) {
        let mut f = json!({"cmd_t": self.t(&format!("{id}/set")), "stat_t": self.t(id)});
        merge(&mut f, extra);
        self.entity("switch", id, name, f, tablet)
    }

    fn number(&self, id: &str, name: &str, min: f32, max: f32, step: f32, extra: Value) -> (String, String) {
        let mut f = json!({"cmd_t": self.t(&format!("{id}/set")), "stat_t": self.t(id), "min": min, "max": max, "step": step, "mode": "box"});
        merge(&mut f, extra);
        self.entity("number", id, name, f, false)
    }

    fn sensor(&self, id: &str, name: &str, extra: Value, tablet: bool) -> (String, String) {
        let mut f = json!({"stat_t": self.t(id)});
        merge(&mut f, extra);
        self.entity("sensor", id, name, f, tablet)
    }

    fn voltage(&self, id: &str, name: &str) -> (String, String) {
        self.sensor(
            id,
            name,
            json!({"unit_of_meas": "V", "dev_cla": "voltage", "stat_cla": "measurement", "sug_dsp_prc": 2, "ent_cat": "diagnostic"}),
            false,
        )
    }

    /// The thermostat room select, sent again whenever the room list changes.
    pub fn thermostat_room(&self, options: &[String]) -> (String, String) {
        let f = json!({
            "cmd_t": self.t("thermostat_room/set"), "stat_t": self.t("thermostat_room"),
            "options": options, "icon": "mdi:home-thermometer",
        });
        self.entity("select", "thermostat_room", "Thermostat room", f, false)
    }

    /// Every discovery message.
    pub fn all(&self, room_options: &[String]) -> Vec<(String, String)> {
        let deg = "\u{00b0}C";
        let modes: Vec<&str> = Mode::ALL.iter().map(|m| m.name()).collect();
        let fans: Vec<&str> = link::Fan::ALL.iter().map(|f| f.name()).collect();
        let ops: Vec<&str> = link::Operation::ALL.iter().map(|o| o.name()).collect();
        let diag = |extra: Value| {
            let mut v = json!({"ent_cat": "diagnostic"});
            merge(&mut v, extra);
            v
        };
        vec![
            self.switch("power", "Power", json!({"icon": "mdi:power"}), false),
            self.switch("thermostat", "Thermostat", json!({"icon": "mdi:thermostat-auto"}), false),
            self.number("setpoint", "Set point", link::SETPOINT_MIN, link::SETPOINT_MAX, link::SETPOINT_STEP,
                json!({"unit_of_meas": deg, "dev_cla": "temperature"})),
            self.thermostat_room(room_options),
            self.number("hysteresis", "Thermostat hysteresis", link::HYSTERESIS_MIN, link::HYSTERESIS_MAX, 0.1,
                json!({"unit_of_meas": deg, "ent_cat": "config", "icon": "mdi:arrow-expand-vertical"})),
            self.number("deadband", "Auto deadband", link::DEADBAND_MIN, link::DEADBAND_MAX, 0.1,
                json!({"unit_of_meas": deg, "ent_cat": "config", "icon": "mdi:arrow-left-right"})),
            self.number("min_run", "Minimum run time", 0.0, f32::from(link::MIN_RUN_MAX), 1.0,
                json!({"unit_of_meas": "min", "dev_cla": "duration", "ent_cat": "config"})),
            self.sensor("operation", "Operation", json!({"dev_cla": "enum", "options": ops, "icon": "mdi:hvac"}), false),
            self.sensor("auto_direction", "Auto direction", json!({"icon": "mdi:swap-vertical"}), false),
            self.sensor("thermostat_temperature", "Thermostat temperature",
                json!({"unit_of_meas": deg, "dev_cla": "temperature", "stat_cla": "measurement", "sug_dsp_prc": 1}), false),
            self.sensor("thermostat_status", "Thermostat status", json!({"icon": "mdi:thermostat"}), false),
            self.sensor("rooms", "Rooms", json!({"json_attr_t": self.t("rooms_attr"), "ent_cat": "diagnostic", "icon": "mdi:home-group"}), false),
            self.entity("select", "mode", "Mode",
                json!({"cmd_t": self.t("mode/set"), "stat_t": self.t("mode"), "options": modes, "icon": "mdi:thermostat"}), false),
            self.entity("select", "fan", "Fan speed",
                json!({"cmd_t": self.t("fan/set"), "stat_t": self.t("fan"), "options": fans, "icon": "mdi:fan"}), false),
            self.entity("binary_sensor", "compressor", "Compressor", json!({"stat_t": self.t("compressor"), "dev_cla": "running"}), false),
            self.entity("binary_sensor", "no_flow", "No flow", json!({"stat_t": self.t("no_flow"), "dev_cla": "problem"}), false),
            self.voltage("aux", "AUX voltage"),
            self.voltage("aux_min", "AUX minimum"),
            self.voltage("aux_max", "AUX maximum"),
            self.voltage("vres", "VRES"),
            self.voltage("vres_min", "VRES minimum"),
            self.sensor("rssi", "Wi-Fi signal",
                diag(json!({"unit_of_meas": "dBm", "dev_cla": "signal_strength", "stat_cla": "measurement"})), false),
            self.sensor("lockout", "Compressor lockout", diag(json!({"unit_of_meas": "s", "dev_cla": "duration", "icon": "mdi:timer-sand"})), false),
            self.sensor("uptime", "Uptime",
                diag(json!({"unit_of_meas": "s", "dev_cla": "duration", "stat_cla": "total_increasing", "icon": "mdi:timer-outline"})), false),
            self.sensor("restart_reason", "Last restart reason", diag(json!({"icon": "mdi:restart"})), false),
            self.sensor("wifi_reconnects", "Wi-Fi reconnects", diag(json!({"stat_cla": "total_increasing", "icon": "mdi:wifi-refresh"})), false),
            self.sensor("wifi_disconnect", "Last Wi-Fi disconnect", diag(json!({"icon": "mdi:wifi-alert"})), false),
            self.sensor("version", "Firmware version", diag(json!({"icon": "mdi:chip"})), false),
            // Tablet output (the Kindle's USB power).
            self.switch("tablet", "Tablet output", json!({"ent_cat": "config", "icon": "mdi:tablet"}), false),
            self.sensor("tablet_status", "Tablet output status", diag(json!({"icon": "mdi:tablet"})), false),
            self.voltage("tablet_v", "Tablet output voltage"),
            self.sensor("tablet_sheds", "Tablet output sheds", diag(json!({"stat_cla": "total_increasing", "icon": "mdi:flash-off"})), false),
            self.sensor("tablet_faults", "Tablet output faults", diag(json!({"stat_cla": "total_increasing", "icon": "mdi:alert"})), false),
            self.sensor("tablet_cycles", "Tablet power cycles", diag(json!({"stat_cla": "total_increasing", "icon": "mdi:restart"})), false),
            self.voltage("vres_at_boot", "VRES at boot"),
            self.sensor("boot_wifi_wait", "Boot Wi-Fi wait", diag(json!({"unit_of_meas": "ms", "dev_cla": "duration", "icon": "mdi:timer-sand"})), false),
            // The tablet itself, over the USB link.
            self.entity("binary_sensor", "tablet_link", "Tablet link",
                json!({"stat_t": self.t("tablet_link"), "dev_cla": "connectivity", "ent_cat": "diagnostic"}), false),
            self.sensor("tablet_link_reconnects", "Tablet link reconnects",
                diag(json!({"stat_cla": "total_increasing", "icon": "mdi:usb"})), false),
            self.switch("tablet_wifi", "Tablet Wi-Fi", json!({"icon": "mdi:wifi"}), true),
            self.number("charge_start", "Tablet charge start", f32::from(link::CHARGE_START_MIN), f32::from(link::CHARGE_START_MAX), 1.0,
                json!({"unit_of_meas": "%", "ent_cat": "config", "icon": "mdi:battery-charging-40"})),
            self.number("charge_stop", "Tablet charge stop", f32::from(link::CHARGE_STOP_MIN), f32::from(link::CHARGE_STOP_MAX), 1.0,
                json!({"unit_of_meas": "%", "ent_cat": "config", "icon": "mdi:battery-charging-80"})),
            self.sensor("tablet_battery", "Tablet battery",
                json!({"unit_of_meas": "%", "dev_cla": "battery", "stat_cla": "measurement"}), true),
            self.sensor("tablet_charging", "Tablet charging", json!({"icon": "mdi:battery-charging"}), true),
            self.sensor("tablet_current", "Tablet battery current",
                diag(json!({"unit_of_meas": "mA", "dev_cla": "current", "stat_cla": "measurement"})), true),
            self.sensor("tablet_battery_temp", "Tablet battery temperature",
                diag(json!({"unit_of_meas": deg, "dev_cla": "temperature", "stat_cla": "measurement"})), true),
            self.sensor("tablet_uptime", "Tablet uptime",
                diag(json!({"unit_of_meas": "s", "dev_cla": "duration", "stat_cla": "total_increasing"})), true),
            self.sensor("tablet_rssi", "Tablet Wi-Fi signal",
                diag(json!({"unit_of_meas": "dBm", "dev_cla": "signal_strength", "stat_cla": "measurement"})), true),
            self.sensor("tablet_ip", "Tablet IP address", diag(json!({"icon": "mdi:ip-network"})), true),
            self.sensor("tablet_version", "Tablet software version", diag(json!({"icon": "mdi:tablet"})), true),
        ]
    }

    /// Discovery topics of entities that older firmware announced, to clear.
    pub fn removed(&self) -> Vec<String> {
        vec![format!("homeassistant/binary_sensor/{}/actual_power/config", self.node_id)]
    }
}

fn merge(into: &mut Value, extra: Value) {
    if let (Value::Object(a), Value::Object(b)) = (into, extra) {
        a.extend(b);
    }
}

/// Every command topic (relative to the base) to subscribe to.
pub fn command_topics() -> Vec<String> {
    let mut t: Vec<String> = Control::ALL.iter().map(|c| format!("{}/set", c.name())).collect();
    t.extend(["tablet/set", "ota/set", "room/+/name", "room/+/sensor", "room/+/temperature", "room/+/history", "weather"].map(String::from));
    t
}

/// The aircon's values: (topic relative to the base, value). Published when they change.
pub fn unit_states(c: &Controller, now: u64) -> Vec<(&'static str, String)> {
    let s = &c.settings;
    let num1 = |v: f32| format!("{v:.1}");
    let mut out = vec![
        ("power", on_off(c.power).to_string()),
        ("mode", s.mode.name().to_string()),
        ("fan", s.fan.name().to_string()),
        ("thermostat", on_off(s.thermostat).to_string()),
        ("setpoint", num1(s.setpoint)),
        ("hysteresis", num1(s.hysteresis)),
        ("deadband", num1(s.deadband)),
        ("min_run", s.min_run.to_string()),
        ("thermostat_room", c.selected_room_name()),
        ("compressor", on_off(c.compressor_running()).to_string()),
        ("operation", c.operation().name().to_string()),
        // "None" is unknown in HA.
        ("auto_direction", c.auto_direction().map_or("None", |d| d.name()).to_string()),
        ("thermostat_temperature", c.thermostat_temperature().map_or("None".into(), num1)),
        ("thermostat_status", c.thermostat_status().name().to_string()),
        ("lockout", c.lockout_remaining_ms(now).div_ceil(1000).to_string()),
        ("charge_start", s.tablet.charge_start.to_string()),
        ("charge_stop", s.tablet.charge_stop.to_string()),
    ];
    // Nothing until the boot check ends.
    if let Some(no_flow) = c.no_flow() {
        out.push(("no_flow", on_off(no_flow).to_string()));
    }
    out
}

/// The Rooms sensor's state (how many) and attributes (each room's name and sensor).
pub fn rooms_states(c: &Controller) -> Vec<(&'static str, String)> {
    let rooms: Vec<Value> =
        c.settings.rooms.iter().filter(|r| r.configured()).map(|r| json!({"name": r.name, "sensor": r.sensor})).collect();
    vec![("rooms_attr", json!({"rooms": rooms}).to_string()), ("rooms", rooms.len().to_string())]
}

/// The tablet's values from its last status.
pub fn tablet_states(s: &link::TabletStatus) -> Vec<(&'static str, String)> {
    let opt = |v: Option<String>| v.unwrap_or_else(|| "None".into());
    vec![
        ("tablet_wifi", on_off(s.wifi).to_string()),
        ("tablet_battery", opt(s.battery.map(|v| v.to_string()))),
        ("tablet_charging", match (&s.charging, s.charge_paused) {
            (_, true) => "Paused".to_string(),
            (Some(c), _) => c.clone(),
            (None, _) => "None".into(),
        }),
        ("tablet_current", opt(s.current.map(|v| v.to_string()))),
        ("tablet_battery_temp", opt(s.battery_temp.map(|v| v.to_string()))),
        ("tablet_uptime", opt(s.uptime.map(|v| v.to_string()))),
        ("tablet_rssi", opt(s.rssi.map(|v| v.to_string()))),
        ("tablet_ip", opt(s.ip.clone())),
        ("tablet_version", s.version.clone()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::unit::Settings;

    fn dev() -> Device<'static> {
        Device { node_id: "aircon_x", base: "aircon_x", model: "M", sw_version: "1" }
    }

    #[test]
    fn discovery_messages_are_valid_json_with_the_old_unique_ids() {
        let all = dev().all(&["Average".into(), "Lounge".into()]);
        let mut ids = Vec::new();
        for (topic, payload) in &all {
            let v: Value = serde_json::from_str(payload).unwrap();
            let uid = v["uniq_id"].as_str().unwrap().to_string();
            assert!(topic.ends_with(&format!("/{}/config", uid.trim_start_matches("aircon_x_"))));
            assert!(!ids.contains(&uid), "duplicate {uid}");
            ids.push(uid);
        }
        assert!(ids.contains(&"aircon_x_no_flow".to_string()));
        let power: Value = serde_json::from_str(&all[0].1).unwrap();
        assert_eq!(power["cmd_t"], "aircon_x/power/set");
        assert_eq!(power["avty_t"], "aircon_x/status");
        let wifi = all.iter().find(|(t, _)| t.contains("/tablet_wifi/")).unwrap();
        let wifi: Value = serde_json::from_str(&wifi.1).unwrap();
        assert_eq!(wifi["avty_mode"], "all");
        assert_eq!(wifi["avty"][1]["t"], "aircon_x/tablet_link");
    }

    #[test]
    fn every_control_has_a_command_topic_and_a_state() {
        let c = Controller::new(Settings::default(), 0);
        let states = unit_states(&c, 0);
        assert!(states.iter().any(|(t, v)| *t == "lockout" && v == "180"));
        assert!(!states.iter().any(|(t, _)| *t == "no_flow"), "nothing during the boot check");
        let cmds = command_topics();
        for ctl in Control::ALL {
            assert!(cmds.contains(&format!("{}/set", ctl.name())));
        }
    }

    #[test]
    fn tablet_states_show_a_paused_charge() {
        let s = link::TabletStatus { battery: Some(76), charging: Some("Not charging".into()), charge_paused: true, ..Default::default() };
        let st = tablet_states(&s);
        assert!(st.contains(&("tablet_charging", "Paused".into())));
        assert!(st.contains(&("tablet_rssi", "None".into())));
        assert!(st.contains(&("tablet_ip", "None".into())));
    }

    #[test]
    fn the_tablets_address_is_announced_and_published() {
        assert!(dev().all(&[]).iter().any(|(t, p)| t.contains("/tablet_ip/") && p.contains("\"diagnostic\"")));
        let s = link::TabletStatus { ip: Some("10.0.0.9".into()), ..Default::default() };
        assert!(tablet_states(&s).contains(&("tablet_ip", "10.0.0.9".into())));
        // Kindles from before this don't send it.
        let old = r#"{"t":"status","wifi":true,"charge_paused":false,"version":"0.1.0"}"#;
        let link::ToEsp::Status(s) = link::decode(old.as_bytes()).unwrap() else { panic!() };
        assert_eq!(s.ip, None);
    }
}
