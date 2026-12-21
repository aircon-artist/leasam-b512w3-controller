//! Firmware for the v2 aircon board (ESP32-S3-MINI-1-N8).
//!
//! It replaces the Leasam B512W3 wall controller: it sends the unit its control frame,
//! runs the thermostat, and talks to Home Assistant over MQTT and to the Kindle wall
//! controller over USB. Control never depends on the network: the frame is sent from
//! power-up, and the Kindle can change everything except where the thermostat needs room
//! temperatures from Home Assistant.
//!
//! Threads: `tx` sends the frame; `sampler` reads AUX, VRES and the tablet output and runs
//! the tablet's load shedding; the USB host's tasks pass the Kindle's lines on; `ha_rest`
//! fetches weather and history; this one (main) owns the `Controller` and does everything
//! else from a channel of `Event`s.

mod ha_rest;
mod hw;
mod link;
mod ota;
mod store;

mod secrets {
    include!(concat!(env!("OUT_DIR"), "/secrets.rs"));
}

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use aircon_control::discovery::{self, Device};
use aircon_control::ha::{WEATHER_INTERVAL_MS, WEATHER_RETRY_MS};
use aircon_control::tablet::LinkWatchdog;
use aircon_control::unit::HISTORY_KEEP_MS;
use aircon_control::{Applied, Controller};
use aircon_link::{self as proto, Control, TabletStatus, ToEsp, ToKindle, on_off, parse_on_off};
use anyhow::Result;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::mqtt::client::{EspMqttClient, EventPayload, LwtConfiguration, MqttClientConfiguration, QoS};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sntp::EspSntp;
use esp_idf_svc::sys;
use esp_idf_svc::wifi::{ClientConfiguration, Configuration, EspWifi};
use log::{info, warn};

use crate::ha_rest::{Request, WeatherData};
use crate::hw::Shared;
use crate::store::Store;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MODEL: &str = "Leasam B512W3 replacement v2";

/// Wait for the reservoir to charge before Wi-Fi's current bursts...
const WIFI_START_MIN_V: f32 = 13.0;
/// ...but no longer than this.
const WIFI_START_TIMEOUT_MS: u64 = 20_000;
const WIFI_RETRY_MS: u64 = 10_000;
/// Wi-Fi down this long: restart the radio...
const WIFI_RADIO_RESTART_MS: u64 = 60_000;
/// ...and this long: reboot, but only while the aircon is off (a reboot turns it off and
/// locks the compressor out, and control doesn't need Wi-Fi).
const WIFI_REBOOT_MS: u64 = 5 * 60_000;
/// 15 dBm, in 0.25 dBm units: moderate peak current with better uplink margin than 8.5 dBm.
const WIFI_TX_POWER: i8 = 60;

/// The USB host (the Kindle link) takes the S3's only USB PHY. Until then the chip's
/// USB-Serial/JTAG stays up on J2, so `esptool --before default_reset` can force download
/// mode over USB after any reset. That's the only way to reflash a build that never
/// reaches MQTT, because BOOT (IO0) is shorted to 3V3 under the module. Costs nothing: the
/// Kindle's 5 V only comes on after `TAB_BOOT_DELAY_MS` (also 30 s) anyway.
const USB_ESCAPE_WINDOW_MS: u64 = 30_000;

const AUX_PUBLISH_MS: u64 = 10_000;
const RSSI_PUBLISH_MS: u64 = 30_000;
const UPTIME_PUBLISH_MS: u64 = 60_000;
/// Rooms are sent to the Kindle at most this often while readings arrive, and at least
/// this often (so readings that go stale disappear).
const ROOMS_MIN_GAP_MS: u64 = 5_000;
const ROOMS_MAX_GAP_MS: u64 = 60_000;

/// The controller's clock starts here rather than at 0, so readings from HA's history
/// from before boot still fit in its (ms since boot) timeline.
const CLOCK_OFFSET_MS: u64 = HISTORY_KEEP_MS;

/// Milliseconds since boot.
pub fn now_ms() -> u64 {
    (unsafe { sys::esp_timer_get_time() } / 1000) as u64
}

