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
#[cfg(feature = "hotspot_test")]
mod hotspot_test;
mod hw;
mod link;
mod ota;
#[cfg(feature = "run_once")]
mod run_once;
#[cfg(feature = "settings_test")]
mod settings_test;
mod setup;
mod store;

mod secrets {
    include!(concat!(env!("OUT_DIR"), "/secrets.rs"));
}

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;

use aircon_control::discovery::{self, Device};
use aircon_control::ha::{self, WEATHER_INTERVAL_MS, WEATHER_RETRY_MS, WEATHER_STALE_MS, WeatherData};
use aircon_control::net::{self, Failure, NetSettings, Source, Step, Trial};
use aircon_control::setup::{self as rules, Session};
use aircon_control::tablet::LinkWatchdog;
use aircon_control::unit::HISTORY_KEEP_MS;
use aircon_control::web::View;
use aircon_control::{Applied, Controller};
use aircon_link::{self as proto, Control, TabletStatus, ToEsp, ToKindle, on_off, parse_on_off};
use anyhow::Result;
use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::mqtt::client::{Details, EspMqttClient, EventPayload, LwtConfiguration, MqttClientConfiguration, QoS};
use esp_idf_svc::ipv4;
use esp_idf_svc::netif::{EspNetif, NetifConfiguration, NetifStack};
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sntp::EspSntp;
use esp_idf_svc::sys;
use esp_idf_svc::wifi::{AuthMethod, ClientConfiguration, Configuration, EspWifi, WifiDriver};
use log::{info, warn};

use crate::ha_rest::Request;
use crate::hw::Shared;
use crate::setup::{Hotspot, SetupEvent};
use crate::store::Store;

#[cfg(not(feature = "run_once"))]
const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(all(feature = "run_once", not(any(feature = "hotspot_test", feature = "settings_test", feature = "setup_test"))))]
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-run-once");
#[cfg(all(feature = "hotspot_test", not(feature = "settings_test")))]
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-hotspot-test");
#[cfg(all(feature = "setup_test", not(any(feature = "hotspot_test", feature = "settings_test"))))]
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-setup-test");
#[cfg(feature = "settings_test")]
const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), "-settings-test");
const MODEL: &str = "Leasam B512W3 replacement v2";

/// Wait for the reservoir to charge before Wi-Fi's current bursts...
const WIFI_START_MIN_V: f32 = 13.0;
/// ...but no longer than this.
const WIFI_START_TIMEOUT_MS: u64 = 20_000;
const WIFI_RETRY_MS: u64 = 10_000;
const NOT_SAVED: &str = "The aircon couldn't save the settings";
/// How long to keep trying to tell the Kindle how setup ended.
const SETUP_TELL_MS: u64 = 10_000;
const COULDNT_OPEN: &str = "The aircon couldn't start its hotspot";
const MQTT_RETRY_MS: u64 = 5_000;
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

pub enum MqttEvent {
    Connected,
    Disconnected,
    /// The broker refused the login.
    Refused,
    Message { topic: String, payload: String },
}

pub enum Event {
    /// With the number of the connection it came from.
    Mqtt(u32, MqttEvent),
    /// The old connection has gone.
    MqttClosed,
    /// With the number of the setup it came from.
    Setup(u32, SetupEvent),
    /// What `setup::find_broker` found, with the number it was given.
    Broker(u32, Option<(String, u16)>),
    /// The AUX mean over the last second.
    AuxSecond(f32),
    LinkUp,
    LinkDown,
    LinkMsg(ToEsp),
    Weather(WeatherData),
    WeatherFailed,
    /// sensor → (Unix seconds, °C), oldest first.
    History(Vec<(String, Vec<(i64, f32)>)>),
    /// A line for MQTT.
    #[cfg(feature = "hotspot_test")]
    HotspotTest(String),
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

/// Wi-Fi being set up from a phone.
struct Setup {
    session: Session,
    /// Until it's off.
    hotspot: Option<Hotspot>,
    /// What the Kindle was last told.
    sent: Option<proto::Setup>,
    /// The Kindle wants to start again, once this one is over.
    again: bool,
    over_since: Option<u64>,
}

struct App {
    ctl: Controller,
    store: Store,
    hw: Arc<Shared>,
    wifi: EspWifi<'static>,
    /// None without settings.
    mqtt: Option<EspMqttClient<'static>>,
    /// Counts connections, to ignore events from earlier ones.
    mqtt_conn: u32,
    mqtt_closing: bool,
    last_mqtt_try: u64,
    /// Whether the radio has the Wi-Fi settings in `net`.
    wifi_applied: bool,
    /// Whether the radio has been told to leave the previous network.
    wifi_left: bool,
    login_refused: bool,
    events: Sender<Event>,
    net: NetSettings,
    net_source: Source,
    trial: Option<Trial>,
    /// Counts searches for the broker. The current one's result is awaited if `finding`.
    find_id: u32,
    finding: bool,
    setup: Option<Setup>,
    setup_id: u32,
    #[cfg(feature = "settings_test")]
    test_report: Option<String>,
    ha: Sender<Request>,
    node_id: String,

