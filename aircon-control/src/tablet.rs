//! The tablet's 5 V output (the TPS2553 switch feeding the Kindle's USB port): load
//! shedding, fault detection, and power-cycling the Kindle when its USB link won't come up.
//!
//! The output also carries the USB link, so it stays on whenever the power allows. The
//! Kindle pauses its own charging between thresholds instead of the output being switched.

pub const TAB_ON_MIN_V: f32 = 14.0;
/// VRES must be at least `TAB_ON_MIN_V` continuously for this long before switching on.
pub const TAB_ON_SETTLE_MS: u64 = 10_000;
/// VRES below this switches the output off, to protect the ESP32...
pub const TAB_SHED_V: f32 = 13.0;
/// ...after this long. Short, because v2's 880 µF reservoir sags fast; the firmware runs
/// `update` from its 10 ms sampler so nothing can delay it.
pub const TAB_SHED_MS: u64 = 75;
/// The output below this while on means a short or overload (it sits at ~5 V otherwise,
/// and only sags briefly while the TPS2553 limits a booting Kindle).
pub const TAB_FAULT_V: f32 = 2.0;
pub const TAB_FAULT_MS: u64 = 2000;
/// Wait after a shed or a fault before trying again.
pub const TAB_RETRY_MS: u64 = 60_000;
/// Let Wi-Fi connect first after boot.
pub const TAB_BOOT_DELAY_MS: u64 = 30_000;
/// How long a power cycle keeps the output off.
pub const POWER_CYCLE_MS: u64 = 500;

pub struct TabletOutput {
    /// Home Assistant's "Tablet output" switch. Not saved: on after every boot.
    pub wanted: bool,
    on: bool,
    off_until: u64,
    vres_ok_since: Option<u64>,
    vres_low_since: Option<u64>,
    vtab_low_since: Option<u64>,
    cycle_until: Option<u64>,
    pub sheds: u32,
    pub faults: u32,
    pub cycles: u32,
    pub status: &'static str,
}

impl Default for TabletOutput {
    fn default() -> Self {
        Self {
            wanted: true,
            on: false,
            off_until: 0,
            vres_ok_since: None,
            vres_low_since: None,
            vtab_low_since: None,
            cycle_until: None,
            sheds: 0,
            faults: 0,
            cycles: 0,
            status: "Waiting: boot",
        }
    }
}

impl TabletOutput {
    pub fn is_on(&self) -> bool {
        self.on
    }

    fn set(&mut self, on: bool) {
        self.on = on;
        self.vres_low_since = None;
        self.vtab_low_since = None;
    }

    /// Home Assistant's switch. Switching on also ends a retry wait.
    pub fn set_wanted(&mut self, wanted: bool, now: u64) {
        self.wanted = wanted;
        if wanted {
            self.off_until = now;
        }
    }

    /// Switches the output off for `POWER_CYCLE_MS`, so the Kindle sees a fresh plug-in.
    pub fn power_cycle(&mut self, now: u64) {
        if self.on {
            self.set(false);
            self.cycles += 1;
            self.cycle_until = Some(now + POWER_CYCLE_MS);
        }
    }

    /// Call often (every 10 ms or so) with the latest readings. Returns whether the output
    /// should be on.
    pub fn update(&mut self, now: u64, vres: f32, vtab: f32) -> bool {
        if !self.wanted {
            if self.on {
                self.set(false);
            }
            self.cycle_until = None;
            self.status = "Disabled";
            return false;
        }

        if let Some(until) = self.cycle_until {
            if now < until {
                self.status = "Power-cycling";
                return false;
            }
            self.cycle_until = None;
            if vres >= TAB_SHED_V {
                self.set(true);
                self.status = "On";
                return true;
            }
        }

        if self.on {
            // Load shedding: the ESP32 always has priority over the tablet.
            if vres < TAB_SHED_V {
                let since = *self.vres_low_since.get_or_insert(now);
                if now - since >= TAB_SHED_MS {
                    self.set(false);
                    self.sheds += 1;
                    self.off_until = now + TAB_RETRY_MS;
                    self.status = "Shed: VRES low";
                    return false;
                }
            } else {
                self.vres_low_since = None;
            }
            // Short or overload on the cable.
            if vtab < TAB_FAULT_V {
                let since = *self.vtab_low_since.get_or_insert(now);
                if now - since >= TAB_FAULT_MS {
                    self.set(false);
                    self.faults += 1;
                    self.off_until = now + TAB_RETRY_MS;
                    self.status = "Fault: output low (short or overload?)";
                    return false;
                }
            } else {
                self.vtab_low_since = None;
            }
            self.status = "On";
            return true;
        }

        // Off: decide whether to switch on.
        if now < TAB_BOOT_DELAY_MS {
            self.status = "Waiting: boot";
            return false;
        }
        if now < self.off_until {
            return false; // keep the shed / fault message
        }
        if vres >= TAB_ON_MIN_V {
            let since = *self.vres_ok_since.get_or_insert(now);
            if now - since >= TAB_ON_SETTLE_MS {
                self.set(true);
                self.vres_ok_since = None;
                self.status = "On";
                return true;
            }
            self.status = "Waiting: VRES settling";
        } else {
            self.vres_ok_since = None;
            self.status = "Waiting: VRES too low";
        }
        false
    }
}