fn clock() -> u64 {
    now_ms() + CLOCK_OFFSET_MS
}

/// Unix seconds, once SNTP has set the clock.
fn unix_now() -> Option<i64> {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64;
    (t > 1_700_000_000).then_some(t)
}

pub enum Event {
    MqttConnected,
    MqttDisconnected,
    MqttMessage { topic: String, payload: String },
    /// The AUX mean over the last second.
    AuxSecond(f32),
    LinkUp,
    LinkDown,
    LinkMsg(ToEsp),
    Weather(WeatherData),
    WeatherFailed,
    /// sensor → (Unix seconds, °C), oldest first.
    History(Vec<(String, Vec<(i64, f32)>)>),
}

// ---------- survives a software reboot ----------

const RTC_MAGIC_VALUE: u32 = 0xA1C0_0002;
#[unsafe(link_section = ".rtc_noinit")]
static RTC_MAGIC: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc_noinit")]
static RTC_WIFI_REBOOT: AtomicU8 = AtomicU8::new(0);
#[unsafe(link_section = ".rtc_noinit")]
static RTC_LAST_DISC: AtomicU8 = AtomicU8::new(0);

/// The last Wi-Fi disconnect's reason (0: none since power-on).
static LAST_DISC: AtomicU8 = AtomicU8::new(0);

unsafe extern "C" fn on_wifi_disconnected(_: *mut c_void, _: sys::esp_event_base_t, _: i32, data: *mut c_void) {
    // SAFETY: ESP-IDF passes a wifi_event_sta_disconnected_t with this event.
    let reason = unsafe { (*(data as *const sys::wifi_event_sta_disconnected_t)).reason };
    if u32::from(reason) == sys::wifi_err_reason_t_WIFI_REASON_ASSOC_LEAVE {
        return; // we disconnected on purpose (radio restart)
    }
    LAST_DISC.store(reason, Ordering::Relaxed);
    RTC_LAST_DISC.store(reason, Ordering::Relaxed);
}

fn restart_reason(wifi_reboot: bool) -> String {
    let r = unsafe { sys::esp_reset_reason() };
    #[allow(non_upper_case_globals)]
    match r {
        sys::esp_reset_reason_t_ESP_RST_POWERON => "Power on".into(),
        sys::esp_reset_reason_t_ESP_RST_SW if wifi_reboot => "Wi-Fi watchdog".into(),
        sys::esp_reset_reason_t_ESP_RST_SW => "Software (OTA or restart)".into(),
        sys::esp_reset_reason_t_ESP_RST_PANIC => "Crash".into(),
        sys::esp_reset_reason_t_ESP_RST_INT_WDT => "Watchdog (interrupt)".into(),
        sys::esp_reset_reason_t_ESP_RST_TASK_WDT => "Watchdog (task)".into(),
        sys::esp_reset_reason_t_ESP_RST_WDT => "Watchdog (other)".into(),
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT => "Brownout".into(),
        sys::esp_reset_reason_t_ESP_RST_EXT => "Reset button".into(),
        sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => "Deep sleep".into(),
        sys::esp_reset_reason_t_ESP_RST_USB => "USB".into(),
        _ => format!("Other ({r})"),
    }
}

fn disconnect_reason(r: u8) -> String {
    // Not "None": HA's MQTT sensor reads that as unknown.
    let name = match r {
        0 => return "No disconnects".into(),
        2 => "AUTH_EXPIRE",
        3 => "AUTH_LEAVE",
        4 => "ASSOC_EXPIRE",
        15 => "4WAY_HANDSHAKE_TIMEOUT",
        200 => "BEACON_TIMEOUT",
        201 => "NO_AP_FOUND",
        202 => "AUTH_FAIL",
        203 => "ASSOC_FAIL",
        204 => "HANDSHAKE_TIMEOUT",
        205 => "CONNECTION_FAIL",
        _ => "OTHER",
    };
    format!("{name} ({r})")
}

// ---------- the app ----------

