//! When the hotspot power test (the firmware's `hotspot_test` build) may start, and when it
//! must stop. The board runs from a weak supply shared with the Kindle, so the hotspot goes
//! off long before anything else would: the Kindle's output is shed at 13 V, and the board
//! itself loses power at 9.9 V.

/// How long a test may last. Anything else is refused.
pub const LENGTHS_S: [u64; 3] = [10, 60, 600];
/// VRES with the hotspot off, for this long first, to compare with.
pub const BASELINE_MS: u64 = 5_000;
/// Don't start below this. It's normally 17 to 18 V with the aircon off.
pub const START_MIN_V: f32 = 16.0;
/// Stop below this...
pub const STOP_V: f32 = 14.5;
/// ...after this long.
pub const STOP_MS: u64 = 20;
/// Left over at the end, before the firmware's countdown restarts it.
pub const SPARE_MS: u64 = 30_000;

/// Checks a request (`payload` is the length in seconds) and returns the length in ms.
/// `left_ms` is the time until the countdown ends.
pub fn check(payload: &str, armed: bool, running: bool, aircon_on: bool, vres: f32, left_ms: u64) -> Result<u64, &'static str> {
    let secs: u64 = payload.trim().parse().map_err(|_| "not a number of seconds")?;
    if !LENGTHS_S.contains(&secs) {
        return Err("only 10, 60 or 600 seconds");
    }
    if !armed {
        return Err("the safeguard isn't armed");
    }
    if running {
        return Err("already running");
    }
    if aircon_on {
        return Err("the aircon is on");
    }
    if vres.is_nan() || vres < START_MIN_V {
        return Err("the supply is too low");
    }
    if BASELINE_MS + secs * 1000 + SPARE_MS > left_ms {
        return Err("not enough time left before the restart");
    }
    Ok(secs * 1000)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stop {
    Finished,
    SupplyLow,
    AirconOn,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Nothing,
    /// Turn the hotspot on now, then call `started`.
    TurnOn,
    /// Turn it off, if it's on. The run is over.
    TurnOff(Stop),
}

/// VRES over some time: the mean and the lowest reading.
#[derive(Clone, Copy, Debug)]
pub struct Volts {
    sum: f64,
    n: u32,
    pub min: f32,
}

impl Default for Volts {
    fn default() -> Self {
        Self { sum: 0.0, n: 0, min: f32::INFINITY }
    }
}

impl Volts {
    fn add(&mut self, v: f32) {
        self.sum += f64::from(v);
        self.n += 1;
        self.min = self.min.min(v);
    }

    pub fn mean(&self) -> f32 {
        if self.n == 0 { f32::NAN } else { (self.sum / f64::from(self.n)) as f32 }
    }
}

/// One run: a baseline, then the hotspot. Call `step` every 10 ms.
pub struct Run {
    began: u64,
    length_ms: u64,
    on_at: Option<u64>,
    low_since: Option<u64>,
    pub before: Volts,
    pub during: Volts,
}

impl Run {
    pub fn new(now: u64, length_ms: u64) -> Self {
        Self { began: now, length_ms, on_at: None, low_since: None, before: Volts::default(), during: Volts::default() }
    }

    /// The hotspot has been turned on, or is about to be: its length counts from here.
    pub fn started(&mut self, now: u64) {
        self.on_at = Some(now);
    }

    /// Whether it was turned on.
    pub fn is_on(&self) -> bool {
        self.on_at.is_some()
    }

    pub fn on_for_ms(&self, now: u64) -> u64 {
        self.on_at.map_or(0, |t| now.saturating_sub(t))
    }