    // MQTT
    mqtt_up: bool,
    marked_good: bool,
    #[cfg(feature = "run_once")]
    run_once: run_once::RunOnce,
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
    weather: Option<WeatherData>,
    /// Messages about the weather and rooms' history, until there's time to read them: they
    /// have times in them, so the clock has to be set first.
    weather_msg: Option<String>,
    history_msgs: BTreeMap<String, String>,
    weather_due: u64,
    weather_by_mqtt: bool,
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
        let Some(mqtt) = &mut self.mqtt else { return };
        if let Err(e) = mqtt.enqueue(topic, QoS::AtMostOnce, retain, payload.as_bytes()) {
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
        self.login_refused = false;
        self.published.clear();
        self.publish_discovery();
        self.publish_states(true);
        self.publish("restart_reason", self.restart_reason.clone(), true);
        self.publish("vres_at_boot", format!("{:.2}", self.vres_at_boot), true);
        self.publish("boot_wifi_wait", self.boot_wifi_wait.to_string(), true);
        self.publish("version", VERSION.into(), true);
        #[cfg(feature = "run_once")]
        self.publish_raw(&discovery::topic(&self.node_id, "run_once"), &self.run_once.report(), false);
        self.publish("uptime", (now_ms() / 1000).to_string(), true);
        let mut topics: Vec<String> = discovery::command_topics().iter().map(|t| discovery::topic(&self.node_id, t)).collect();
        topics.push("homeassistant/status".into());
        #[cfg(feature = "settings_test")]
        topics.push(discovery::topic(&self.node_id, "settings_test/set"));
        #[cfg(feature = "hotspot_test")]
        topics.push(discovery::topic(&self.node_id, "hotspot_test/set"));
        for t in topics {
            let Some(mqtt) = &mut self.mqtt else { return };
            if let Err(e) = mqtt.subscribe(&t, QoS::AtMostOnce) {
                warn!("subscribe {t} failed: {e}");
            }
        }
        // Last, so HA only marks entities available once fresh state is in.
        let status = discovery::topic(&self.node_id, "status");
        self.publish_raw(&status, "online", true);
        if self.net_source == Source::BuiltIn && self.trial.is_none() {
            // They work, so save them: a later firmware needn't have them built in.
            if let Err(e) = self.net.check() {
                warn!("not saving the built-in network settings: {e}");
            } else if self.store.save_net(&self.net) {
                info!("network settings saved");
                self.net_source = Source::Saved;
                self.send_wifi();
            }
        }
        #[cfg(feature = "settings_test")]
        self.publish_test_report();
        if self.trial.is_none() {
            self.keep_firmware();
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
        if rel == "weather" {
            self.weather_msg = Some(payload.to_string());
            return;
        }
        if let Some(rest) = rel.strip_prefix("room/") {
            if rest.ends_with("/history") {
                self.history_msgs.insert(rest.to_string(), payload.to_string());
                return;
            }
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
            // An update would overwrite the firmware that the next restart goes back to.
            #[cfg(feature = "run_once")]
            "ota" if self.run_once.armed() => warn!("run once: ignoring an update"),
            #[cfg(feature = "hotspot_test")]
            "hotspot_test" => self.hotspot_test(payload),
            #[cfg(feature = "settings_test")]
            "settings_test" => self.settings_test(payload),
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

    #[cfg(feature = "hotspot_test")]
    fn hotspot_test(&mut self, payload: &str) {
        hotspot_test::AIRCON_ON.store(self.ctl.power, Ordering::Relaxed);
        let running = hotspot_test::RUNNING.load(Ordering::SeqCst);
        let left = run_once::RunOnce::left_ms(now_ms());
        let r = aircon_control::hotspot_test::check(payload, self.run_once.armed(), running, self.ctl.power, self.hw.vres(), left)
            .map_err(String::from)
            .and_then(|ms| hotspot_test::start(ms, self.hw.clone(), self.events.clone()).map_err(|e| e.to_string()));
        if let Err(e) = r {
            self.publish_raw(&discovery::topic(&self.node_id, "hotspot_test"), &format!("refused: {e}"), false);
        }
    }

    /// After a control changed, from HA or the Kindle: save, publish, tell the Kindle.
    fn after_change(&mut self, a: Applied) {
        if self.ctl.take_settings_dirty() {
            self.store.save(&self.ctl.settings);
        }
        hw::FRAME_BITS.store(self.ctl.frame_bits(), Ordering::Relaxed);
        #[cfg(feature = "hotspot_test")]
        hotspot_test::AIRCON_ON.store(self.ctl.power, Ordering::Relaxed);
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
        let (Some(w), Some(now)) = (&self.weather, unix_now()) else { return };
        let msg = ToKindle::Weather(proto::Weather {
            condition: w.condition.clone(),
            temperature: w.temperature,
            forecast: w.forecast.clone(),
            age: now.saturating_sub(w.at).clamp(0, u32::MAX.into()) as u32,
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
        self.send_wifi();
        if let Some(s) = &mut self.setup {
            s.sent = None;
        }
        self.setup_tick();
        self.sent_state = None;
        self.send_state(true);
        self.send_rooms();
        self.send_weather();
    }

    /// The Kindle uses the same network, once it's known to work.
    fn send_wifi(&mut self) {
        if self.net_source == Source::Saved && self.trial.is_none() {
            let w = proto::WifiNetwork { ssid: self.net.wifi_ssid.clone(), password: self.net.wifi_password.clone() };
            self.send(&ToKindle::Wifi(w));
        }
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
            ToEsp::Setup { on: true } => self.setup_start(),
            ToEsp::Setup { on: false } => {
                if let Some(s) = &mut self.setup {
                    s.session.close(rules::CANCELLED);
                    s.again = false;
                }
                self.setup_tick();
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
        // Only the station: a hotspot doesn't count. Nor does any network but the wanted one.
        self.wifi_applied && station_ssid().is_some_and(|s| s == self.net.wifi_ssid.as_bytes()) && self.wifi.sta_netif().is_up().unwrap_or(false)
    }

    fn wifi_watchdog(&mut self) {
        let now = now_ms();
        // An update that can't reach MQTT, for whatever reason: back to the old firmware.
        let busy = self.trial.is_some() || self.setup.is_some();
        if !self.marked_good && !self.mqtt_up && !busy && now >= WIFI_REBOOT_MS && !self.ctl.power && ota::on_trial() {
            warn!("this update hasn't reached MQTT: rebooting into the old firmware");
            unsafe { sys::esp_restart() };
        }
        if self.net.wifi_ssid.is_empty() {
            return;
        }
        if self.mqtt.is_none() && !self.mqtt_closing && now.saturating_sub(self.last_mqtt_try) >= MQTT_RETRY_MS {
            self.open_mqtt(); // it couldn't start
        }
        if !self.wifi_applied {
            self.apply_wifi();
        }
        #[cfg(feature = "hotspot_test")]
        let hotspot = hotspot_test::RUNNING.load(Ordering::SeqCst);
        #[cfg(not(feature = "hotspot_test"))]
        let hotspot = false;
        if hotspot || self.trial.is_some() || self.setup.is_some() {
            // Only reconnect the station. Restarting the radio would end the hotspot, and a
            // trial ends by itself.
            self.wifi_down_since = None;
            // Looking for a network that isn't there would keep cutting a phone off.
            let idle_setup = self.setup.is_some() && self.trial.is_none();
            if !idle_setup && self.wifi_applied && !station_up() && now.saturating_sub(self.last_wifi_try) >= WIFI_RETRY_MS {
                self.last_wifi_try = now;
                let _ = self.wifi.connect();
            }
            return;
        }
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
        if self.last_wifi_try == 0 || now.saturating_sub(self.last_wifi_try) >= WIFI_RETRY_MS {
            self.last_wifi_try = now;
            if self.wifi_applied && !self.wifi.is_connected().unwrap_or(false) {
                let _ = self.wifi.connect();
            }
        }
    }

    // ---------- network settings ----------

    /// Once it has reached MQTT.
    fn keep_firmware(&mut self) {
        // A run-once image is never kept, even if arming failed: then a bootloader with
        // rollback still rejects it.
        if !self.marked_good && cfg!(not(feature = "run_once")) {
            // This image can reach MQTT: keep it.
            ota::mark_good();
            self.marked_good = true;
        }
    }

    /// (Re)connects to the broker in `net`. Closing a connection can take several seconds, so
    /// that happens on another thread, and `MqttClosed` then opens the new one. (Not both at
    /// once: they'd share a client id.)
    fn connect_mqtt(&mut self) {
        let was_up = std::mem::take(&mut self.mqtt_up);
        self.login_refused = false;
        self.mqtt_conn += 1; // ignores the old one's events from now on
        if let Some(mut old) = self.mqtt.take() {
            let (tx, status) = (self.events.clone(), discovery::topic(&self.node_id, "status"));
            let r = std::thread::Builder::new().name("mqtt_close".into()).stack_size(6144).spawn(move || {
                if was_up {
                    // Leaving on purpose doesn't trigger the last will.
                    let _ = old.publish(&status, QoS::AtMostOnce, true, b"offline");
                }
                drop(old);
                let _ = tx.send(Event::MqttClosed);
            });
            // If the thread couldn't start, the old one has been dropped here.
            if let Err(e) = &r {
                warn!("mqtt_close thread: {e}");
            }
            self.mqtt_closing = r.is_ok();
        }
        if !self.mqtt_closing {
            self.open_mqtt();
        }
    }

    fn open_mqtt(&mut self) {
        self.last_mqtt_try = now_ms();
        // Until the Wi-Fi has changed too, it would connect through the old one.
        if !self.net.configured() || !self.wifi_applied {
            return;
        }
        match new_mqtt(&self.net, &self.node_id, self.mqtt_conn, self.events.clone()) {
            Ok(c) => self.mqtt = Some(c),
            Err(e) => warn!("MQTT: {e:#}"),
        }
    }

    /// Moves to other settings. Doesn't save them.
    fn use_net(&mut self, new: NetSettings) {
        let same_wifi = (&self.net.wifi_ssid, &self.net.wifi_password) == (&new.wifi_ssid, &new.wifi_password);
        self.net = new;
        if !same_wifi {
            self.wifi_applied = false;
            self.wifi_left = false;
        }
        self.wifi_down_since = None;
        if self.net.wifi_ssid.is_empty() {
            let _ = self.wifi.disconnect();
        }
        self.connect_mqtt();
    }

    /// Hands the radio new Wi-Fi settings, once it has left the old network. Until that has
    /// worked, `wifi_up` says no: otherwise settings that were never used could look good.
    fn apply_wifi(&mut self) {
        if self.mqtt_closing {
            return; // it's saying goodbye
        }
        // Always once, even if it isn't connected: it may be about to be.
        if !std::mem::replace(&mut self.wifi_left, true) || station_up() {
            let _ = self.wifi.disconnect();
            return; // again in a second
        }
        match start_wifi(&mut self.wifi, &self.net) {
            Ok(()) => {
                self.wifi_applied = true;
                self.last_wifi_try = now_ms();
                self.open_mqtt();
            }
            Err(e) => {
                warn!("Wi-Fi: {e:#}");
                let _ = self.wifi.disconnect(); // it refuses new settings while connecting
            }
        }
    }

    /// Tries new settings. They're only saved if the board reaches the broker with them;
    /// otherwise it goes back to the present ones. Without an MQTT address, it looks for one.
    fn try_net(&mut self, new: NetSettings) -> Result<(), &'static str> {
        new.check_form()?;
        if self.trial.is_some() {
            return Err("Already trying other settings");
        }
        info!("trying new network settings: {new:?}");
        self.finding = false;
        self.trial = Some(Trial::new(self.net.clone(), new.clone(), now_ms()));
        self.use_net(new);
        Ok(())
    }

    fn trial_tick(&mut self) {
        let (wifi_up, mqtt_up, refused) = (self.wifi_up() && !self.mqtt_closing, self.mqtt_up, self.login_refused);
        let Some(t) = &mut self.trial else { return };
        let failure = match t.step(now_ms(), wifi_up, mqtt_up, refused) {
            Step::Wait => {
                if wifi_up && self.net.mqtt_host.is_empty() && !self.finding {
                    let present = (!t.old.mqtt_host.is_empty()).then(|| t.old.mqtt_host.clone());
                    let Ok(ip) = self.wifi.sta_netif().get_ip_info() else { return };
                    if ip.ip.is_unspecified() {
                        return; // just lost it
                    }
                    self.find_id += 1;
                    self.finding = true;
                    if let Err(e) = setup::find_broker(self.find_id, ip.ip, present, self.net.mqtt_port, self.events.clone()) {
                        warn!("{e:#}");
                        self.finding = false; // again in a second
                    }
                }
                return;
            }
            Step::Keep if self.store.save_net(&t.new) => None,
            Step::Keep => Some(NOT_SAVED),
            Step::GoBack(f) => Some(f.text()),
        };
        self.trial_over(failure);
    }

    fn on_broker(&mut self, found: Option<(String, u16)>) {
        let Some(t) = &mut self.trial else { return };
        match found {
            Some((host, port)) => {
                (t.new.mqtt_host, t.new.mqtt_port) = (host, port);
                self.net = t.new.clone();
                self.open_mqtt();
            }
            None => self.trial_over(Some(Failure::NotFound.text())),
        }
    }

    fn trial_over(&mut self, failure: Option<&'static str>) {
        let Some(Trial { old, new, .. }) = self.trial.take() else { return };
        self.finding = false;
        match failure {
            None => {
                info!("the new network settings work: saved");
                self.net_source = Source::Saved;
                self.keep_firmware();
                self.send_wifi();
            }
            Some(why) => {
                warn!("going back to the old network settings: {why}");
                if why == NOT_SAVED && old.check().is_ok() {
                    self.store.save_net(&old); // in case the new ones were
                }
                self.use_net(old);
            }
        }
        if let Some(s) = &mut self.setup {
            s.session.tried(now_ms(), failure.map_or(Ok(()), |f| Err(f.into())));
            if let Some(h) = &s.hotspot {
                h.show(match failure {
                    None => View::Done(new.wifi_ssid),
                    Some(f) => View::Form(Some(f.into())),
                });
            }
            self.setup_tick();
        }
        #[cfg(feature = "settings_test")]
        self.set_test_report(failure);
    }

    // ---------- setup from a phone ----------

    fn setup_start(&mut self) {
        if let Some(s) = &mut self.setup {
            s.sent = None; // the Kindle has missed something
            if !s.session.hotspot() || s.session.stage == proto::SetupStage::Done {
                s.session.close(rules::CANCELLED);
                s.again = true;
            }
            return self.setup_tick();
        }
        self.setup_id += 1;
        let mut session = Session::new(now_ms());
        let mut hotspot = None;
        let ok = if self.trial.is_some() { Err("Busy. Try again in a minute") } else { rules::check(self.ctl.power, self.hw.vres()) };
        match ok {
            Err(why) => session.close(why),
            Ok(()) => match self.hotspot() {
                Ok(h) => hotspot = Some(h),
                Err(e) => {
                    warn!("setup: {e:#}");
                    session.close(COULDNT_OPEN);
                }
            },
        }
        self.setup = Some(Setup { session, hotspot, sent: None, again: false, over_since: None });
        self.setup_tick();
    }

    fn hotspot(&self) -> Result<Hotspot> {
        let address = self.wifi.ap_netif().get_ip_info()?.ip;
        Hotspot::start(self.setup_id, address, self.net.clone(), self.hw.clone(), self.events.clone())
    }

    fn on_setup(&mut self, e: SetupEvent) {
        let Some(s) = &mut self.setup else { return };
        match e {
            SetupEvent::Open => s.session.opened(),
            SetupEvent::CouldntOpen => s.session.close(COULDNT_OPEN),
            SetupEvent::SupplyLow => s.session.close(rules::SUPPLY_LOW),
            SetupEvent::Off => s.hotspot = None,
            SetupEvent::Try(new) if s.session.hotspot() => {
                s.session.trying(&new.wifi_ssid);
                if let Err(e) = self.try_net(new)
                    && let Some(s) = &mut self.setup
                {
                    s.session.tried(now_ms(), Err(e.into()));
                    if let Some(h) = &s.hotspot {
                        h.show(View::Form(Some(e.into())));
                    }
                }
            }
            SetupEvent::Try(_) => {} // just too late
        }
        self.setup_tick();
    }

    /// Moves setup along, and tells the Kindle what changed.
    fn setup_tick(&mut self) {
        let Some(s) = &mut self.setup else { return };
        let phones = if s.hotspot.is_some() { setup::phones() } else { 0 };
        s.session.step(now_ms(), phones, self.ctl.power);
        if !s.session.hotspot()
            && let Some(h) = &s.hotspot
        {
            h.stop();
        }
        let mut msg = proto::Setup {
            stage: s.session.stage,
            ssid: String::new(),
            password: String::new(),
            url: String::new(),
            network: s.session.network.clone(),
            message: s.session.message.clone(),
        };
        if let Some(h) = s.hotspot.as_ref().filter(|_| s.session.hotspot()) {
            (msg.ssid, msg.password, msg.url) = (rules::SSID.into(), h.password.clone(), h.url.clone());
        }
        if s.again {
            msg.stage = proto::SetupStage::Starting;
            msg.message = None;
        }
        let over = s.session.over() && s.hotspot.is_none();
        if s.sent.as_ref() != Some(&msg) {
            s.sent = (self.usb_up && link::send(&ToKindle::Setup(msg.clone()))).then_some(msg);
        }
        if over {
            // The Kindle has to hear how it ended, but not at any price.
            let since = *s.over_since.get_or_insert(now_ms());
            let (told, again) = (s.sent.is_some(), s.again);
            if told || again || !self.usb_up || now_ms() - since >= SETUP_TELL_MS {
                self.setup = None;
                if again {
                    self.setup_start();
                }
            }
        }
    }

    // ---------- Home Assistant REST ----------

    /// Reads what the blueprint has sent, once the clock is set.
    fn ha_messages(&mut self) {
        if unix_now().is_none() {
            return;
        }
        if let Some(m) = self.weather_msg.take()
            && !m.is_empty()
        {
            match ha::parse_weather_message(&m) {
                // An old retained one doesn't replace newer weather from the REST API.
                Some(w) if self.weather.as_ref().is_none_or(|o| w.at >= o.at) => {
                    self.weather = Some(w);
                    self.weather_by_mqtt = true;
                    self.send_weather();
                }
                Some(_) => {}
                None => warn!("bad weather message"),
            }
        }
        let history: Vec<_> = std::mem::take(&mut self.history_msgs)
            .into_iter()
            .filter(|(_, m)| !m.is_empty())
            .filter_map(|(topic, m)| {
                let h = ha::parse_history_message(&m);
                if h.is_none() {
                    warn!("bad room/{topic} message");
                }
                h
            })
            .collect();
        if !history.is_empty() {
            self.on_history(history);
        }
    }

    fn ha_rest(&mut self) {
        if !ha_rest::configured() || !self.wifi_up() || unix_now().is_none() {
            return;
        }
        let now = now_ms();
        let fresh = |w: &WeatherData| unix_now().is_some_and(|t| t.saturating_sub(w.at) < (WEATHER_STALE_MS / 1000) as i64);
        if self.weather_by_mqtt && self.weather.as_ref().is_some_and(fresh) {
            self.weather_due = now;
        } else if ha_rest::weather_configured() && now >= self.weather_due {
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
                    let ago_ms = unix.checked_sub(t)?.checked_mul(1000)?;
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
            Event::Mqtt(conn, _) if conn != self.mqtt_conn => {} // left over from an earlier connection
            Event::MqttClosed => {
                self.mqtt_closing = false;
                self.open_mqtt();
            }
            Event::Setup(id, e) => {
                if id == self.setup_id {
                    self.on_setup(e);
                }
            }
            Event::Broker(id, found) => {
                if id == self.find_id && std::mem::take(&mut self.finding) {
                    self.on_broker(found);
                }
            }
            Event::Mqtt(_, MqttEvent::Connected) => self.on_mqtt_connected(),
            Event::Mqtt(_, MqttEvent::Refused) => {
                warn!("MQTT login refused");
                self.login_refused = true;
            }
            Event::Mqtt(_, MqttEvent::Disconnected) => {
                if self.mqtt_up {
                    info!("MQTT disconnected");
                }
                self.mqtt_up = false;
            }
            Event::Mqtt(_, MqttEvent::Message { topic, payload }) => self.on_mqtt_message(&topic, &payload),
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
                self.weather = Some(w);
                self.weather_by_mqtt = false;
                self.send_weather();
            }
            Event::WeatherFailed => self.weather_due = now_ms() + WEATHER_RETRY_MS,
            Event::History(h) => self.on_history(h),
            #[cfg(feature = "hotspot_test")]
            Event::HotspotTest(s) => self.publish_raw(&discovery::topic(&self.node_id, "hotspot_test"), &s, false),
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

        self.trial_tick();
        self.setup_tick();
        self.wifi_watchdog();
        self.ha_messages();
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

/// The hotspot's network. Phones ask the board for names, so any page leads to the setup page.
fn hotspot_netif() -> NetifConfiguration {
    let router = ipv4::RouterConfiguration::default();
    let dns = Some(router.subnet.gateway);
    NetifConfiguration {
        ip_configuration: Some(ipv4::Configuration::Router(ipv4::RouterConfiguration { dns, secondary_dns: None, ..router })),
        ..NetifConfiguration::wifi_default_router()
    }
}

/// Whether the station has joined a network. Unlike `is_up`, a hotspot doesn't count.
fn station_up() -> bool {
    station_ssid().is_some()
}

/// The network the station has joined.
fn station_ssid() -> Option<Vec<u8>> {
    let mut ap = sys::wifi_ap_record_t::default();
    let joined = unsafe { sys::esp_wifi_sta_get_ap_info(&mut ap) } == sys::ESP_OK;
    joined.then(|| ap.ssid.iter().copied().take_while(|b| *b != 0).collect())
}

/// Sets the station up and starts connecting. Also for changing networks.
fn start_wifi(wifi: &mut EspWifi<'static>, net: &NetSettings) -> Result<()> {
    // Setup's hotspot stays as it is.
    let on = setup::ON.lock().unwrap();
    let hotspot = match wifi.get_configuration()? {
        Configuration::Mixed(_, ap) if *on => Some(ap),
        _ => None,
    };
    let client = ClientConfiguration {
        ssid: net.wifi_ssid.as_str().try_into().map_err(|_| anyhow::anyhow!("SSID too long"))?,
        password: net.wifi_password.as_str().try_into().map_err(|_| anyhow::anyhow!("Wi-Fi password too long"))?,
        auth_method: if net.wifi_password.is_empty() { AuthMethod::None } else { AuthMethod::WPA2Personal },
        ..Default::default()
    };
    wifi.set_configuration(&match hotspot {
        Some(ap) => Configuration::Mixed(client, ap),
        None => Configuration::Client(client),
    })?;
    if !wifi.is_started()? {
        wifi.start()?;
    }
    unsafe { sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER) };
    wifi.connect()?;
    Ok(())
}

/// `conn` goes with every event, so late ones from an earlier connection can be told apart.
fn new_mqtt(net: &NetSettings, node_id: &str, conn: u32, tx: Sender<Event>) -> Result<EspMqttClient<'static>> {
    let status_topic = discovery::topic(node_id, "status");
    let prefix = format!("{node_id}/");
    Ok(EspMqttClient::new_cb(
        &format!("mqtt://{}:{}", net.mqtt_host, net.mqtt_port),
        &MqttClientConfiguration {
            client_id: Some(node_id),
            username: (!net.mqtt_user.is_empty()).then_some(&net.mqtt_user),
            password: (!net.mqtt_password.is_empty()).then_some(&net.mqtt_password),
            lwt: Some(LwtConfiguration { topic: &status_topic, payload: b"offline", qos: QoS::AtMostOnce, retain: true }),
            // Tolerate brief Wi-Fi hiccups without LWT flaps.
            keep_alive_interval: Some(Duration::from_secs(60)),
            reconnect_timeout: Some(Duration::from_secs(5)),
            network_timeout: Duration::from_secs(5),
            // The forecast and room history need the most: up to ~2.5 KB.
            buffer_size: 4096,
            out_buffer_size: 2048,
            ..Default::default()
        },
        move |ev| {
            let e = match ev.payload() {
                EventPayload::Connected(_) => MqttEvent::Connected,
                EventPayload::Disconnected => MqttEvent::Disconnected,
                EventPayload::Error(e)
                    if e.error_type() == sys::esp_mqtt_error_type_t_MQTT_ERROR_TYPE_CONNECTION_REFUSED
                        && [
                            sys::esp_mqtt_connect_return_code_t_MQTT_CONNECTION_REFUSE_BAD_USERNAME,
                            sys::esp_mqtt_connect_return_code_t_MQTT_CONNECTION_REFUSE_NOT_AUTHORIZED,
                        ]
                        .contains(&e.connect_return_code()) =>
                {
                    MqttEvent::Refused
                }
                // Longer than the buffer: it would come in pieces.
                EventPayload::Received { details, topic, .. } if details != Details::Complete => {
                    if let Some(t) = topic {
                        warn!("ignoring a message on {t}: too long");
                    }
                    return;
                }
                EventPayload::Received { topic: Some(topic), data, .. } => {
                    if !topic.starts_with(&prefix) && topic != "homeassistant/status" {
                        return;
                    }
                    MqttEvent::Message { topic: topic.to_string(), payload: String::from_utf8_lossy(data).into_owned() }
                }
                _ => return,
            };
            let _ = tx.send(Event::Mqtt(conn, e));
        },
    )?)
}

fn main() -> Result<()> {
    #[cfg(feature = "run_once")]
    let run_once = run_once::RunOnce::arm();
    sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();
    info!("aircon firmware {VERSION}");
    #[cfg(feature = "run_once")]
    run_once.start();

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

    let built_in = NetSettings {
        wifi_ssid: secrets::WIFI_SSID.into(),
        wifi_password: secrets::WIFI_PASSWORD.into(),
        mqtt_host: secrets::MQTT_HOST.into(),
        mqtt_port: secrets::MQTT_PORT,
        mqtt_user: secrets::MQTT_USER.into(),
        mqtt_password: secrets::MQTT_PASSWORD.into(),
    };
    let (net, net_source) = net::at_boot(store.load_net(), built_in);
    info!("network settings: {net_source:?}, {net:?}");

    let peripherals = Peripherals::take()?;
    let sysloop = EspSystemEventLoop::take()?;
    let mut wifi = EspWifi::wrap_all(
        WifiDriver::new(peripherals.modem, sysloop.clone(), Some(nvs))?,
        EspNetif::new(NetifStack::Sta)?,
        EspNetif::new_with_conf(&hotspot_netif())?,
    )?;
    unsafe {
        // The driver mustn't save settings of its own: `store` does, once they've worked.
        sys::esp!(sys::esp_wifi_set_storage(sys::wifi_storage_t_WIFI_STORAGE_RAM))?;
        sys::esp!(sys::esp_event_handler_register(
            sys::WIFI_EVENT,
            sys::wifi_event_t_WIFI_EVENT_STA_DISCONNECTED as i32,
            Some(on_wifi_disconnected),
            std::ptr::null_mut(),
        ))?;
    }
    // Settings that don't work mustn't end the program: the Kindle still controls the aircon.
    let mut wifi_applied = false;
    if net.configured() {
        match start_wifi(&mut wifi, &net) {
            Ok(()) => wifi_applied = true,
            Err(e) => warn!("Wi-Fi: {e:#}"), // `apply_wifi` tries again
        }
    } else {
        warn!("no network settings: Wi-Fi stays off");
    }
    let sntp = EspSntp::new_default()?;
    std::mem::forget(sntp); // runs for good

    let ha = ha_rest::start(tx.clone())?;

    let mut app = App {
        ctl,
        store,
        hw: shared,
        wifi,
        mqtt: None,
        mqtt_conn: 0,
        mqtt_closing: false,
        last_mqtt_try: 0,
        wifi_applied,
        wifi_left: true,
        login_refused: false,
        events: tx.clone(),
        net,
        net_source,
        trial: None,
        find_id: 0,
        finding: false,
        setup: None,
        setup_id: 0,
        #[cfg(feature = "settings_test")]
        test_report: None,
        ha,
        node_id,
        mqtt_up: false,
        marked_good: false,
        #[cfg(feature = "run_once")]
        run_once,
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
        weather_msg: None,
        history_msgs: BTreeMap::new(),
        weather_due: 0,
        weather_by_mqtt: false,
        history_due: true,
        restart_reason,
        vres_at_boot,
        boot_wifi_wait,
        last_sec: 0,
        last_aux: now_ms(),
        last_rssi: 0,
        last_uptime: now_ms(),
    };
    app.connect_mqtt();
    app.run(rx)
}