/// Power-cycles the Kindle if its USB link doesn't come up while it's powered: the first
/// time after 30 s, then backing off to every 10 minutes. Covers a Kindle that enumerated
/// before the ESP32's USB host was ready, or a gadget that got stuck.
pub struct LinkWatchdog {
    powered_since: Option<u64>,
    wait_ms: u64,
}

pub const LINK_FIRST_WAIT_MS: u64 = 30_000;
pub const LINK_MAX_WAIT_MS: u64 = 10 * 60_000;

impl Default for LinkWatchdog {
    fn default() -> Self {
        Self { powered_since: None, wait_ms: LINK_FIRST_WAIT_MS }
    }
}

impl LinkWatchdog {
    /// Returns true when the output should be power-cycled now.
    pub fn check(&mut self, now: u64, output_on: bool, link_up: bool) -> bool {
        if link_up {
            *self = Self::default();
            return false;
        }
        if !output_on {
            self.powered_since = None;
            return false;
        }
        let since = *self.powered_since.get_or_insert(now);
        if now - since < self.wait_ms {
            return false;
        }
        self.powered_since = None;
        self.wait_ms = (self.wait_ms * 2).min(LINK_MAX_WAIT_MS);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(t: &mut TabletOutput, from: u64, to: u64, vres: f32, vtab: f32) -> bool {
        let mut on = false;
        let mut now = from;
        while now <= to {
            on = t.update(now, vres, vtab);
            now += 10;
        }
        on
    }

    #[test]
    fn switches_on_after_boot_once_vres_has_settled() {
        let mut t = TabletOutput::default();
        assert!(!run(&mut t, 0, TAB_BOOT_DELAY_MS - 10, 16.0, 0.0));
        assert!(!run(&mut t, TAB_BOOT_DELAY_MS, TAB_BOOT_DELAY_MS + TAB_ON_SETTLE_MS - 20, 16.0, 0.0));
        assert!(t.update(TAB_BOOT_DELAY_MS + TAB_ON_SETTLE_MS, 16.0, 5.0));
        assert_eq!(t.status, "On");
    }

    #[test]
    fn sheds_on_low_vres_and_retries_later() {
        let mut t = TabletOutput::default();
        let on_at = TAB_BOOT_DELAY_MS + TAB_ON_SETTLE_MS;
        run(&mut t, TAB_BOOT_DELAY_MS, on_at, 16.0, 5.0);
        assert!(t.is_on());
        assert!(!run(&mut t, on_at + 10, on_at + 20 + TAB_SHED_MS, 12.0, 5.0));
        assert_eq!((t.sheds, t.status), (1, "Shed: VRES low"));
        assert!(!run(&mut t, on_at + 1000, on_at + TAB_RETRY_MS, 16.0, 5.0));
    }

    #[test]
    fn a_collapsed_output_is_a_fault() {
        let mut t = TabletOutput::default();
        let on_at = TAB_BOOT_DELAY_MS + TAB_ON_SETTLE_MS;
        run(&mut t, TAB_BOOT_DELAY_MS, on_at, 16.0, 5.0);
        // A brief sag (a booting Kindle being limited) is fine.
        run(&mut t, on_at, on_at + 1000, 16.0, 0.5);
        assert!(run(&mut t, on_at + 1010, on_at + 1100, 16.0, 5.0));
        assert!(!run(&mut t, on_at + 2000, on_at + 2000 + TAB_FAULT_MS, 16.0, 0.5));
        assert_eq!(t.faults, 1);
    }

    #[test]
    fn power_cycle_turns_it_off_briefly() {
        let mut t = TabletOutput::default();
        let on_at = TAB_BOOT_DELAY_MS + TAB_ON_SETTLE_MS;
        run(&mut t, TAB_BOOT_DELAY_MS, on_at, 16.0, 5.0);
        t.power_cycle(on_at + 100);
        assert!(!t.update(on_at + 200, 16.0, 0.0));
        assert!(t.update(on_at + 100 + POWER_CYCLE_MS, 16.0, 0.0));
        assert_eq!(t.cycles, 1);
    }

    #[test]
    fn disabled_from_ha() {
        let mut t = TabletOutput::default();
        run(&mut t, TAB_BOOT_DELAY_MS, TAB_BOOT_DELAY_MS + TAB_ON_SETTLE_MS, 16.0, 5.0);
        t.set_wanted(false, 50_000);
        assert!(!t.update(50_000, 16.0, 5.0));
        assert_eq!(t.status, "Disabled");
    }

    #[test]
    fn link_watchdog_backs_off() {
        let mut w = LinkWatchdog::default();
        assert!(!w.check(0, true, false));
        assert!(!w.check(LINK_FIRST_WAIT_MS - 1, true, false));
        assert!(w.check(LINK_FIRST_WAIT_MS, true, false));
        let t = LINK_FIRST_WAIT_MS + 1;
        assert!(!w.check(t, true, false));
        assert!(!w.check(t + 2 * LINK_FIRST_WAIT_MS - 1, true, false));
        assert!(w.check(t + 2 * LINK_FIRST_WAIT_MS, true, false));
        // Link up resets it; power off pauses it.
        assert!(!w.check(t + 10 * LINK_MAX_WAIT_MS, true, true));
        assert!(!w.check(t + 11 * LINK_MAX_WAIT_MS, false, false));
        assert_eq!(w.wait_ms, LINK_FIRST_WAIT_MS);
    }
}
