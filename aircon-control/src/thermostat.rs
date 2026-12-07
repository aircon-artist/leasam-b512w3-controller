//! Thermostat decisions.
//!
//! The thermostat only ever switches the whole unit off ("idle") and back on. Power, mode
//! and fan keep the values the user chose. In Auto it also picks the direction (heat or
//! cool).

use aircon_link::{Direction, Mode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Power off.
    Off,
    /// Thermostat off: runs whatever the temperature.
    Continuous,
    /// The thermostat has nothing to do in fan-only mode.
    FanOnly,
    Running,
    /// At the set point, but held on until the minimum run time is up.
    MinRun,
    /// Idle.
    AtSetPoint,
    /// Idle: Auto, within the deadband.
    NearSetPoint,
    /// Idle.
    NoTemperature,
    /// Idle.
    NoRooms,
    /// Idle: Auto with the thermostat off (continuous).
    AutoNeedsThermostat,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Off => "Off",
            Status::Continuous => "Continuous",
            Status::FanOnly => "Fan only",
            Status::Running => "Running",
            Status::MinRun => "Running: minimum run time",
            Status::AtSetPoint => "Idle: at set point",
            Status::NearSetPoint => "Idle: near set point",
            Status::NoTemperature => "Idle: no temperature",
            Status::NoRooms => "Idle: no rooms configured",
            Status::AutoNeedsThermostat => "Idle: Auto needs the thermostat",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Inputs {
    /// The Power switch.
    pub power: bool,
    /// The Thermostat switch (off = continuous).
    pub thermostat: bool,
    pub mode: Mode,
    /// At least one room is configured.
    pub any_rooms: bool,
    /// The temperature to go by, if there's a usable one.
    pub actual: Option<f32>,
    pub setpoint: f32,
    pub hysteresis: f32,
    /// Auto heats to set point - deadband and cools to set point + deadband.
    pub deadband: f32,
    /// The compressor started less than the minimum run time ago.
    pub min_run_held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outcome {
    pub idle: bool,
    pub status: Status,
    /// Auto's direction, to pass back in next time.
    pub dir: Option<Direction>,
}

/// Auto's direction. It starts on the side of the set point the temperature is on, and
/// switches only once the temperature is past the other side's resume point (set point ∓
/// deadband ∓ hysteresis), so it can't flip back and forth near the set point.
fn auto_direction(dir: Option<Direction>, i: &Inputs) -> Option<Direction> {
    let Some(actual) = i.actual else { return dir };
    let margin = i.deadband + i.hysteresis;
    match dir {
        None => Some(if actual > i.setpoint { Direction::Cool } else { Direction::Heat }),
        Some(Direction::Heat) if actual >= i.setpoint + margin => Some(Direction::Cool),
        Some(Direction::Cool) if actual <= i.setpoint - margin => Some(Direction::Heat),
        d => d,
    }
}

/// One step of the thermostat. `idle` is the previous decision: between the set point and
/// set point ± hysteresis the unit keeps doing what it was doing. `dir` is the previous
/// direction in Auto.
pub fn step(mut idle: bool, i: &Inputs, mut dir: Option<Direction>) -> Outcome {
    if !i.power {
        return Outcome { idle: false, status: Status::Off, dir: None };
    }
    if i.mode != Mode::Auto {
        dir = None;
    }
    if i.mode == Mode::Auto && !i.thermostat {
        return Outcome { idle: true, status: Status::AutoNeedsThermostat, dir };
    }
    if !i.thermostat {
        return Outcome { idle: false, status: Status::Continuous, dir };
    }
    if i.mode == Mode::FanOnly {
        return Outcome { idle: false, status: Status::FanOnly, dir };
    }

    let mut heating = i.mode == Mode::Heat;
    let mut target = i.setpoint;
    let mut idle_why = Status::AtSetPoint;
    if i.mode == Mode::Auto {
        let next = auto_direction(dir, i);
        if next != dir && dir.is_some() {
            idle = true; // the new direction decides afresh
        }
        dir = next;
        heating = dir == Some(Direction::Heat);
        target = if heating { i.setpoint - i.deadband } else { i.setpoint + i.deadband };
        idle_why = Status::NearSetPoint;
    }

    let (want_idle, why) = if !i.any_rooms {
        (true, Status::NoRooms)
    } else if let Some(actual) = i.actual {
        let reached = if heating { actual >= target } else { actual <= target };
        let resume = if heating { actual <= target - i.hysteresis } else { actual >= target + i.hysteresis };
        (if idle { !resume } else { reached }, idle_why)
    } else {
        (true, Status::NoTemperature)
    };

    if !want_idle {
        return Outcome { idle: false, status: Status::Running, dir };
    }
    if !idle && i.min_run_held {
        return Outcome { idle: false, status: Status::MinRun, dir };
    }
    Outcome { idle: true, status: why, dir }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(mode: Mode, actual: Option<f32>) -> Inputs {
        Inputs {
            power: true,
            thermostat: true,
            mode,
            any_rooms: true,
            actual,
            setpoint: 22.0,
            hysteresis: 0.5,
            deadband: 1.0,
            min_run_held: false,
        }
    }

    #[test]
    fn cooling_idles_at_the_set_point_and_resumes_past_the_hysteresis() {
        let mut idle = false;
        for (t, want_idle) in [(23.0, false), (22.0, true), (22.3, true), (22.5, false), (22.1, false), (21.9, true)] {
            let o = step(idle, &inputs(Mode::Cool, Some(t)), None);
            assert_eq!(o.idle, want_idle, "at {t}");
            idle = o.idle;
        }
    }

    #[test]
    fn heating_mirrors_cooling() {
        let o = step(false, &inputs(Mode::Heat, Some(22.0)), None);
        assert!(o.idle);
        assert_eq!(o.status, Status::AtSetPoint);
        assert!(step(true, &inputs(Mode::Heat, Some(21.6)), None).idle);
        assert!(!step(true, &inputs(Mode::Heat, Some(21.5)), None).idle);
    }

    #[test]
    fn minimum_run_time_holds_the_unit_on() {
        let i = Inputs { min_run_held: true, ..inputs(Mode::Cool, Some(21.0)) };
        let o = step(false, &i, None);
        assert_eq!((o.idle, o.status), (false, Status::MinRun));
        // Already idle: the minimum run time doesn't restart it.
        assert!(step(true, &i, None).idle);
    }

    #[test]
    fn auto_picks_a_side_and_only_switches_past_the_other_resume_point() {
        // 22 ± 1 deadband; switching needs 22 ± 1.5 (deadband + hysteresis).
        let o = step(false, &inputs(Mode::Auto, Some(24.0)), None);
        assert_eq!((o.dir, o.idle, o.status), (Some(Direction::Cool), false, Status::Running));
        let o = step(false, &inputs(Mode::Auto, Some(22.9)), o.dir);
        assert_eq!((o.dir, o.idle, o.status), (Some(Direction::Cool), true, Status::NearSetPoint));
        let o = step(o.idle, &inputs(Mode::Auto, Some(20.6)), o.dir);
        assert_eq!(o.dir, Some(Direction::Cool), "not past 20.5 yet");
        let o = step(o.idle, &inputs(Mode::Auto, Some(20.5)), o.dir);
        assert_eq!((o.dir, o.idle), (Some(Direction::Heat), false), "heats towards 21");
    }

    #[test]
    fn idle_reasons() {
        assert_eq!(step(false, &inputs(Mode::Cool, None), None).status, Status::NoTemperature);
        let no_rooms = Inputs { any_rooms: false, ..inputs(Mode::Cool, Some(25.0)) };
        assert_eq!(step(false, &no_rooms, None).status, Status::NoRooms);
        let auto_cont = Inputs { thermostat: false, ..inputs(Mode::Auto, Some(25.0)) };
        assert_eq!(step(false, &auto_cont, None), Outcome { idle: true, status: Status::AutoNeedsThermostat, dir: None });
        let cont = Inputs { thermostat: false, ..inputs(Mode::Cool, Some(10.0)) };
        assert_eq!(step(true, &cont, None).status, Status::Continuous);
        let off = Inputs { power: false, ..inputs(Mode::Cool, Some(10.0)) };
        assert_eq!(step(true, &off, Some(Direction::Heat)), Outcome { idle: false, status: Status::Off, dir: None });
        assert_eq!(step(false, &inputs(Mode::FanOnly, None), None).status, Status::FanOnly);
    }
}
