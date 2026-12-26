//! Test builds only (`--features hotspot_test`): measures what a Wi-Fi hotspot does to the
//! supply while the board stays on its usual network. It only starts from MQTT:
//! `<base>/hotspot_test/set` with a length in seconds. Results go to `<base>/hotspot_test`.
//! The rules for starting and stopping are in `aircon_control::hotspot_test`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use aircon_control::hotspot_test::{Run, Step, Stop, Volts};
use anyhow::{Context, Result};
use esp_idf_svc::hal::task::thread::ThreadSpawnConfiguration;
use esp_idf_svc::sys::{self, esp};
use log::{error, info, warn};

use crate::hw::Shared;
use crate::{Event, WIFI_TX_POWER, now_ms};

const SSID: &str = "Aircon power test";

/// From the start of the baseline until the hotspot is off again.
pub static RUNNING: AtomicBool = AtomicBool::new(false);
/// Kept up to date by the control loop: a run stops when the aircon turns on.
pub static AIRCON_ON: AtomicBool = AtomicBool::new(false);

/// Starts a run on a thread of its own, so a busy control loop can't delay the cut-off.
pub fn start(length_ms: u64, hw: Arc<Shared>, events: Sender<Event>) -> Result<()> {
    RUNNING.store(true, Ordering::SeqCst);
    let r = spawn(move || {
        run(length_ms, &hw, &events);
        RUNNING.store(false, Ordering::SeqCst);
    });
    if r.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
    r
}

fn spawn(f: impl FnOnce() + Send + 'static) -> Result<()> {
    // Just below the sampler, whose VRES readings it uses.
    ThreadSpawnConfiguration { name: Some(c"hotspot"), priority: 14, stack_size: 8192, ..Default::default() }.set()?;
    let r = std::thread::Builder::new().stack_size(8192).spawn(f);
    // Too late to fail: the thread may be running.
    let _ = ThreadSpawnConfiguration::default().set();
    r.context("spawning a thread")?;
    Ok(())
}

fn run(length_ms: u64, hw: &Shared, events: &Sender<Event>) {
    let report = |s: String| {
        info!("hotspot test: {s}");
        let _ = events.send(Event::HotspotTest(s));
    };
    report(format!("baseline, then on for {} s", length_ms / 1000));
    let mut run = Run::new(now_ms(), length_ms);
    let mut next_report = 0;
    let why = loop {
        std::thread::sleep(Duration::from_millis(10));
        let now = now_ms();
        match run.step(now, hw.vres(), AIRCON_ON.load(Ordering::Relaxed)) {
            Step::Nothing => {}
            Step::TurnOn => {
                let password = password();
                // Before turning it on, so the cut-off covers the start too.
                run.started(now);
                if let Err(e) = turn_on(&password) {
                    turn_off();
                    report(format!("couldn't turn on: {e}"));
                    return;
                }
                report(format!("on: ssid=\"{SSID}\" password={password} took={}ms", now_ms() - now));
                next_report = now + 1000;
            }
            Step::TurnOff(why) => break why,
        }
        if next_report != 0 && now >= next_report {
            next_report = now + 1000;
            report(format!("t={} {} phones={}", run.on_for_ms(now) / 1000, volts("during", &run.during), phones()));
        }
    };
    let t0 = now_ms();
    let on_for = run.on_for_ms(t0);
    if run.is_on() {
        turn_off();
    }
    let why = match why {
        Stop::Finished => "finished",
        Stop::SupplyLow => "STOPPED: supply low",
        Stop::AirconOn => "STOPPED: aircon turned on",
    };
    if !run.is_on() {
        report(format!("{why}: never turned on, {}", volts("before", &run.before)));
        return;
    }
    report(format!(
        "{why}: on for {:.1}s {} {} off_took={}ms",
        on_for as f32 / 1000.0,
        volts("before", &run.before),
        volts("during", &run.during),
        now_ms() - t0
    ));
}

fn volts(name: &str, v: &Volts) -> String {
    format!("{name}={:.2}V {name}_min={:.2}V", v.mean(), v.min)
}

/// Adds the hotspot to the running station. Raw calls: the wrapper's `set_configuration`
/// would also set the station up again and drop the connection.
fn turn_on(password: &str) -> Result<(), sys::EspError> {
    let mut ap = sys::wifi_ap_config_t {
        ssid_len: SSID.len() as u8,
        authmode: sys::wifi_auth_mode_t_WIFI_AUTH_WPA2_PSK,
        max_connection: 2,
        beacon_interval: 100,
        ..Default::default()
    };
    ap.ssid[..SSID.len()].copy_from_slice(SSID.as_bytes());
    ap.password[..password.len()].copy_from_slice(password.as_bytes());
    let mut conf = sys::wifi_config_t { ap };
    unsafe {
        // Nothing of this test may be saved: the other firmware would find it.
        esp!(sys::esp_wifi_set_storage(sys::wifi_storage_t_WIFI_STORAGE_RAM))?;
        esp!(sys::esp_wifi_set_mode(sys::wifi_mode_t_WIFI_MODE_APSTA))?;
        esp!(sys::esp_wifi_set_config(sys::wifi_interface_t_WIFI_IF_AP, &mut conf))?;
        esp!(sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER))
    }
}

fn turn_off() {
    let r = esp!(unsafe { sys::esp_wifi_set_mode(sys::wifi_mode_t_WIFI_MODE_STA) });
    if let Err(e) = r {
        // A restart always turns it off, and boots the other firmware.
        error!("hotspot test: couldn't turn off, restarting: {e}");
        unsafe { sys::esp_restart() };
    }
    if let Err(e) = esp!(unsafe { sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER) }) {
        warn!("hotspot test: TX power: {e}");
    }
}

fn phones() -> i32 {
    let mut l = sys::wifi_sta_list_t::default();
    match esp!(unsafe { sys::esp_wifi_ap_get_sta_list(&mut l) }) {
        Ok(()) => l.num,
        Err(_) => -1,
    }
}

/// 12 random characters, without look-alikes.
fn password() -> String {
    const CHARS: &[u8; 32] = b"abcdefghjkmnpqrstuvwxyz23456789z";
    (0..12).map(|_| CHARS[(unsafe { sys::esp_random() } % 32) as usize] as char).collect()
}
