//! Keeps the Kindle charging from the tablet board's current-limited USB port.
//!
//! The tablet board's USB output is a TPS2553 holding about 123 mA. The Kindle's charger
//! (ROHM BD71827) normally runs an adaptive input limit: it steps its input current up and
//! backs off if VBUS collapses. Against a hard current limit, VBUS drops sharply instead of
//! sagging, the adaptive limit falls to zero, and the charger suspends until it's replugged.
//! The battery then drains while the Kindle reports that it's charging.
//!
//! The fix is a fixed 100 mA input limit with the adaptive limit off, then a charger reset
//! (the same reset the Kindle's driver does after setting a limit). 100 mA stays under the
//! board's limit, so VBUS never collapses.
//!
//! This only acts when the charger has been seen suspended, with power present, on two
//! checks in a row (a minute apart), so a normal charger is never touched. The driver sets
//! its own limit again on every plug-in and the chip resets on reboot, so the fix is
//! re-applied whenever it's needed.
//!
//! With the adaptive limit off, the chip doesn't stop current flowing backwards: once the
//! cable is unplugged, the battery holds the Kindle's own USB port at about 3.8 V, so the
//! unplug is never detected and the Kindle keeps showing "charging" while it drains. So
//! while the fix is in place, a VBUS reading below 4.3 V means the cable has gone, and the
//! adaptive limit is turned back on. VBUS then falls away, and the driver sees the unplug
//! and sets its own limit again.
//!
//! While the controller has paused charging (see `tablet::ChargePause`), the charger is
//! suspended on purpose, so that alone doesn't mean it's stuck. But losing and regaining
//! power during a pause (the board sheds its output when the compressor starts) puts the
//! adaptive limit back, which then trips, and the Kindle runs from its battery until the
//! pause ends. So while paused, the sign is the battery draining with power present.
//!
//! The charger also gives up after 10 hours of charging: the driver sets its safety timer
//! (CHG_WDT_FST, 0x4A) to 600 minutes, and at the board's 100 mA that's not long enough to
//! fill the battery. It then stays in "battery error" until it's reset, which also starts
//! the timer again. So it's restarted, but never when it stopped because of temperature, and
//! only again after at least an hour's charging, so a battery it refuses to charge isn't
//! retried over and over.
//!
//! Register map: `include/linux/mfd/bd71827.h` and `drivers/power/bd71827-power.c` in the
//! Kindle (rex) kernel. Registers are read and written through the driver's own
//! `registers` sysfs file.

use log::{info, warn};

const REGISTERS: &str = "/sys/class/power_supply/bd71827_bat/registers";
const CAPACITY: &str = "/sys/class/power_supply/bd71827_bat/capacity";
const VBUS: &str = "/sys/class/power_supply/bd71827_ac/voltage_now";

const REG_SYS_INIT: u8 = 0x38;
const REG_CHG_STATE: u8 = 0x39;
const REG_DCIN_STAT: u8 = 0x3C;
const REG_DCIN_SET: u8 = 0x42;
const REG_CHG_SET1: u8 = 0x47;

/// SYS_INIT: holding this resets the charger (the driver holds it for 10 ms).
const CHGRST: u8 = 0x02;
/// DCIN_STAT: input power present.
const DCIN_DET: u8 = 0x01;
/// CHG_STATE: charger suspended.
const CHG_STATE_SUSPEND: u8 = 0x00;
/// CHG_STATE: battery error, which is also what the charge timer running out gives (checked
/// on the Kindle by shortening the timer). The states are as in the driver's
/// `bd71827_charge_status`.
const CHG_STATE_BATTERY_ERROR: u8 = 0x7F;
/// CHG_STATE: the state itself (bit 7 isn't part of it).
const CHG_STATE_MASK: u8 = 0x7F;
/// DCIN_SET: input enabled (bit 7), adaptive limit off (bit 6 clear), limit field 1
/// (the driver writes `(mA - 1) / 50`, so 1 means 100 mA).
const DCIN_SET_FIXED_100MA: u8 = 0x81;
/// DCIN_SET: adaptive input limit on.
const DCIN_ILIM_EN: u8 = 0x40;
/// CHG_SET1: charging enabled.
const CHG_EN: u8 = 0x01;

/// Below this (µV) with the fix in place, the cable has been unplugged: the board holds
/// VBUS at about 5.0 V at 100 mA, and the battery back-feeds it at about 3.8 V.
const UNPLUGGED_BELOW_UV: u32 = 4_300_000;

