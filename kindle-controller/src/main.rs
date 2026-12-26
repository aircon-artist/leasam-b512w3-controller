//! Aircon wall controller for a jailbroken Kindle.
//!
//! It talks only to the aircon board, over USB (see `esp_link` and the `aircon-link`
//! crate): the board sends everything shown, and the Kindle sends taps back. Home
//! Assistant sees the Kindle through the board, so Wi-Fi can stay off.
//!
//! Usage:
//!   aircon-wall-controller [--config PATH]               run the UI
//!   aircon-wall-controller [--config PATH] --restore-framework
//!                                                        give the screen back to the Kindle UI
//!
//!   aircon-wall-controller --wifi-test < network.json    try `[wifi] from_board` for a minute
//!                                                        (see `wifi::test`)
//!
//! The config defaults to `config.toml` in the directory above the binary (the KUAL
//! extension folder).

mod backlight;
mod charge_guard;
mod clock;
mod config;
mod diagnostics;
mod display;
mod esp_link;
mod framework;
mod input;
mod lipc;
mod logger;
mod tablet;
mod ui;
mod wifi;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use aircon_link::{ToEsp, ToKindle};
use anyhow::{Context, Result, bail};
use log::{error, info, warn};

use config::Config;
use display::font::Fonts;
use ui::{App, UiAction};

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
/// Set by the panic hook. The main loop then stops cleanly, but we exit with an error so
/// supervise.sh starts us again rather than handing back to the Kindle UI.
static PANICKED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Run,
    RestoreFramework,
    WifiTest,
}

enum AppEvent {
    Touch(input::TouchEvent),
    Link(ToKindle),
    /// SIGTERM / SIGINT / SIGHUP, or a panic on another thread.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Shutdown,
}

/// After a fast (black/white) refresh, redraw that area properly this much later.
const CLEANUP_DELAY: Duration = Duration::from_millis(1500);

/// When the board link drops (usually the cable coming out), the unplug check and the
/// battery gauge run straight away rather than at the next minute, then once more this much
/// later. With charge_guard's fixed input limit in place, the battery holds VBUS up after an
/// unplug, so the charger keeps saying "Charging" until the check turns the adaptive limit
/// back on, and the driver only notices the unplug a moment after that.
const BATTERY_RECHECK_AFTER: Duration = Duration::from_secs(3);

fn main() {
    logger::init();
    let code = match parse_args().and_then(|(path, mode)| {
        if mode == Mode::WifiTest {
            return wifi::test();
        }
        let config = Config::load(&path)?;
        match mode {
            Mode::RestoreFramework => {
                wifi::recover();
                framework::restore(&config.framework);
                Ok(())
            }
            Mode::Run => run(config),
            Mode::WifiTest => unreachable!("handled above"),
        }
    }) {
        Ok(()) => 0,
        Err(e) => {
            error!("{e:#}");
            1
        }
    };
    std::process::exit(code);
}

fn parse_args() -> Result<(PathBuf, Mode)> {
    let mut config = None;
    let mut mode = Mode::Run;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" => config = Some(PathBuf::from(args.next().context("--config needs a path")?)),
            "--restore-framework" => mode = Mode::RestoreFramework,
            "--wifi-test" => mode = Mode::WifiTest,
            other => bail!("unknown argument {other}"),
        }
    }
    let config = match config {
        Some(c) => c,
        None => std::env::current_exe()?
            .parent()
            .and_then(Path::parent)
            .context("can't work out the default config path")?
            .join("config.toml"),
    };
    Ok((config, mode))
}

/// How the UI loop ended without an error.
enum Outcome {
    /// Exit from the menu, or SIGTERM: hand the display back to the Kindle UI.
    Exit,
    /// Reboot from the menu.
    Reboot,
}

/// The upstart job that starts the controller at boot, when it's installed.
const AUTOSTART_JOB: &str = "/etc/upstart/aircon-controller.conf";

fn run(config: Config) -> Result<()> {
    info!("aircon-wall-controller {} starting", env!("CARGO_PKG_VERSION"));
    let signals = install_signal_handlers();
    let framework_cfg = config.framework.clone();
    framework::apply(&framework_cfg);
    // On an error or panic the display is left as it is: supervise.sh starts us again, and
    // handing back in between would start X and the whole Kindle UI.
    let outcome = run_ui(config, signals)?;
    if PANICKED.load(Ordering::SeqCst) {
        bail!("a thread panicked");
    }
    match outcome {
        Outcome::Exit => framework::restore(&framework_cfg),
        Outcome::Reboot => {
            // No handing back first: that would start X and the Kindle UI on the way down.
            lipc::run("sync", &[]);
            if !lipc::run("reboot", &[]) {
                bail!("reboot failed");
            }
        }
    }
    Ok(())
}

