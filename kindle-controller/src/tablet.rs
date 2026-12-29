//! The Kindle's own settings, which the aircon board holds (so Home Assistant can change
//! them) and sends over the link: Wi-Fi on or off, and the battery levels to charge between.
//! Also the status the Kindle reports back, and setting its clock from the board's.

use std::time::{Duration, Instant};

use aircon_link::{TabletSettings, TabletStatus};
use log::{info, warn};

use crate::{charge_guard, diagnostics, lipc, wifi};

// ---------- Wi-Fi ----------

/// With no link for this long, Wi-Fi goes on whatever the setting, so the Kindle can still
/// be reached over SSH (and updated) when the board or its USB cable is the problem.
pub const WIFI_FALLBACK_AFTER: Duration = Duration::from_secs(60);

/// Decides whether Wi-Fi should be on.
pub struct WifiControl {
    /// From the board. None until it has said.
    wanted: Option<bool>,
    link_down_since: Option<Instant>,
}

impl WifiControl {
    pub fn new(now: Instant) -> Self {
        Self { wanted: None, link_down_since: Some(now) }
    }

    pub fn set_wanted(&mut self, on: bool) {
        self.wanted = Some(on);
    }

    /// What Wi-Fi should be now, or None to leave it as it is.
    pub fn target(&mut self, link_up: bool, now: Instant) -> Option<bool> {
        if link_up {
            self.link_down_since = None;
            return self.wanted;
        }
        let since = *self.link_down_since.get_or_insert(now);
        (now.duration_since(since) >= WIFI_FALLBACK_AFTER).then_some(true)
    }
}

/// Whether Wi-Fi is enabled, according to the connection manager.
pub fn wifi_enabled() -> Option<bool> {
    lipc::get_int("com.lab126.cmd", "wirelessEnable").map(|v| v != 0)
}

pub fn set_wifi(on: bool) -> bool {
    info!("turning Wi-Fi {}", if on { "on" } else { "off" });
    lipc::set("com.lab126.cmd", "wirelessEnable", if on { "1" } else { "0" })
}

// ---------- charging ----------

/// Keeps the battery between the board's thresholds: charging pauses at `charge_stop` and
/// resumes at `charge_start`. The 5 V supply stays on throughout (it carries the USB link);
/// the Kindle's charger is told to stop charging instead (BD71827 CHG_SET1 bit 0).
#[derive(Default)]
pub struct ChargePause {
    paused: bool,
}

impl ChargePause {
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// The decision, with hysteresis: in between the thresholds it stays as it was.
    pub fn decide(&mut self, battery: Option<u8>, s: &TabletSettings) -> bool {
        match battery {
            Some(b) if b >= s.charge_stop => self.paused = true,
            Some(b) if b <= s.charge_start => self.paused = false,
            None => self.paused = false, // can't tell: charge
            _ => {}
        }
        self.paused
    }

    /// Decides and makes the charger match (again, in case the driver changed it). Call
    /// about once a minute.
    pub fn apply(&mut self, battery: Option<u8>, s: &TabletSettings) {
        let was = self.paused;
        let paused = self.decide(battery, s);
        if paused != was {
            info!("battery {}%: {} charging", battery.unwrap_or(0), if paused { "pausing" } else { "resuming" });
        }
        if let Err(e) = charge_guard::set_charging_enabled(!paused) {
            warn!("couldn't {} charging: {e}", if paused { "pause" } else { "resume" });
        }
    }

    /// Charging back on, e.g. when the controller exits.
    pub fn release(&mut self) {
        if self.paused {
            self.paused = false;
            let _ = charge_guard::set_charging_enabled(true);
        }
    }
}

impl Drop for ChargePause {
    fn drop(&mut self) {
        self.release();
    }
}

// ---------- status ----------

pub fn status(charge_paused: bool) -> TabletStatus {
    let d = diagnostics::collect();
    let on = wifi_enabled().unwrap_or(false);
    TabletStatus {
        battery: d.battery_percent,
        charging: d.charging_status,
        current: d.battery_current_ma,
        battery_temp: d.battery_temp_c,
        uptime: d.uptime_secs,
        wifi: on,
        rssi: d.wifi_dbm.filter(|_| on),
        ip: wifi::address(wifi::INTERFACE).map(|a| a.to_string()),
        charge_paused,
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

// ---------- clock ----------

/// Off by more than this, the clock is set from the board's.
const CLOCK_TOLERANCE_SECS: i64 = 30;

/// Sets the system clock from the board's (which has it from SNTP), since with Wi-Fi off
/// the Kindle has nothing else to keep it right.
pub fn sync_clock(board_time: i64) {
    let now = crate::clock::now() as i64;
    if (now - board_time).abs() <= CLOCK_TOLERANCE_SECS {
        return;
    }
    info!("clock off by {} s: setting it from the aircon board", now - board_time);
    #[cfg(target_os = "linux")]
    {
        #[allow(deprecated)] // 32-bit time_t on this musl target; fine until 2038
        let ts = libc::timespec { tv_sec: board_time as libc::time_t, tv_nsec: 0 };
        // SAFETY: a valid timespec; needs root, which the controller has.
        if unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &ts) } != 0 {
            warn!("setting the clock failed: {}", std::io::Error::last_os_error());
            return;
        }
        // Keep it over a reboot.
        lipc::run("hwclock", &["-u", "-w"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_follows_the_board_and_falls_back_to_on() {
        let t0 = Instant::now();
        let mut w = WifiControl::new(t0);
        // Before the board has said anything: left alone until the fallback.
        assert_eq!(w.target(false, t0 + Duration::from_secs(59)), None);
        assert_eq!(w.target(false, t0 + WIFI_FALLBACK_AFTER), Some(true));
        // Link up, but no setting yet: left alone.
        assert_eq!(w.target(true, t0 + Duration::from_secs(61)), None);
        w.set_wanted(false);
        assert_eq!(w.target(true, t0 + Duration::from_secs(62)), Some(false));
        // A short dropout keeps it off; a long one turns it on.
        let t1 = t0 + Duration::from_secs(100);
        assert_eq!(w.target(false, t1), None);
        assert_eq!(w.target(false, t1 + Duration::from_secs(30)), None);
        assert_eq!(w.target(false, t1 + WIFI_FALLBACK_AFTER), Some(true));
        // Back: the setting again.
        assert_eq!(w.target(true, t1 + Duration::from_secs(200)), Some(false));
    }

    #[test]
    fn charging_pauses_between_the_thresholds() {
        let s = TabletSettings { wifi: false, charge_start: 40, charge_stop: 75 };
        let mut c = ChargePause::default();
        assert!(!c.decide(Some(50), &s)); // starts charging
        assert!(c.decide(Some(75), &s));
        assert!(c.decide(Some(60), &s)); // still paused on the way down
        assert!(!c.decide(Some(40), &s));
        assert!(!c.decide(Some(60), &s)); // still charging on the way up
        assert!(!c.decide(None, &s));
    }
}