/// Average battery current (mA) at or below this, while paused with power present, means the
/// Kindle isn't running from USB. Measured: about -1 when it is, -63 when it isn't.
const DRAINING_BELOW_MA: i32 = -20;

/// How many checks in a row something must be wrong before we step in.
const STUCK_CHECKS: u8 = 2;

/// Checks (minutes) spent charging after a restart before another is allowed.
const RESTART_AGAIN_AFTER: u16 = 60;

#[derive(Default)]
pub struct ChargeGuard {
    /// Checks in a row with the charger suspended (or draining while paused).
    stuck: u8,
    /// Checks in a row with charging stopped by the charger itself.
    stopped: u8,
    /// Checks spent charging since the last restart. None: not restarted yet.
    charged_since_restart: Option<u16>,
    /// The last charger state logged as unknown.
    logged_state: Option<u8>,
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    None,
    /// Stuck: set the fixed 100 mA limit and reset the charger.
    Fix,
    /// The charger stopped by itself: reset it so it starts again.
    Restart,
    /// Unplugged with the fix still in place: turn the adaptive limit back on.
    Undo,
}

impl ChargeGuard {
    /// Call about once a minute. `paused`: charging is paused on purpose.
    pub fn check(&mut self, paused: bool) {
        let Some(regs) = std::fs::read_to_string(REGISTERS).ok().map(|t| Registers::parse(&t)) else {
            return; // not a BD71827 Kindle (or not running on the Kindle at all)
        };
        let capacity = std::fs::read_to_string(CAPACITY).ok().and_then(|c| c.trim().parse::<u8>().ok());
        let vbus_uv = read_vbus_uv();
        let state = regs.get(REG_CHG_STATE).map(|s| s & CHG_STATE_MASK).filter(|s| is_unknown(*s));
        if state != self.logged_state {
            self.logged_state = state;
            if let Some(state) = state {
                warn!("unknown charger state 0x{state:02X} at {}%", capacity.unwrap_or(0));
            }
        }
        let current_ma = crate::diagnostics::battery_current_ma();
        let set = regs.get(REG_DCIN_SET).unwrap_or(0);
        let result = match self.update(&regs, capacity, vbus_uv, current_ma, paused) {
            Action::None => return,
            Action::Fix => {
                info!(
                    "charger {} with power present (DCIN_SET 0x{set:02X}): setting a fixed 100 mA input limit",
                    if paused { "paused but the battery draining" } else { "suspended" }
                );
                // The reset may turn charging back on, so pause it again straight away.
                apply_fix().and_then(|()| set_charging_enabled(!paused))
            }
            Action::Restart => {
                info!(
                    "charging stopped by itself at {}% (CHG_STATE 0x{:02X}): restarting the charger",
                    capacity.unwrap_or(0),
                    regs.get(REG_CHG_STATE).unwrap_or(0)
                );
                let restarted = restart_charging();
                if restarted.is_err() {
                    self.charged_since_restart = None; // it didn't happen: try again
                }
                restarted
            }
            Action::Undo => undo_fix(vbus_uv),
        };
        if let Err(e) = result {
            warn!("couldn't update the charger: {e:#}");
        }
    }

    /// Only the unplug half of [`check`](Self::check): turns the adaptive limit back on if
    /// the fixed limit is in place and VBUS has gone. For when the board link drops, which
    /// usually means the cable came out, so the Kindle notices without waiting for the
    /// next minute's check. Leaves the counts alone.
    pub fn check_unplug(&self) {
        let Some(regs) = std::fs::read_to_string(REGISTERS).ok().map(|t| Registers::parse(&t)) else {
            return;
        };
        let vbus_uv = read_vbus_uv();
        if regs.get(REG_DCIN_SET) == Some(DCIN_SET_FIXED_100MA)
            && unplugged(vbus_uv)
            && let Err(e) = undo_fix(vbus_uv)
        {
            warn!("couldn't update the charger: {e:#}");
        }
    }