/// Runs the UI until Exit, Reboot or a signal. Everything it opens (display, input grabs)
/// is released by the time it returns, and charging is no longer paused.
fn run_ui(config: Config, signals: Option<std::fs::File>) -> Result<Outcome> {
    let old = config.old_sections();
    if !old.is_empty() {
        warn!("config.toml: [{}] no longer used: the aircon board does all that now", old.join("], ["));
    }
    let mut display = display::Display::open(&config.display)?;
    // Held for the whole run: dropping them releases the grabs.
    let _power_buttons =
        if config.framework.block_power_button { input::grab_power_buttons() } else { Vec::new() };
    let size = display.size();
    let fonts = Fonts::load(config.display.font.as_deref());

    let (tx, rx) = mpsc::channel();
    forward_signals(signals, tx.clone());
    let touch_tx = tx.clone();
    // Touches arrive in panel coordinates; the UI works in rotated (logical) ones.
    let rotation = display.rotation();
    input::spawn(&config.touch, display.physical_size(), move |e| {
        let e = match e {
            input::TouchEvent::Down { x, y } => {
                let (x, y) = rotation.to_logical(x, y);
                input::TouchEvent::Down { x, y }
            }
            input::TouchEvent::Up { x, y, held } => {
                let (x, y) = rotation.to_logical(x, y);
                input::TouchEvent::Up { x, y, held }
            }
        };
        let _ = touch_tx.send(AppEvent::Touch(e));
    })?;
    let link = esp_link::EspLink::spawn(config.link.device.clone(), move |m| {
        let _ = tx.send(AppEvent::Link(m));
    });

    let mut app = App::new(fonts, size);
    let mut backlight = backlight::Backlight::new();
    app.set_backlight_state(backlight.is_on());
    let (percent, charging) = diagnostics::battery_status();
    app.set_battery(percent, charging);
    let mut outcome = Outcome::Exit;
    let mut last_minute: Option<Instant> = None;
    let mut last_ping = Instant::now();
    let mut charge_guard = charge_guard::ChargeGuard::default();
    let mut charge = tablet::ChargePause::default();
    let mut wifi = tablet::WifiControl::new(Instant::now());
    let mut wifi_on = tablet::wifi_enabled();
    // From a run that crashed.
    wifi::recover();
    let mut board_wifi = if config.wifi.from_board {
        Some(wifi::BoardWifi::spawn(wifi::Takeover::new(wifi::Kindle, wifi::Setup::default()))?)
    } else {
        None
    };
    // Whether `board_wifi` has been told on or off.
    let mut wifi_told = false;
    // Sent straight away when the link comes up, then every minute.
    let mut status_due = true;
    let mut was_link_up = false;
    let mut battery_recheck_at: Option<Instant> = None;
    // The loop sleeps until an event arrives or something time-based is due (see
    // `App::next_wakeup`), so it doesn't wake the CPU while idle. While the link is up, the
    // board's heartbeat and our pings wake it every few seconds anyway.
    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            info!("shutting down");
            break;
        }
        // A fast (black/white) refresh leaves rough edges; redraw that area properly soon after.
        if display.needs_cleanup(CLEANUP_DELAY) {
            app.invalidate(display::Update::Normal);
        }
        app.tick();
        let link_up = app.link_up();
        if link_up && !was_link_up {
            status_due = true;
        }
        // Losing the board usually means the cable came out: check for that now.
        let link_lost = was_link_up && !link_up;
        was_link_up = link_up;

        let recheck_due = battery_recheck_at.is_some_and(|t| Instant::now() >= t);
        if link_lost || recheck_due {
            charge_guard.check_unplug();
            let (percent, charging) = diagnostics::battery_status();
            app.set_battery(percent, charging);
            battery_recheck_at = link_lost.then(|| Instant::now() + BATTERY_RECHECK_AFTER);
        }

        // Wi-Fi: as the board says, or on after a minute without it.
        if let Some(on) = wifi.target(link_up, Instant::now())
            && (wifi_on != Some(on) || (board_wifi.is_some() && !wifi_told))
            && match &mut board_wifi {
                Some(b) => {
                    b.set_on(on);
                    true
                }
                None => tablet::set_wifi(on),
            }
        {
            wifi_told = true;
            wifi_on = Some(on);
            status_due = true;
        }

        if last_minute.is_none_or(|t| t.elapsed() >= Duration::from_secs(60)) {
            last_minute = Some(Instant::now());
            let (percent, charging) = diagnostics::battery_status();
            charge.apply(percent, &app.tablet().unwrap_or_default());
            charge_guard.check(charge.is_paused());
            app.set_battery(percent, charging);
            wifi_on = tablet::wifi_enabled();
            status_due = true;
        }
        if link_up && status_due {
            status_due = false;
            last_ping = Instant::now();
            link.send(&ToEsp::Status(tablet::status(charge.is_paused())));
        } else if last_ping.elapsed() >= aircon_link::PING_INTERVAL {
            last_ping = Instant::now();
            link.send(&ToEsp::Ping);
        }

        if let Err(e) = app.present(&mut display) {
            error!("display update failed: {e:#}");
        }
        let mut wait = app.next_wakeup().min(aircon_link::PING_INTERVAL.saturating_sub(last_ping.elapsed()));
        if let Some(cleanup) = display.cleanup_in(CLEANUP_DELAY) {
            wait = wait.min(cleanup + Duration::from_millis(10));
        }
        if let Some(t) = battery_recheck_at {
            wait = wait.min(t.saturating_duration_since(Instant::now()));
        }
        match rx.recv_timeout(wait) {
            Ok(AppEvent::Touch(t)) => match app.on_touch(t) {
                Some(UiAction::Set { id, key, value }) => {
                    link.send(&ToEsp::Set { id, key, value });
                }
                Some(UiAction::SetBacklight(on)) => {
                    backlight.set(on);
                    app.set_backlight_state(backlight.is_on());
                }
                Some(UiAction::Setup(on)) => {
                    link.send(&ToEsp::Setup { on });
                }
                Some(UiAction::Exit) => {
                    info!("exit requested from the menu");
                    let detail = match config.framework.mode {
                        config::FrameworkMode::Stop => "This takes about a minute.",
                        config::FrameworkMode::Coexist => "",
                    };
                    let _ = app.show_farewell(&mut display, "Returning to the Kindle home screen", detail);
                    break;
                }
                Some(UiAction::Reboot) => {
                    info!("reboot requested from the menu");
                    let detail = if Path::new(AUTOSTART_JOB).exists() {
                        "The controller starts again by itself."
                    } else {
                        "Start the controller again from the Library afterwards."
                    };
                    let _ = app.show_farewell(&mut display, "Rebooting", detail);
                    outcome = Outcome::Reboot;
                    break;
                }
                None => {}
            },
            Ok(AppEvent::Link(m)) => {
                match &m {
                    ToKindle::State(s) => {
                        if let Some(t) = s.time {
                            tablet::sync_clock(t);
                        }
                    }
                    ToKindle::Tablet(t) => {
                        wifi.set_wanted(t.wifi);
                        // New thresholds take effect now, not at the next minute.
                        let (percent, _) = diagnostics::battery_status();
                        let before = charge.is_paused();
                        charge.apply(percent, t);
                        if charge.is_paused() != before {
                            status_due = true;
                        }
                    }
                    ToKindle::Wifi(net) => {
                        if let Some(b) = &mut board_wifi {
                            b.set_network(net.clone());
                        }
                    }
                    _ => {}
                }
                app.on_link_message(m);
            }
            Ok(AppEvent::Shutdown) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => bail!("event sources went away"),
        }
    }
    charge.release();
    Ok(outcome)
}

