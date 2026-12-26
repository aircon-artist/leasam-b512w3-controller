//! Setting up the board's Wi-Fi from a phone: when the hotspot may be on, and what the
//! Kindle shows meanwhile.

pub use aircon_link::SetupStage as Stage;

pub const SSID: &str = "Aircon setup";
/// The hotspot turns off this long after it was asked for.
pub const OPEN_MS: u64 = 10 * 60_000;
/// Once the settings work: long enough for the phone's page to say so.
pub const DONE_MS: u64 = 15_000;
/// The hotspot takes about 0.5 V off the supply, and cooling about 2 V. The board browns out
/// below 10 V, and the Kindle's power is cut at 13 V.
pub const START_MIN_V: f32 = 16.0;
pub const STOP_V: f32 = 14.5;
pub const STOP_MS: u64 = 20;

pub const AIRCON_ON: &str = "Turn the aircon off first";
pub const AIRCON_CAME_ON: &str = "Setup closed because the aircon was turned on";
pub const SUPPLY_LOW: &str = "Setup closed because the aircon's supply voltage got too low";
pub const TIMED_OUT: &str = "Setup closed after 10 minutes";
pub const CANCELLED: &str = "Setup cancelled";

/// Whether setup may start.
pub fn check(aircon_on: bool, vres: f32) -> Result<(), &'static str> {
    if aircon_on {
        Err(AIRCON_ON)
    } else if vres >= START_MIN_V {
        Ok(())
    } else {
        Err("The aircon's supply voltage is too low") // or it isn't a number
    }
}

/// Watches the supply while the hotspot is on. Feed it every sample.
#[derive(Default)]
pub struct SupplyGuard {
    low_since: Option<u64>,
}

impl SupplyGuard {
    /// Whether to turn the hotspot off now.
    pub fn low(&mut self, now: u64, vres: f32) -> bool {
        if vres >= STOP_V {
            self.low_since = None;
            return false;
        }
        now.saturating_sub(*self.low_since.get_or_insert(now)) >= STOP_MS
    }
}

/// One go at setup, from the tap on the Kindle until the hotspot is off again.
pub struct Session {
    began: u64,
    pub stage: Stage,
    pub network: String,
    pub message: Option<String>,
    /// The hotspot must go off, for this reason. Settings being tried carry on.
    closing: Option<&'static str>,
    done_at: Option<u64>,
}

impl Session {
    pub fn new(now: u64) -> Self {
        Self { began: now, stage: Stage::Starting, network: String::new(), message: None, closing: None, done_at: None }
    }

    /// The hotspot is on.
    pub fn opened(&mut self) {
        if self.stage == Stage::Starting {
            self.stage = Stage::Join;
        }
    }

    /// The hotspot must go off (or already has).
    pub fn close(&mut self, why: &'static str) {
        if self.closing.is_some() {
            return;
        }
        self.closing = Some(why);
        if !matches!(self.stage, Stage::Trying | Stage::Done) {
            self.stage = Stage::Closed;
            self.message = Some(why.into());
        }
    }

    /// Settings from the page are being tried.
    pub fn trying(&mut self, network: &str) {
        self.stage = Stage::Trying;
        self.network = network.into();
        self.message = None;
    }

    /// They worked, or why not.
    pub fn tried(&mut self, now: u64, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.stage = Stage::Done;
                self.done_at = Some(now);
            }
            Err(e) => {
                // Without the hotspot there's no way to try again.
                self.stage = if self.closing.is_some() { Stage::Closed } else { Stage::Join };
                self.message = Some(e);
            }
        }
    }

    /// Whether the hotspot should (still) be on.
    pub fn hotspot(&self) -> bool {
        self.closing.is_none()
    }

    /// Nothing left to do, or to wait for.
    pub fn over(&self) -> bool {
        self.closing.is_some() && matches!(self.stage, Stage::Done | Stage::Closed)
    }

    /// Call every second or so.
    pub fn step(&mut self, now: u64, phones: usize, aircon_on: bool) {
        if aircon_on {
            self.close(AIRCON_CAME_ON);
        }
        match self.stage {
            Stage::Done if self.done_at.is_some_and(|t| now.saturating_sub(t) >= DONE_MS) => self.close(TIMED_OUT),
            Stage::Join if phones > 0 => self.stage = Stage::Page,
            Stage::Page if phones == 0 => self.stage = Stage::Join,
            _ => {}
        }
        if !matches!(self.stage, Stage::Trying | Stage::Done) && now.saturating_sub(self.began) >= OPEN_MS {
            self.close(TIMED_OUT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open() -> Session {
        let mut s = Session::new(0);
        s.opened();
        s
    }

    #[test]
    fn only_starts_with_the_aircon_off_and_a_good_supply() {
        assert_eq!(check(false, 17.0), Ok(()));
        assert_eq!(check(true, 17.0), Err(AIRCON_ON));
        assert!(check(false, 15.9).is_err() && check(false, f32::NAN).is_err());
    }

    #[test]
    fn a_sagging_supply_is_noticed() {
        let mut g = SupplyGuard::default();
        assert!(!g.low(0, 17.0) && !g.low(10, 14.0) && !g.low(20, 14.6), "a short dip");
        assert!(!g.low(30, 14.0) && !g.low(40, f32::NAN) && g.low(50, 14.0));
    }

    #[test]
    fn a_good_run() {
        let mut s = open();
        s.step(1000, 0, false);
        assert_eq!(s.stage, Stage::Join);
        s.step(2000, 1, false);
        assert_eq!(s.stage, Stage::Page);
        s.trying("Home");
        s.step(3000, 0, false);
        assert_eq!((s.stage, s.network.as_str()), (Stage::Trying, "Home"));
        s.tried(4000, Ok(()));
        s.step(5000, 1, false);
        assert!(s.hotspot() && !s.over());
        s.step(4000 + DONE_MS, 1, false);
        assert!(!s.hotspot() && s.over());
        assert_eq!((s.stage, s.message), (Stage::Done, None));
    }

    #[test]
    fn a_failure_lets_them_try_again() {
        let mut s = open();
        s.trying("Home");
        s.tried(4000, Err("Couldn't join".into()));
        s.step(5000, 1, false);
        assert_eq!((s.stage, s.message.as_deref(), s.hotspot()), (Stage::Page, Some("Couldn't join"), true));
        s.trying("Home");
        assert_eq!(s.message, None);
    }

    #[test]
    fn it_times_out_but_not_while_trying() {
        let mut s = open();
        s.step(OPEN_MS - 1, 1, false);
        assert!(s.hotspot());
        s.trying("Home");
        s.step(OPEN_MS + 1, 1, false);
        assert!(s.hotspot());
        s.tried(OPEN_MS + 2, Err("no".into()));
        s.step(OPEN_MS + 3, 1, false);
        assert!(s.over() && s.stage == Stage::Closed);
        // Even if the hotspot never came up.
        let mut s = Session::new(0);
        s.step(OPEN_MS, 0, false);
        assert!(s.over());
    }

    #[test]
    fn the_aircon_comes_first() {
        let mut s = open();
        s.step(1000, 1, true);
        assert!(s.over());
        assert_eq!(s.message.as_deref(), Some(AIRCON_CAME_ON));
        // Settings already being tried carry on without the hotspot.
        for (r, stage) in [(Ok(()), Stage::Done), (Err("no".to_string()), Stage::Closed)] {
            let mut s = open();
            s.trying("Home");
            s.step(1000, 1, true);
            assert!(!s.hotspot() && !s.over());
            s.tried(2000, r);
            assert!(s.over() && s.stage == stage);
        }
    }
}