    /// What to do now, given this check's readings.
    fn update(
        &mut self,
        regs: &Registers,
        capacity: Option<u8>,
        vbus_uv: Option<u32>,
        current_ma: Option<i32>,
        paused: bool,
    ) -> Action {
        let set = regs.get(REG_DCIN_SET);
        let state = regs.get(REG_CHG_STATE).map(|s| s & CHG_STATE_MASK);
        let powered = regs.get(REG_DCIN_STAT).is_some_and(|d| d & DCIN_DET != 0);
        let not_full = capacity.is_none_or(|c| c < 100);

        if !paused && state.is_some_and(is_charging) {
            self.charged_since_restart = self.charged_since_restart.map(|n| n.saturating_add(1));
        }
        let stopped = powered && !paused && not_full && state == Some(CHG_STATE_BATTERY_ERROR);
        self.stopped = if stopped { self.stopped.saturating_add(1) } else { 0 };

        if set == Some(DCIN_SET_FIXED_100MA) {
            // The fix is in place. If it's still suspended with power present, something
            // else is wrong, and resetting the charger every minute won't help; just watch
            // for the cable going.
            self.stuck = 0;
            return if unplugged(vbus_uv) { Action::Undo } else { self.restart_if_stopped() };
        }
        let stuck = powered
            && set.is_some()
            && if paused {
                current_ma.is_some_and(|ma| ma <= DRAINING_BELOW_MA)
            } else {
                state == Some(CHG_STATE_SUSPEND) && not_full
            };
        self.stuck = if stuck { self.stuck.saturating_add(1) } else { 0 };
        if self.stuck >= STUCK_CHECKS {
            self.stuck = 0;
            Action::Fix
        } else {
            self.restart_if_stopped()
        }
    }

    fn restart_if_stopped(&mut self) -> Action {
        let allowed = self.charged_since_restart.is_none_or(|n| n >= RESTART_AGAIN_AFTER);
        if self.stopped < STUCK_CHECKS || !allowed {
            return Action::None;
        }
        self.stopped = 0;
        self.charged_since_restart = Some(0);
        Action::Restart
    }
}

/// CHG_STATE: trickle, pre-charge, fast charge or topping off.
fn is_charging(state: u8) -> bool {
    matches!(state, 0x01..=0x03 | 0x0E)
}

/// CHG_STATE: a state that means nothing to us, so it's worth logging. The known ones are
/// suspended, charging, full, too hot or cold (0x10 to 0x24), the battery helping out the
/// input (0x30 to 0x32, 0x40) and battery error.
fn is_unknown(state: u8) -> bool {
    !is_charging(state)
        && !matches!(state, CHG_STATE_SUSPEND | 0x0F | 0x10..=0x14 | 0x20..=0x24 | 0x30..=0x32 | 0x40 | CHG_STATE_BATTERY_ERROR)
}

fn read_vbus_uv() -> Option<u32> {
    std::fs::read_to_string(VBUS).ok()?.trim().parse().ok()
}

/// With the fix in place: whether the cable has gone.
fn unplugged(vbus_uv: Option<u32>) -> bool {
    vbus_uv.is_some_and(|v| v < UNPLUGGED_BELOW_UV)
}

/// Turns the adaptive limit back on.
fn undo_fix(vbus_uv: Option<u32>) -> std::io::Result<()> {
    info!(
        "VBUS {} mV with the fixed input limit in place: cable unplugged, turning the adaptive limit back on",
        vbus_uv.unwrap_or(0) / 1000
    );
    write_reg(REG_DCIN_SET, DCIN_SET_FIXED_100MA | DCIN_ILIM_EN)
}

fn apply_fix() -> std::io::Result<()> {
    write_reg(REG_DCIN_SET, DCIN_SET_FIXED_100MA)?;
    reset_charger()
}

/// Turns charging off, resets the charger and turns charging on again. Leaves the input
/// limit as it is.
fn restart_charging() -> std::io::Result<()> {
    let reset = set_charging_enabled(false).and_then(|()| reset_charger());
    // Whatever happened, don't leave charging off.
    reset.and(set_charging_enabled(true))
}

fn reset_charger() -> std::io::Result<()> {
    write_reg(REG_SYS_INIT, CHGRST)?;
    std::thread::sleep(std::time::Duration::from_millis(10));
    write_reg(REG_SYS_INIT, 0)
}

/// Turns charging on or off (the charger keeps powering the Kindle from USB either way).
/// Does nothing where there's no BD71827.
pub fn set_charging_enabled(on: bool) -> std::io::Result<()> {
    let Ok(text) = std::fs::read_to_string(REGISTERS) else { return Ok(()) };
    let Some(v) = Registers::parse(&text).get(REG_CHG_SET1) else { return Ok(()) };
    let want = if on { v | CHG_EN } else { v & !CHG_EN };
    if want == v {
        return Ok(());
    }
    write_reg(REG_CHG_SET1, want)
}

fn write_reg(reg: u8, value: u8) -> std::io::Result<()> {
    std::fs::write(REGISTERS, format!("{reg:x} {value:x}"))
}

/// The driver's register dump: one `[0x39] = 03` line per register.
struct Registers([Option<u8>; 256]);