struct App {
    ctl: Controller,
    store: Store,
    hw: Arc<Shared>,
    wifi: EspWifi<'static>,
    mqtt: EspMqttClient<'static>,
    ha: Sender<Request>,
    node_id: String,

    // MQTT
    mqtt_up: bool,
    marked_good: bool,
    /// Last value published on each topic, so only changes are sent.
    published: HashMap<String, String>,

    // Wi-Fi
    wifi_down_since: Option<u64>,
    wifi_ever_up: bool,
    wifi_reconnects: u32,
    last_wifi_try: u64,
    last_radio_restart: u64,

    // The Kindle
    usb_up: bool,
    last_rx: Option<u64>,
    link_alive: bool,
    link_reconnects: u32,
    link_watchdog: LinkWatchdog,
    tablet: Option<TabletStatus>,
    sent_state: Option<proto::AirconState>,
    sent_state_at: u64,
    rooms_dirty: bool,
    rooms_sent_at: u64,

    // Home Assistant REST
    weather: Option<(WeatherData, u64)>,
    weather_due: u64,
    history_due: bool,

    // reporting
    restart_reason: String,
    vres_at_boot: f32,
    boot_wifi_wait: u64,
    last_sec: u64,
    last_aux: u64,
    last_rssi: u64,
    last_uptime: u64,
}