/// Write end of the pipe that wakes the main loop on a signal or panic.
#[cfg(target_os = "linux")]
static WAKE_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

/// Sets SHUTDOWN and wakes the main loop. Async-signal-safe.
#[cfg(target_os = "linux")]
fn request_shutdown() {
    SHUTDOWN.store(true, Ordering::SeqCst);
    let fd = WAKE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        // SAFETY: writing to a pipe is async-signal-safe; the byte's address is valid.
        unsafe { libc::write(fd, [1u8].as_ptr().cast(), 1) };
    }
}

/// Installs handlers for SIGTERM, SIGINT and SIGHUP (and a panic hook) that ask the main
/// loop to shut down cleanly (after a signal, the Kindle UI is restored). Returns the pipe's read end,
/// for `forward_signals`.
#[cfg(target_os = "linux")]
fn install_signal_handlers() -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;

    extern "C" fn on_signal(_: libc::c_int) {
        request_shutdown();
    }
    let mut fds = [0 as libc::c_int; 2];
    // SAFETY: pipe() fills in two fds, which we then own.
    let reader = if unsafe { libc::pipe(fds.as_mut_ptr()) } == 0 {
        WAKE_FD.store(fds[1], Ordering::SeqCst);
        Some(unsafe { std::fs::File::from_raw_fd(fds[0]) })
    } else {
        None
    };
    // SAFETY: the handler only touches an atomic and writes to a pipe.
    unsafe {
        for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(sig, on_signal as *const () as libc::sighandler_t);
        }
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        PANICKED.store(true, Ordering::SeqCst);
        request_shutdown();
    }));
    reader
}

/// Turns bytes on the signal pipe into `AppEvent::Shutdown` for the main loop.
#[cfg(target_os = "linux")]
fn forward_signals(reader: Option<std::fs::File>, tx: mpsc::Sender<AppEvent>) {
    use std::io::Read;
    let Some(mut reader) = reader else { return };
    let _ = std::thread::Builder::new().name("signals".into()).spawn(move || {
        let mut buf = [0u8; 1];
        while reader.read(&mut buf).is_ok_and(|n| n > 0) {
            if tx.send(AppEvent::Shutdown).is_err() {
                break;
            }
        }
    });
}

#[cfg(not(target_os = "linux"))]
fn install_signal_handlers() -> Option<std::fs::File> {
    None
}

#[cfg(not(target_os = "linux"))]
fn forward_signals(_: Option<std::fs::File>, _: mpsc::Sender<AppEvent>) {}