impl Registers {
    fn parse(text: &str) -> Self {
        let mut regs = [None; 256];
        for line in text.lines() {
            let Some((reg, value)) = line.split_once('=') else { continue };
            let reg = reg.trim().trim_start_matches('[').trim_end_matches(']').trim_start_matches("0x");
            if let (Ok(reg), Ok(value)) = (u8::from_str_radix(reg, 16), u8::from_str_radix(value.trim(), 16)) {
                regs[usize::from(reg)] = Some(value);
            }
        }
        Self(regs)
    }

    fn get(&self, reg: u8) -> Option<u8> {
        self.0[usize::from(reg)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regs(chg_state: u8, dcin_stat: u8, dcin_set: u8) -> Registers {
        Registers::parse(&format!(
            "[0x38] = 00\n[0x39] = {chg_state:02X}\n[0x3C] = {dcin_stat:02X}\n[0x42] = {dcin_set:02X}\n"
        ))
    }

    #[test]
    fn parses_the_driver_dump() {
        let r = Registers::parse("[0x00] = 31\n[0x39] = 03\n[0x42] = D1\ngarbage\n[0xFF] = 12\n");
        assert_eq!(r.get(0x00), Some(0x31));
        assert_eq!(r.get(0x39), Some(0x03));
        assert_eq!(r.get(0x42), Some(0xD1));
        assert_eq!(r.get(0xFF), Some(0x12));
        assert_eq!(r.get(0x3C), None);
    }

    const BOARD_UV: Option<u32> = Some(5_100_000);
    /// Paused and running from USB.
    const IDLE_MA: Option<i32> = Some(-1);

    #[test]
    fn fixes_a_suspended_charger_on_the_second_check() {
        // What the Kindle showed on the tablet board: power present, suspended, 900 mA adaptive.
        let stuck = regs(0x00, 0x05, 0xD1);
        let mut g = ChargeGuard::default();
        assert_eq!(g.update(&stuck, Some(42), BOARD_UV, None, false), Action::None);
        assert_eq!(g.update(&stuck, Some(42), BOARD_UV, None, false), Action::Fix);
        // Counting starts again afterwards.
        assert_eq!(g.update(&stuck, Some(42), BOARD_UV, None, false), Action::None);
    }

    #[test]
    fn a_charging_reading_in_between_starts_the_count_again() {
        let stuck = regs(0x00, 0x05, 0xD1);
        let mut g = ChargeGuard::default();
        assert_eq!(g.update(&stuck, Some(42), BOARD_UV, None, false), Action::None);
        assert_eq!(g.update(&regs(0x03, 0x01, 0xC8), Some(42), BOARD_UV, None, false), Action::None);
        assert_eq!(g.update(&stuck, Some(42), BOARD_UV, None, false), Action::None);
        assert_eq!(g.update(&stuck, Some(42), BOARD_UV, None, false), Action::Fix);
    }

    #[test]
    fn leaves_normal_states_alone() {
        let mut g = ChargeGuard::default();
        for _ in 0..5 {
            // Fast charging on a PC port.
            assert_eq!(g.update(&regs(0x03, 0x01, 0xC8), Some(42), Some(4_590_000), None, false), Action::None);
            // Unplugged.
            assert_eq!(g.update(&regs(0x00, 0x00, 0xC8), Some(42), Some(25_000), None, false), Action::None);
            // Full.
            assert_eq!(g.update(&regs(0x00, 0x05, 0xD1), Some(100), BOARD_UV, None, false), Action::None);
            // Fix applied and charging from the board.
            assert_eq!(g.update(&regs(0x03, 0x01, 0x81), Some(42), Some(5_000_000), None, false), Action::None);
            // Fix applied but still suspended: don't keep resetting the charger.
            assert_eq!(g.update(&regs(0x00, 0x05, 0x81), Some(42), BOARD_UV, None, false), Action::None);
        }
    }

    #[test]
    fn turns_the_adaptive_limit_back_on_when_unplugged() {
        // What the Kindle showed after unplugging with the fix in place: the battery holding
        // its own USB port at 3.8 V, so it still looked plugged in and charging.
        let back_fed = regs(0x03, 0x03, 0x81);
        let mut g = ChargeGuard::default();
        assert_eq!(g.update(&back_fed, Some(45), Some(3_805_000), None, false), Action::Undo);
        // No VBUS reading: leave it.
        assert_eq!(g.update(&back_fed, Some(45), None, None, false), Action::None);
    }

    #[test]
    fn a_paused_charger_is_left_alone() {
        let suspended = regs(0x00, 0x05, 0xD1);
        let mut g = ChargeGuard::default();
        for _ in 0..3 {
            assert_eq!(g.update(&suspended, Some(76), BOARD_UV, IDLE_MA, true), Action::None);
        }
    }

    #[test]
    fn fixes_a_battery_draining_while_paused() {
        // 2026-12-28: the board shed its output during a pause, and with power back the
        // Kindle ran from its battery.
        let suspended = regs(0x00, 0x05, 0xD1);
        let mut g = ChargeGuard::default();
        assert_eq!(g.update(&suspended, Some(67), BOARD_UV, Some(-44), true), Action::None);
        assert_eq!(g.update(&suspended, Some(67), BOARD_UV, Some(-62), true), Action::Fix);
        // With the fix in place there's nothing more to do, though the average lags behind.
        assert_eq!(g.update(&regs(0x00, 0x05, 0x81), Some(67), BOARD_UV, Some(-50), true), Action::None);
        // Unplugged, draining is normal; and without a current reading, leave it.
        for _ in 0..3 {
            assert_eq!(g.update(&regs(0x00, 0x00, 0xD1), Some(67), Some(25_000), Some(-60), true), Action::None);
        }
        for _ in 0..3 {
            assert_eq!(g.update(&suspended, Some(67), BOARD_UV, None, true), Action::None);
        }
    }

    #[test]
    fn restarts_a_charger_that_stopped_by_itself() {
        // 2026-12-29: stopped at 62 % after 10 hours, with the fixed limit in place.
        for set in [0x81, 0xC8] {
            let stopped = regs(0x7F, 0x01, set);
            let mut g = ChargeGuard::default();
            assert_eq!(g.update(&stopped, Some(62), BOARD_UV, Some(0), false), Action::None);
            assert_eq!(g.update(&stopped, Some(62), BOARD_UV, Some(0), false), Action::Restart);
        }
    }

    #[test]
    fn restarts_again_only_after_charging_for_a_while() {
        let stopped = regs(0x7F, 0x01, 0x81);
        let charging = regs(0x03, 0x01, 0x81);
        let mut g = ChargeGuard::default();
        g.update(&stopped, Some(62), BOARD_UV, Some(0), false);
        assert_eq!(g.update(&stopped, Some(62), BOARD_UV, Some(0), false), Action::Restart);
        for _ in 0..RESTART_AGAIN_AFTER - 1 {
            assert_eq!(g.update(&charging, Some(62), BOARD_UV, Some(20), false), Action::None);
        }
        for _ in 0..5 {
            assert_eq!(g.update(&stopped, Some(62), BOARD_UV, Some(0), false), Action::None);
        }
        assert_eq!(g.update(&charging, Some(62), BOARD_UV, Some(20), false), Action::None);
        assert_eq!(g.update(&stopped, Some(62), BOARD_UV, Some(0), false), Action::None);
        assert_eq!(g.update(&stopped, Some(62), BOARD_UV, Some(0), false), Action::Restart);
    }

    #[test]
    fn leaves_other_stops_alone() {
        let mut g = ChargeGuard::default();
        // Each case several times running, since it takes two in a row to act.
        // Full, too hot or cold, the battery helping out, and unknown.
        for state in [0x0F, 0x10, 0x14, 0x20, 0x24, 0x30, 0x40, 0x0D] {
            for _ in 0..3 {
                assert_eq!(g.update(&regs(state, 0x01, 0x81), Some(62), BOARD_UV, Some(0), false), Action::None);
            }
        }
        // Paused, at 100 %, and no power.
        for (dcin_stat, set, capacity, vbus, paused) in
            [(0x01, 0x81, 62, BOARD_UV, true), (0x01, 0x81, 100, BOARD_UV, false), (0x00, 0xC8, 62, Some(25_000), false)]
        {
            for _ in 0..3 {
                assert_eq!(g.update(&regs(0x7F, dcin_stat, set), Some(capacity), vbus, Some(0), paused), Action::None);
            }
        }
        // Unplugged with the fix in place comes first.
        assert_eq!(g.update(&regs(0x7F, 0x01, 0x81), Some(62), Some(3_800_000), Some(0), false), Action::Undo);
    }

    #[test]
    fn missing_registers_do_nothing() {
        let mut g = ChargeGuard::default();
        let empty = Registers::parse("");
        assert_eq!(g.update(&empty, None, None, None, false), Action::None);
        assert_eq!(g.update(&empty, None, None, None, false), Action::None);
    }
}