impl App {
    fn device(&self) -> Device<'_> {
        Device { node_id: &self.node_id, base: &self.node_id, model: MODEL, sw_version: VERSION }
    }

    // ---------- MQTT ----------

    fn publish_raw(&mut self, topic: &str, payload: &str, retain: bool) {
        if let Err(e) = self.mqtt.enqueue(topic, QoS::AtMostOnce, retain, payload.as_bytes()) {
            warn!("publish {topic} failed: {e}");
        }
    }

    /// Publishes a state (retained) if it changed, or always with `force`.
    fn publish(&mut self, rel: &str, value: String, force: bool) {
        if !self.mqtt_up {
            return;
        }
        let topic = discovery::topic(&self.node_id, rel);
        if !force && self.published.get(&topic) == Some(&value) {
            return;
        }
        self.publish_raw(&topic, &value, true);
        self.published.insert(topic, value);
    }

    fn publish_all(&mut self, list: Vec<(&'static str, String)>, force: bool) {
        for (t, v) in list {
            self.publish(t, v, force);
        }
    }

    fn publish_discovery(&mut self) {
        let msgs = self.device().all(&self.ctl.room_options());
        for (t, p) in msgs {
            self.publish_raw(&t, &p, true);
        }
        for t in self.device().removed() {
            self.publish_raw(&t, "", true);
        }
    }

    fn publish_states(&mut self, force: bool) {
        let now = clock();
        self.publish_all(discovery::unit_states(&self.ctl, now), force);
        self.publish_all(discovery::rooms_states(&self.ctl), force);
        if let Some(t) = self.tablet.clone() {
            self.publish_all(discovery::tablet_states(&t), force);
        }
        let (wanted, status, sheds, faults, cycles) = {
            let t = self.hw.tablet.lock().unwrap();
            (t.wanted, t.status, t.sheds, t.faults, t.cycles)
        };
        self.publish("tablet", on_off(wanted).into(), force);
        self.publish("tablet_status", status.into(), force);
        self.publish("tablet_sheds", sheds.to_string(), force);
        self.publish("tablet_faults", faults.to_string(), force);
        self.publish("tablet_cycles", cycles.to_string(), force);
        self.publish("tablet_link", on_off(self.link_alive).into(), force);
        self.publish("tablet_link_reconnects", self.link_reconnects.to_string(), force);
        self.publish("wifi_reconnects", self.wifi_reconnects.to_string(), force);
        self.publish("wifi_disconnect", disconnect_reason(LAST_DISC.load(Ordering::Relaxed)), force);
    }

    fn on_mqtt_connected(&mut self) {
        info!("MQTT connected");
        self.mqtt_up = true;
        self.published.clear();
        self.publish_discovery();
        self.publish_states(true);
        self.publish("restart_reason", self.restart_reason.clone(), true);
        self.publish("vres_at_boot", format!("{:.2}", self.vres_at_boot), true);
        self.publish("boot_wifi_wait", self.boot_wifi_wait.to_string(), true);
        self.publish("version", VERSION.into(), true);
        self.publish("uptime", (now_ms() / 1000).to_string(), true);
        let mut topics: Vec<String> = discovery::command_topics().iter().map(|t| discovery::topic(&self.node_id, t)).collect();
        topics.push("homeassistant/status".into());
        for t in topics {
            if let Err(e) = self.mqtt.subscribe(&t, QoS::AtMostOnce) {
                warn!("subscribe {t} failed: {e}");
            }
        }
        // Last, so HA only marks entities available once fresh state is in.
        let status = discovery::topic(&self.node_id, "status");
        self.publish_raw(&status, "online", true);
        if !self.marked_good {
            // This image can reach MQTT: keep it.
            ota::mark_good();
            self.marked_good = true;
        }
    }

    fn on_mqtt_message(&mut self, topic: &str, payload: &str) {
        let now = clock();
        if topic == "homeassistant/status" {
            let online = payload != "offline";
            self.ctl.set_ha_online(online, now);
            if payload == "online" {
                // HA restarted (its birth message isn't retained): announce everything again.
                self.publish_discovery();
                self.publish_states(true);
            }
            self.after_change(Applied::Unit);
            self.rooms_dirty = true;
            return;
        }
        let Some(rel) = topic.strip_prefix(&self.node_id).and_then(|t| t.strip_prefix('/')) else { return };
        if let Some(rest) = rel.strip_prefix("room/") {
            self.ctl.on_room_message(rest, payload, now);
            if rest.ends_with("/temperature") {
                self.rooms_dirty = true;
            }
            self.after_change(Applied::Unit);
            return;
        }
        let Some(name) = rel.strip_suffix("/set") else { return };
        match name {
            "tablet" => match parse_on_off(payload) {
                Some(on) => {
                    self.hw.tablet.lock().unwrap().set_wanted(on, now_ms());
                    self.publish("tablet", on_off(on).into(), false);
                }
                None => warn!("bad tablet/set {payload:?}"),
            },
            "ota" => ota::start(payload.trim().to_string()),
            _ => match Control::parse(name) {
                Some(c) => match self.ctl.apply(c, payload, now) {
                    Ok(a) => self.after_change(a),
                    Err(e) => {
                        warn!("{e}");
                        // Put HA's entity back to the real value.
                        self.publish_all(discovery::unit_states(&self.ctl, now), true);
                    }
                },
                None => {}
            },
        }
    }

    /// After a control changed, from HA or the Kindle: save, publish, tell the Kindle.
    fn after_change(&mut self, a: Applied) {
        if self.ctl.take_settings_dirty() {
            self.store.save(&self.ctl.settings);
        }
        hw::FRAME_BITS.store(self.ctl.frame_bits(), Ordering::Relaxed);
        if a == Applied::Unchanged {
            return;
        }
        self.publish_all(discovery::unit_states(&self.ctl, clock()), false);
        match a {
            Applied::Tablet => {
                self.send(&ToKindle::Tablet(self.ctl.settings.tablet));
            }
            _ => self.send_state(false),
        }
    }

    // ---------- the Kindle ----------

    fn send(&mut self, msg: &ToKindle) -> bool {
        self.usb_up && link::send(msg)
    }

    fn state_for_kindle(&self) -> proto::AirconState {
        self.ctl.aircon_state(clock(), self.wifi_up(), self.mqtt_up, unix_now())
    }

    /// Sends the state if it changed, or with `force` (and as the heartbeat).
    fn send_state(&mut self, force: bool) {
        let s = self.state_for_kindle();
        let changed = self.sent_state.as_ref().is_none_or(|old| !old.same_display(&s));
        if !force && !changed {
            return;
        }
        if self.send(&ToKindle::State(s.clone())) {
            self.sent_state = Some(s);
            self.sent_state_at = now_ms();
        }
    }

    fn send_rooms(&mut self) {
        let rooms = self.ctl.rooms(clock());
        if self.send(&ToKindle::Rooms { rooms }) {
            self.rooms_dirty = false;
            self.rooms_sent_at = now_ms();
        }
    }

    fn send_weather(&mut self) {
        let Some((w, at)) = &self.weather else { return };
        let msg = ToKindle::Weather(proto::Weather {
            condition: w.condition.clone(),
            temperature: w.temperature,
            forecast: w.forecast.clone(),
            age: ((now_ms() - at) / 1000) as u32,
        });
        self.send(&msg);
    }

    /// Everything the Kindle needs, on a new connection.
    fn send_all(&mut self) {
        let hello = ToKindle::Hello { proto: proto::PROTOCOL_VERSION, fw: VERSION.into() };
        if !self.send(&hello) {
            return;
        }
        self.send(&ToKindle::Tablet(self.ctl.settings.tablet));
        self.sent_state = None;
        self.send_state(true);
        self.send_rooms();
        self.send_weather();
    }

    fn on_link_msg(&mut self, msg: ToEsp) {
        self.last_rx = Some(now_ms());
        match msg {
            ToEsp::Set { id, key, value } => {
                let r = self.ctl.apply(key, &value, clock());
                let ack = match &r {
                    Ok(_) => ToKindle::Ack { id, ok: true, err: None },
                    Err(e) => ToKindle::Ack { id, ok: false, err: Some(e.clone()) },
                };
                self.send(&ack);
                match r {
                    Ok(a) => self.after_change(a),
                    Err(e) => {
                        warn!("from the Kindle: {e}");
                        self.send_state(true);
                    }
                }
            }
            ToEsp::Status(s) => {
                self.publish_all(discovery::tablet_states(&s), false);
                self.tablet = Some(s);
            }
            ToEsp::Ping | ToEsp::Unknown => {}
        }
    }

    fn update_link_alive(&mut self) {
        let now = now_ms();
        let alive = self.usb_up && self.last_rx.is_some_and(|t| now - t < proto::LINK_TIMEOUT.as_millis() as u64);
        if alive != self.link_alive {
            self.link_alive = alive;
            info!("Kindle link {}", if alive { "up" } else { "down" });
            if alive {
                self.link_reconnects += 1;
                self.send_all();
            }
            self.publish("tablet_link", on_off(alive).into(), false);
            self.publish("tablet_link_reconnects", self.link_reconnects.to_string(), false);
        }
    }

    // ---------- Wi-Fi ----------

    fn wifi_up(&self) -> bool {
        self.wifi.is_up().unwrap_or(false)
    }

    fn wifi_watchdog(&mut self) {
        let now = now_ms();
        if self.wifi_up() {
            if self.wifi_down_since.is_some() && self.wifi_ever_up {
                self.wifi_reconnects += 1;
            }
            self.wifi_down_since = None;
            self.wifi_ever_up = true;
            return;
        }
        let since = *self.wifi_down_since.get_or_insert(now);
        let down = now - since;
        if down >= WIFI_REBOOT_MS && !self.ctl.power {
            warn!("Wi-Fi down for {} s with the aircon off: rebooting", down / 1000);
            RTC_WIFI_REBOOT.store(1, Ordering::Relaxed);
            unsafe { sys::esp_restart() };
        }
        if down >= WIFI_RADIO_RESTART_MS && now - self.last_radio_restart >= WIFI_RADIO_RESTART_MS {
            warn!("Wi-Fi down for {} s: restarting the radio", down / 1000);
            self.last_radio_restart = now;
            let _ = self.wifi.disconnect();
            let _ = self.wifi.stop();
            if let Err(e) = self.wifi.start() {
                warn!("Wi-Fi start failed: {e}");
            }
            unsafe { sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER) };
            self.last_wifi_try = 0;
        }
        if self.last_wifi_try == 0 || now - self.last_wifi_try >= WIFI_RETRY_MS {
            self.last_wifi_try = now;
            if !self.wifi.is_connected().unwrap_or(false) {
                let _ = self.wifi.connect();
            }
        }
    }

    // ---------- Home Assistant REST ----------

    fn ha_rest(&mut self) {
        if !ha_rest::configured() || !self.wifi_up() || unix_now().is_none() {
            return;
        }
        let now = now_ms();
        if ha_rest::weather_configured() && now >= self.weather_due {
            self.weather_due = now + WEATHER_INTERVAL_MS; // pushed back on failure
            let _ = self.ha.send(Request::Weather);
        }
        if self.history_due {
            self.history_due = false;
            let sensors = self.ctl.room_sensors();
            if !sensors.is_empty() {
                let since = unix_now().unwrap() - (HISTORY_KEEP_MS / 1000) as i64;
                let _ = self.ha.send(Request::History { sensors, since });
            }
        }
    }

    fn on_history(&mut self, h: Vec<(String, Vec<(i64, f32)>)>) {
        let (Some(unix), now) = (unix_now(), clock()) else { return };
        for (sensor, points) in h {
            let points: Vec<(u64, f32)> = points
                .into_iter()
                .filter_map(|(t, v)| {
                    let ago_ms = (unix - t).checked_mul(1000)?;
                    (ago_ms >= 0).then(|| (now.saturating_sub(ago_ms as u64), v))
                })
                .collect();
            self.ctl.backfill_history(&sensor, &points, now);
        }
        self.rooms_dirty = true;
    }

    // ---------- events and housekeeping ----------

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::MqttConnected => self.on_mqtt_connected(),
            Event::MqttDisconnected => {
                if self.mqtt_up {
                    info!("MQTT disconnected");
                }
                self.mqtt_up = false;
            }
            Event::MqttMessage { topic, payload } => self.on_mqtt_message(&topic, &payload),
            Event::AuxSecond(aux) => {
                if self.ctl.on_aux_second(aux, clock()) {
                    self.after_change(Applied::Unit);
                }
            }
            Event::LinkUp => {
                info!("Kindle enumerated");
                self.usb_up = true;
                // It counts as alive once it says something; say hello now so it does.
                self.send_all();
            }
            Event::LinkDown => {
                info!("Kindle unplugged");
                self.usb_up = false;
                self.last_rx = None;
            }
            Event::LinkMsg(m) => self.on_link_msg(m),
            Event::Weather(w) => {
                self.weather = Some((w, now_ms()));
                self.send_weather();
            }
            Event::WeatherFailed => self.weather_due = now_ms() + WEATHER_RETRY_MS,
            Event::History(h) => self.on_history(h),
        }
        self.update_link_alive();
    }

    fn tick(&mut self) {
        let now = now_ms();
        if self.ctl.take_rooms_settled(clock()) {
            // The room list changed: new select options, and history for new sensors.
            if self.mqtt_up {
                let (t, p) = self.device().thermostat_room(&self.ctl.room_options());
                self.publish_raw(&t, &p, true);
            }
            self.publish_all(discovery::rooms_states(&self.ctl), false);
            self.after_change(Applied::Unit);
            self.rooms_dirty = true;
            self.history_due = true;
        }
        if (self.rooms_dirty && now - self.rooms_sent_at >= ROOMS_MIN_GAP_MS) || now - self.rooms_sent_at >= ROOMS_MAX_GAP_MS {
            self.send_rooms();
        }
        if now - self.last_sec < 1000 {
            return;
        }
        self.last_sec = now;

        // Ends lockouts, notices stale rooms.
        self.ctl.update(clock());
        hw::FRAME_BITS.store(self.ctl.frame_bits(), Ordering::Relaxed);
        self.publish_all(discovery::unit_states(&self.ctl, clock()), false);
        let heartbeat = now - self.sent_state_at >= proto::HEARTBEAT.as_millis() as u64;
        self.send_state(heartbeat);

        self.update_link_alive();
        let on = self.hw.tablet.lock().unwrap().is_on();
        if self.link_watchdog.check(now, on, self.link_alive) {
            warn!("Kindle link not up: power-cycling it");
            self.hw.tablet.lock().unwrap().power_cycle(now);
        }

        self.wifi_watchdog();
        self.ha_rest();
        self.publish_states(false);

        if now - self.last_aux >= AUX_PUBLISH_MS {
            self.last_aux = now;
            let w = self.hw.take_window();
            let limiting = self.hw.take_limiting();
            if limiting > 0 {
                warn!("tablet output current-limited for {} ms", limiting * 10);
            }
            if w.n > 0 {
                let n = w.n as f32;
                self.publish("aux", format!("{:.2}", w.aux_sum / n), true);
                self.publish("aux_min", format!("{:.2}", w.aux_min), true);
                self.publish("aux_max", format!("{:.2}", w.aux_max), true);
                self.publish("vres", format!("{:.2}", w.vres_sum / n), true);
                self.publish("vres_min", format!("{:.2}", w.vres_min), true);
                self.publish("tablet_v", format!("{:.2}", w.vtab_sum / n), true);
            }
        }
        if now - self.last_rssi >= RSSI_PUBLISH_MS {
            self.last_rssi = now;
            if self.wifi_up() {
                if let Ok(rssi) = self.wifi.driver().get_rssi() {
                    self.publish("rssi", rssi.to_string(), true);
                }
            }
        }
        if now - self.last_uptime >= UPTIME_PUBLISH_MS {
            self.last_uptime = now;
            self.publish("uptime", (now / 1000).to_string(), true);
        }
    }

    fn run(mut self, rx: Receiver<Event>) -> ! {
        unsafe { sys::esp_task_wdt_add(std::ptr::null_mut()) };
        loop {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ev) => self.handle(ev),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => unreachable!("the threads and callbacks holding senders run for good"),
            }
            self.tick();
            unsafe { sys::esp_task_wdt_reset() };
        }
    }
}