    pub fn step(&mut self, now: u64, vres: f32, aircon_on: bool) -> Step {
        if self.on_at.is_some() { &mut self.during } else { &mut self.before }.add(vres);
        if aircon_on {
            return Step::TurnOff(Stop::AirconOn);
        }
        if vres.is_nan() || vres < STOP_V {
            if now.saturating_sub(*self.low_since.get_or_insert(now)) >= STOP_MS {
                return Step::TurnOff(Stop::SupplyLow);
            }
        } else {
            self.low_since = None;
        }
        match self.on_at {
            // The supply may have sagged since `check`.
            None if now.saturating_sub(self.began) >= BASELINE_MS => {
                if vres >= START_MIN_V { Step::TurnOn } else { Step::TurnOff(Stop::SupplyLow) }
            }
            Some(t) if now.saturating_sub(t) >= self.length_ms => Step::TurnOff(Stop::Finished),
            _ => Step::Nothing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: u64 = 20 * 60_000;

    /// Runs until it stops, with VRES from `v(ms since the start, on)`. Returns when it was
    /// turned on, when it stopped, and why.
    fn run(length_ms: u64, v: impl Fn(u64, bool) -> f32) -> (Option<u64>, u64, Stop, Run) {
        let (t0, mut on) = (1_000, None);
        let mut r = Run::new(t0, length_ms);
        for ms in (0..LONG).step_by(10) {
            match r.step(t0 + ms, v(ms, on.is_some()), false) {
                Step::Nothing => {}
                Step::TurnOn => {
                    assert!(on.is_none(), "turned on twice");
                    r.started(t0 + ms);
                    on = Some(ms);
                }
                Step::TurnOff(why) => return (on, ms, why, r),
            }
        }
        panic!("never stopped");
    }

    #[test]
    fn a_good_supply_runs_the_whole_length() {
        for s in LENGTHS_S {
            let (on, off, why, r) = run(s * 1000, |_, on| if on { 16.5 } else { 17.5 });
            assert_eq!((on, off, why), (Some(BASELINE_MS), BASELINE_MS + s * 1000, Stop::Finished));
            assert!((r.before.mean() - 17.5).abs() < 0.01 && (r.during.mean() - 16.5).abs() < 0.01);
            assert_eq!((r.before.min, r.during.min), (17.5, 16.5));
        }
    }

    #[test]
    fn a_sagging_supply_stops_it_within_30_ms() {
        let (_, off, why, _) = run(600_000, |ms, _| if ms >= 9_000 { 14.4 } else { 17.0 });
        assert_eq!((off, why), (9_000 + STOP_MS, Stop::SupplyLow));
    }

    #[test]
    fn one_short_dip_doesnt_stop_it_but_a_low_baseline_does() {
        let (_, _, why, r) = run(10_000, |ms, _| if ms == 7_000 { 14.0 } else { 17.0 });
        assert_eq!((why, r.during.min), (Stop::Finished, 14.0));
        let (on, _, why, _) = run(10_000, |ms, _| if ms >= 1_000 { 14.0 } else { 17.0 });
        assert_eq!((on, why), (None, Stop::SupplyLow));
        // Nor does it turn on during a dip, or with little to spare.
        for v in [14.0, 15.9, f32::NAN] {
            let (on, off, why, _) = run(10_000, |ms, _| if ms == BASELINE_MS { v } else { 17.0 });
            assert_eq!((on, off, why), (None, BASELINE_MS, Stop::SupplyLow));
        }
    }

    #[test]
    fn a_broken_reading_counts_as_low() {
        let (_, _, why, _) = run(10_000, |ms, _| if ms >= 6_000 { f32::NAN } else { 17.0 });
        assert_eq!(why, Stop::SupplyLow);
        assert!(check("10", true, false, false, f32::NAN, LONG).is_err());
    }

    #[test]
    fn the_aircon_stops_it_at_once() {
        let mut r = Run::new(0, 10_000);
        assert_eq!(r.step(10, 17.0, true), Step::TurnOff(Stop::AirconOn));
    }

    #[test]
    fn requests_are_checked() {
        let ok = |p| check(p, true, false, false, 17.5, LONG);
        assert_eq!((ok("10"), ok(" 60 "), ok("600")), (Ok(10_000), Ok(60_000), Ok(600_000)));
        for p in ["", "0", "-10", "11", "6000", "ON", "18446744073709551615", "99999999999999999999"] {
            assert!(ok(p).is_err(), "{p}");
        }
        assert!(check("10", false, false, false, 17.5, LONG).is_err());
        assert!(check("10", true, true, false, 17.5, LONG).is_err());
        assert!(check("10", true, false, true, 17.5, LONG).is_err());
        assert!(check("10", true, false, false, 15.9, LONG).is_err());
        assert!(check("600", true, false, false, 17.5, 634_999).is_err());
        assert!(check("600", true, false, false, 17.5, 635_000).is_ok());
    }

    #[test]
    fn it_stops_well_before_the_kindle_is_cut_off() {
        assert!(STOP_V >= crate::tablet::TAB_SHED_V + 1.0 && STOP_MS < crate::tablet::TAB_SHED_MS);
    }
}