fn node_id() -> String {
    // Factory MAC from eFuse: unique per chip, and readable before Wi-Fi starts.
    let mut mac = [0u8; 6];
    unsafe { sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) };
    format!("aircon_{}", mac.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

fn main() -> Result<()> {
    sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    info!("aircon firmware {VERSION}");

    // Carried over a software reboot.
    if RTC_MAGIC.load(Ordering::Relaxed) != RTC_MAGIC_VALUE {
        RTC_MAGIC.store(RTC_MAGIC_VALUE, Ordering::Relaxed);
        RTC_WIFI_REBOOT.store(0, Ordering::Relaxed);
        RTC_LAST_DISC.store(0, Ordering::Relaxed);
    }
    let restart_reason = restart_reason(RTC_WIFI_REBOOT.swap(0, Ordering::Relaxed) != 0);
    LAST_DISC.store(RTC_LAST_DISC.load(Ordering::Relaxed), Ordering::Relaxed);
    info!("restart reason: {restart_reason}");

    // Control first: the unit gets its frame from power-up, whatever else happens.
    hw::init_gpio()?;
    let nvs = EspDefaultNvsPartition::take()?;
    let store = Store::new(nvs.clone())?;
    // Power always starts off, whatever was set before the reboot.
    let ctl = Controller::new(store.load(), clock());
    hw::FRAME_BITS.store(ctl.frame_bits(), Ordering::Relaxed);
    hw::start_tx()?;

    let (tx, rx) = channel::<Event>();
    let shared = hw::start_sampler(tx.clone())?;
    let link_tx = tx.clone();
    std::thread::Builder::new().name("link_start".into()).stack_size(6144).spawn(move || {
        info!("USB escape window: esptool can reach USB-Serial/JTAG for {} s", USB_ESCAPE_WINDOW_MS / 1000);
        std::thread::sleep(Duration::from_millis(USB_ESCAPE_WINDOW_MS));
        match link::start(link_tx) {
            Ok(()) => info!("USB host started"),
            Err(e) => warn!("USB host: {e}"),
        }
    })?;

    // Let the reservoir charge before Wi-Fi's current bursts.
    let vres_at_boot = shared.vres();
    let t0 = now_ms();
    while shared.vres() < WIFI_START_MIN_V && now_ms() - t0 < WIFI_START_TIMEOUT_MS {
        std::thread::sleep(Duration::from_millis(100));
    }
    let boot_wifi_wait = now_ms() - t0;

    let node_id = node_id();
    info!("node id {node_id}");

    let peripherals = Peripherals::take()?;
    let sysloop = EspSystemEventLoop::take()?;
    let mut wifi = EspWifi::new(peripherals.modem, sysloop.clone(), Some(nvs))?;
    wifi.set_configuration(&Configuration::Client(ClientConfiguration {
        ssid: secrets::WIFI_SSID.try_into().map_err(|_| anyhow::anyhow!("SSID too long"))?,
        password: secrets::WIFI_PASSWORD.try_into().map_err(|_| anyhow::anyhow!("Wi-Fi password too long"))?,
        ..Default::default()
    }))?;
    unsafe {
        sys::esp!(sys::esp_event_handler_register(
            sys::WIFI_EVENT,
            sys::wifi_event_t_WIFI_EVENT_STA_DISCONNECTED as i32,
            Some(on_wifi_disconnected),
            std::ptr::null_mut(),
        ))?;
    }
    wifi.start()?;
    unsafe { sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER) };
    if let Err(e) = wifi.connect() {
        warn!("Wi-Fi connect: {e}");
    }
    let sntp = EspSntp::new_default()?;
    std::mem::forget(sntp); // runs for good

    let status_topic = discovery::topic(&node_id, "status");
    let mqtt_tx = tx.clone();
    let prefix = format!("{node_id}/");
    let mqtt = EspMqttClient::new_cb(
        &format!("mqtt://{}:{}", secrets::MQTT_HOST, secrets::MQTT_PORT),
        &MqttClientConfiguration {
            client_id: Some(&node_id),
            username: (!secrets::MQTT_USER.is_empty()).then_some(secrets::MQTT_USER),
            password: (!secrets::MQTT_PASSWORD.is_empty()).then_some(secrets::MQTT_PASSWORD),
            lwt: Some(LwtConfiguration { topic: &status_topic, payload: b"offline", qos: QoS::AtMostOnce, retain: true }),
            // Tolerate brief Wi-Fi hiccups without LWT flaps.
            keep_alive_interval: Some(Duration::from_secs(60)),
            reconnect_timeout: Some(Duration::from_secs(5)),
            network_timeout: Duration::from_secs(5),
            buffer_size: 2048,
            out_buffer_size: 2048,
            ..Default::default()
        },
        move |ev| {
            let e = match ev.payload() {
                EventPayload::Connected(_) => Event::MqttConnected,
                EventPayload::Disconnected => Event::MqttDisconnected,
                EventPayload::Received { topic: Some(topic), data, .. } => {
                    if !topic.starts_with(&prefix) && topic != "homeassistant/status" {
                        return;
                    }
                    Event::MqttMessage { topic: topic.to_string(), payload: String::from_utf8_lossy(data).into_owned() }
                }
                _ => return,
            };
            let _ = mqtt_tx.send(e);
        },
    )?;

    let ha = ha_rest::start(tx.clone())?;
    drop(tx);

    let app = App {
        ctl,
        store,
        hw: shared,
        wifi,
        mqtt,
        ha,
        node_id,
        mqtt_up: false,
        marked_good: false,
        published: HashMap::new(),
        wifi_down_since: None,
        wifi_ever_up: false,
        wifi_reconnects: 0,
        last_wifi_try: now_ms(),
        last_radio_restart: 0,
        usb_up: false,
        last_rx: None,
        link_alive: false,
        link_reconnects: 0,
        link_watchdog: LinkWatchdog::default(),
        tablet: None,
        sent_state: None,
        sent_state_at: 0,
        rooms_dirty: true,
        rooms_sent_at: 0,
        weather: None,
        weather_due: 0,
        history_due: true,
        restart_reason,
        vres_at_boot,
        boot_wifi_wait,
        last_sec: 0,
        last_aux: now_ms(),
        last_rssi: 0,
        last_uptime: now_ms(),
    };
    // The channel's other senders live in threads and callbacks that run for good.
    app.run(rx)
}
