//! Screens and touch handling.
//!
//! `App` decides what's on screen: a "Starting up" screen until the aircon board first
//! answers over USB, a full-screen error while the link is down, or the dashboard (weather,
//! rooms and the aircon panel). A ⋮ button in the top-right corner opens a dropdown menu for
//! the backlight, Wi-Fi, setting up Wi-Fi (see `setup`), exiting and rebooting.
//!
//! Everything shown comes from the board (`aircon_link::ToKindle`). Taps change what's shown
//! straight away ("optimistic" state) and send a `Set`; the optimistic state is dropped
//! once the board reports the real one, says no, or after a timeout.

mod dashboard;
pub mod draw;
mod setup;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use aircon_link::{self as link, AirconState, Control, Room, TabletSettings, ToKindle, on_off};
use anyhow::Result;
use log::info;

use crate::clock;
use crate::display::canvas::{BLACK, Canvas, Rect, WHITE};
use crate::display::font::{Fonts, Weight};
use crate::display::icons::{self, Icon};
use crate::display::{Display, Update};
use crate::input::TouchEvent;
use draw::{DARK_GRAY, centred_baseline};

/// Something the UI wants done outside itself.
#[derive(Debug, PartialEq)]
pub enum UiAction {
    /// Send the board a `Set`.
    Set { id: u32, key: Control, value: String },
    SetBacklight(bool),
    /// Ask the board to start setting up Wi-Fi, or stop.
    Setup(bool),
    Exit,
    Reboot,
}

pub const W: i32 = 1448;
pub const H: i32 = 1072;
const MARGIN: i32 = 32;
/// The right-hand column with the menu button, time and battery.
const RAIL_X: i32 = W - MARGIN - 104;
const RAIL_W: i32 = 104;
const MENU_BUTTON: Rect = Rect::new(RAIL_X + 8, MARGIN, 88, 88);
const MENU_W: i32 = 480;
const MENU_ITEM_H: i32 = 110;
const NOTICE_H: i32 = 90;
/// Give up on optimistic state if the board never confirms it.
const PENDING_TIMEOUT: Duration = Duration::from_secs(8);
const NOTICE_TIMEOUT: Duration = Duration::from_secs(10);
const MENU_TIMEOUT: Duration = Duration::from_secs(30);
/// On starting, how long to show the "Starting up" screen before admitting the board can't
/// be reached. It may be setting the USB gadget up, or power-cycling the tablet output.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
/// How much room-temperature history the sparklines show.
pub const HISTORY_WINDOW: Duration = Duration::from_secs(3600);

enum Screen {
    /// Lost the board at this Unix time.
    Disconnected { since: f64 },
    /// Just started: waiting for the board.
    Starting { since: Instant },
    Dashboard,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuItem {
    Backlight,
    Wifi,
    Setup,
    Exit,
    Reboot,
}

const MENU_ITEMS: [MenuItem; 5] = [MenuItem::Backlight, MenuItem::Wifi, MenuItem::Setup, MenuItem::Exit, MenuItem::Reboot];

struct Menu {
    opened: Instant,
    /// Reboot needs a second tap to confirm.
    reboot_armed: bool,
}

/// What a tap on a hit region does.
#[derive(Clone, Debug, PartialEq)]
enum Tap {
    /// Set `key` to `desired`, showing `desired` meanwhile.
    Set { key: Control, desired: String },
    Setup(setup::Button),
}

struct Hit {
    rect: Rect,
    tap: Tap,
}

/// A value we've asked the board for but not yet seen.
struct Optimistic {
    desired: String,
    since: Instant,
    id: u32,
}

/// One hour of the forecast.
#[derive(Clone, Debug, PartialEq)]
pub struct ForecastHour {
    /// Unix seconds.
    pub time: f64,
    pub temperature: Option<f64>,
    /// mm in that hour.
    pub precipitation: Option<f64>,
    pub condition: String,
}

pub struct App {
    fonts: Fonts,
    canvas: Canvas,
    screen: Screen,
    /// When the board last said anything.
    last_msg: Option<Instant>,
    state: Option<AirconState>,
    rooms: Vec<Room>,
    /// When `rooms` arrived (Unix seconds): their history is in seconds before this.
    rooms_at: f64,
    weather: Option<(String, Option<f64>)>,
    forecast: Vec<ForecastHour>,
    tablet: Option<TabletSettings>,
    /// The lockout's last value and when we received it, to count down locally.
    lockout: Option<(f64, f64)>,
    optimistic: HashMap<Control, Optimistic>,
    next_id: u32,
    hits: Vec<Hit>,
    notice: Option<(String, Instant)>,
    menu: Option<Menu>,
    /// Shown instead of the dashboard.
    setup: Option<setup::SetupScreen>,
    /// When it was last left.
    setup_left: Option<Instant>,
    backlight_on: Option<bool>,
    battery: (Option<u8>, bool),
    /// Things on screen that change with time, to know when to redraw.
    shown_clock: String,
    shown_countdown: String,
    /// The time the screen is drawn for: the start of the minute on the clock. Anything
    /// drawn against time (sparklines, the forecast) uses this, so redraws within a minute
    /// produce identical pixels and the e-ink isn't refreshed for nothing.
    frame_now: f64,
    pending_update: Option<Update>,
}

impl App {
    pub fn new(fonts: Fonts, size: (i32, i32)) -> Self {
        Self {
            fonts,
            canvas: Canvas::new(size.0, size.1),
            screen: Screen::Starting { since: Instant::now() },
            last_msg: None,
            state: None,
            rooms: Vec::new(),
            rooms_at: 0.0,
            weather: None,
            forecast: Vec::new(),
            tablet: None,
            lockout: None,
            optimistic: HashMap::new(),
            next_id: 1,
            hits: Vec::new(),
            notice: None,
            menu: None,
            setup: None,
            setup_left: None,
            backlight_on: None,
            battery: (None, false),
            shown_clock: String::new(),
            shown_countdown: String::new(),
            frame_now: 0.0,
            pending_update: Some(Update::Full),
        }
    }

    /// Requests a redraw. A full redraw beats a normal one, which beats a fast one (fast
    /// updates are black/white only, so they can't show normal content).
    pub fn invalidate(&mut self, update: Update) {
        let rank = |u: Update| match u {
            Update::Fast => 0,
            Update::Normal => 1,
            Update::Full => 2,
        };
        self.pending_update = Some(match self.pending_update {
            Some(cur) if rank(cur) >= rank(update) => cur,
            _ => update,
        });
    }

    /// Whether the board has said anything recently.
    pub fn link_up(&self) -> bool {
        self.last_msg.is_some_and(|t| t.elapsed() < link::LINK_TIMEOUT)
    }

    /// The board's settings for the tablet, once it has sent them.
    pub fn tablet(&self) -> Option<TabletSettings> {
        self.tablet
    }

    /// Whether the aircon reports no condenser-water flow, so the firmware is keeping the
    /// whole unit off.
    fn no_flow(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.no_flow)
    }

    /// Why the thermostat has switched the unit off, e.g. "at set point".
    fn idle_reason(&self) -> Option<String> {
        self.state.as_ref()?.thermostat_status.strip_prefix("Idle: ").map(str::to_string)
    }

    pub fn set_backlight_state(&mut self, on: Option<bool>) {
        if self.backlight_on != on {
            self.backlight_on = on;
            if self.menu.is_some() {
                self.invalidate(Update::Normal);
            }
        }
    }

    pub fn set_battery(&mut self, percent: Option<u8>, charging: bool) {
        if self.battery != (percent, charging) {
            self.battery = (percent, charging);
            self.invalidate(Update::Normal);
        }
    }

    /// The value to show: what we've asked for if the board hasn't caught up yet.
    fn effective(&self, key: Control) -> Option<String> {
        if let Some(o) = self.optimistic.get(&key) {
            return Some(o.desired.clone());
        }
        match key {
            Control::TabletWifi => self.tablet.map(|t| on_off(t.wifi).to_string()),
            _ => self.state.as_ref()?.value(key),
        }
    }

    fn is_on(&self, key: Control) -> bool {
        self.effective(key).is_some_and(|v| v.eq_ignore_ascii_case("ON"))
    }

    pub fn on_link_message(&mut self, msg: ToKindle) {
        self.last_msg = Some(Instant::now());
        match msg {
            ToKindle::Hello { proto, fw } => {
                info!("aircon board firmware {fw}, protocol {proto}");
                self.setup_after_hello();
                if proto != link::PROTOCOL_VERSION {
                    self.notice = Some((format!("Aircon board speaks protocol {proto}, this controller {}", link::PROTOCOL_VERSION), Instant::now()));
                }
            }
            ToKindle::State(s) => {
                let no_flow_before = self.no_flow();
                let changed = self.state.as_ref().is_none_or(|old| !old.same_display(&s));
                self.lockout = (s.lockout > 0).then(|| (f64::from(s.lockout), clock::now()));
                self.state = Some(s);
                let state = self.state.as_ref().unwrap();
                self.optimistic.retain(|key, o| match state.value(*key) {
                    Some(v) => !same_value(&v, &o.desired),
                    None => true,
                });
                if !matches!(self.screen, Screen::Dashboard) {
                    info!("aircon board connected; showing the dashboard");
                    self.screen = Screen::Dashboard;
                    self.invalidate(Update::Full);
                } else if changed {
                    self.invalidate(Update::Normal);
                }
                self.no_flow_changed(no_flow_before);
            }
            ToKindle::Rooms { rooms } => {
                if rooms != self.rooms {
                    self.invalidate(Update::Normal);
                }
                self.rooms = rooms;
                self.rooms_at = clock::now();
            }
            ToKindle::Weather(w) => {
                self.weather = Some((w.condition, w.temperature.map(f64::from)));
                self.forecast = w
                    .forecast
                    .into_iter()
                    .map(|h| ForecastHour {
                        time: h.time as f64,
                        temperature: h.temperature.map(f64::from),
                        precipitation: h.precipitation.map(f64::from),
                        condition: h.condition,
                    })
                    .collect();
                self.invalidate(Update::Normal);
            }
            ToKindle::Tablet(t) => {
                self.tablet = Some(t);
                if self.optimistic.get(&Control::TabletWifi).is_some_and(|o| same_value(on_off(t.wifi), &o.desired)) {
                    self.optimistic.remove(&Control::TabletWifi);
                }
                if self.menu.is_some() {
                    self.invalidate(Update::Normal);
                }
            }
            ToKindle::Ack { id, ok: false, err } => {
                let Some(key) = self.optimistic.iter().find(|(_, o)| o.id == id).map(|(k, _)| *k) else { return };
                self.optimistic.remove(&key);
                let err = err.unwrap_or_else(|| "refused".into());
                self.notice = Some((format!("Couldn't change {}: {err}", control_label(key)), Instant::now()));
                self.invalidate(Update::Normal);
            }
            ToKindle::Setup(s) => self.on_setup(s),
            // `Wifi` is for the main loop.
            ToKindle::Ack { .. } | ToKindle::Wifi(_) | ToKindle::Unknown => {}
        }
    }

    /// The no-flow panel comes or goes in place of the aircon controls: flash the screen, so
    /// neither the big black heading nor the controls leave a ghost of themselves behind.
    fn no_flow_changed(&mut self, before: bool) {
        let now = self.no_flow();
        if now != before {
            info!("{}", if now { "aircon reports no water flow" } else { "aircon water flow is back" });
            if matches!(self.screen, Screen::Dashboard) {
                self.invalidate(Update::Full);
            }
        }
    }

    fn menu_item_rect(index: usize) -> Rect {
        let b = MENU_BUTTON;
        Rect::new(b.right() - MENU_W, b.bottom() + 8 + index as i32 * MENU_ITEM_H, MENU_W, MENU_ITEM_H)
    }

    /// The button's touch target reaches the screen corner.
    fn menu_button_hit(x: i32, y: i32) -> bool {
        let b = MENU_BUTTON;
        Rect::new(b.x - 12, 0, W - b.x + 12, b.bottom() + 12).contains(x, y)
    }

    fn menu_label(&self, item: MenuItem) -> &'static str {
        let reboot_armed = self.menu.as_ref().is_some_and(|m| m.reboot_armed);
        match item {
            MenuItem::Backlight => match self.backlight_on {
                Some(true) => "Turn backlight off",
                _ => "Turn backlight on",
            },
            MenuItem::Wifi if !self.link_up() => "Wi-Fi: on (no aircon link)",
            MenuItem::Wifi if self.is_on(Control::TabletWifi) => "Turn Wi-Fi off",
            MenuItem::Wifi => "Turn Wi-Fi on",
            MenuItem::Setup if !self.link_up() => "Set up Wi-Fi (no aircon link)",
            MenuItem::Setup => "Set up Wi-Fi",
            MenuItem::Exit => "Exit controller",
            MenuItem::Reboot if reboot_armed => "Tap again to reboot",
            MenuItem::Reboot => "Reboot",
        }
    }

    pub fn on_touch(&mut self, event: TouchEvent) -> Option<UiAction> {
        let TouchEvent::Down { x, y } = event else { return None };

        if let Some(menu) = &self.menu {
            // Any tap while the menu is open goes to the menu: a tap outside just closes it.
            let item = (0..MENU_ITEMS.len()).find(|&i| Self::menu_item_rect(i).contains(x, y)).map(|i| MENU_ITEMS[i]);
            let reboot_armed = menu.reboot_armed;
            self.invalidate(Update::Normal);
            if item == Some(MenuItem::Reboot) && !reboot_armed {
                self.menu = Some(Menu { opened: Instant::now(), reboot_armed: true });
                return None;
            }
            self.menu = None;
            return match item? {
                MenuItem::Backlight => Some(UiAction::SetBacklight(self.backlight_on != Some(true))),
                // Without the link, Wi-Fi is on anyway (the fallback), and there's no one to tell.
                MenuItem::Wifi if !self.link_up() || self.tablet.is_none() => None,
                MenuItem::Wifi => {
                    let desired = on_off(!self.is_on(Control::TabletWifi));
                    Some(self.set(Control::TabletWifi, desired.into()))
                }
                MenuItem::Setup if !matches!(self.screen, Screen::Dashboard) || self.setup.is_some() => None,
                MenuItem::Setup => Some(self.start_setup()),
                MenuItem::Exit => Some(UiAction::Exit),
                MenuItem::Reboot => Some(UiAction::Reboot),
            };
        }

        if Self::menu_button_hit(x, y) {
            self.menu = Some(Menu { opened: Instant::now(), reboot_armed: false });
            self.invalidate(Update::Normal);
            return None;
        }

        if !matches!(self.screen, Screen::Dashboard) {
            return None;
        }
        let tap = self.hits.iter().find(|h| h.rect.contains(x, y))?.tap.clone();
        match tap {
            Tap::Set { key, desired } => {
                if self.effective(key).is_some_and(|v| same_value(&v, &desired)) {
                    return None;
                }
                self.invalidate(Update::Fast);
                Some(self.set(key, desired))
            }
            Tap::Setup(b) => self.setup_button(b),
        }
    }

    /// Shows `value` straight away and asks the board for it.
    fn set(&mut self, key: Control, value: String) -> UiAction {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.optimistic.insert(key, Optimistic { desired: value.clone(), since: Instant::now(), id });
        UiAction::Set { id, key, value }
    }

    /// Checks timeouts and time-dependent text. Call it whenever the main loop wakes.
    pub fn tick(&mut self) {
        match &self.screen {
            Screen::Starting { since } if since.elapsed() >= STARTUP_TIMEOUT => {
                self.screen = Screen::Disconnected { since: clock::now() };
                self.invalidate(Update::Full);
            }
            Screen::Dashboard if !self.link_up() => {
                info!("lost the aircon board");
                self.screen = Screen::Disconnected { since: clock::now() };
                self.optimistic.clear();
                self.setup = None;
                self.invalidate(Update::Full);
            }
            _ => {}
        }
        self.setup_tick();
        let before = self.optimistic.len();
        self.optimistic.retain(|_, o| o.since.elapsed() < PENDING_TIMEOUT);
        if self.optimistic.len() != before {
            self.invalidate(Update::Normal);
        }
        if self.notice.as_ref().is_some_and(|(_, t)| t.elapsed() >= NOTICE_TIMEOUT) {
            self.notice = None;
            self.invalidate(Update::Normal);
        }
        if self.menu.as_ref().is_some_and(|m| m.opened.elapsed() >= MENU_TIMEOUT) {
            self.menu = None;
            self.invalidate(Update::Normal);
        }
        if self.clock_text() != self.shown_clock || self.countdown_text() != self.shown_countdown {
            self.invalidate(Update::Normal);
        }
    }

    /// How long until `tick` could have something to do, so the main loop can sleep until
    /// then: the next minute for the clock, the next 10 s step of the lockout countdown (only
    /// while locked out), the link timing out, and any pending timeouts.
    pub fn next_wakeup(&self) -> Duration {
        let mut secs = 60.0 - clock::now().rem_euclid(60.0);
        let since = |at: Instant, after: Duration| after.saturating_sub(at.elapsed()).as_secs_f64();
        if let Some(left) = self.lockout_left().filter(|_| self.lockout_shown().is_some()) {
            secs = secs.min(until_step(left, 10.0));
        }
        match &self.screen {
            Screen::Starting { since: started } => secs = secs.min(since(*started, STARTUP_TIMEOUT)),
            Screen::Dashboard => {
                if let Some(t) = self.last_msg {
                    secs = secs.min(since(t, link::LINK_TIMEOUT));
                }
            }
            Screen::Disconnected { .. } => {}
        }
        for o in self.optimistic.values() {
            secs = secs.min(since(o.since, PENDING_TIMEOUT));
        }
        if let Some((_, t)) = &self.notice {
            secs = secs.min(since(*t, NOTICE_TIMEOUT));
        }
        if let Some(d) = self.setup_wait() {
            secs = secs.min(d.as_secs_f64());
        }
        if let Some(m) = &self.menu {
            secs = secs.min(since(m.opened, MENU_TIMEOUT));
        }
        // A little slack, to wake just after a boundary rather than just before it.
        Duration::from_secs_f64(secs.max(0.0) + 0.05)
    }

    fn clock_text(&self) -> String {
        clock::local_hhmm(clock::now())
    }

    /// What the time-dependent bits of the current screen would show: the compressor
    /// lockout, in 10 s steps.
    fn countdown_text(&self) -> String {
        self.lockout_shown().map(|s| s.to_string()).unwrap_or_default()
    }

    /// Seconds of compressor lockout left, if any.
    fn lockout_left(&self) -> Option<f64> {
        let (value, at) = self.lockout?;
        let left = value - (clock::now() - at);
        (left > 0.05).then_some(left)
    }

    /// The lockout time to display: rounded up to 10 s, so it changes every 10 s. Not shown
    /// while the thermostat has the unit idle: the idle reason takes its place.
    fn lockout_shown(&self) -> Option<u64> {
        if self.idle_reason().is_some() {
            return None;
        }
        self.lockout_left().map(|left| ((left / 10.0).ceil() * 10.0) as u64)
    }

    /// Draws and shows the screen if anything changed.
    pub fn present(&mut self, display: &mut Display) -> Result<()> {
        let Some(update) = self.pending_update.take() else { return Ok(()) };
        self.render();
        display.present(&self.canvas, update)
    }

    fn render(&mut self) {
        self.canvas.fill(WHITE);
        self.hits.clear();
        let now = clock::now();
        self.frame_now = (now / 60.0).floor() * 60.0;
        self.shown_clock = clock::local_hhmm(now);
        self.shown_countdown = self.countdown_text();
        match &self.screen {
            Screen::Disconnected { since } => {
                let lost = format!("No contact since {}", clock::local_hhmm(*since));
                self.draw_message(
                    "Can't reach the aircon",
                    Some("Check the USB cable between the aircon board and this tablet."),
                    Some(&lost),
                );
            }
            Screen::Starting { .. } => {
                self.draw_house_screen(icons::draw_waking_house, "Starting up", "Connecting to the aircon");
            }
            Screen::Dashboard if self.setup.is_some() => self.render_setup(),
            Screen::Dashboard => self.render_dashboard(),
        }
        if let Some((text, _)) = &self.notice {
            let bar = Rect::new(0, H - NOTICE_H, W, NOTICE_H);
            self.canvas.fill_rect(bar, BLACK);
            let text = self.fonts.ellipsize(text, 32, Weight::Regular, W - 2 * MARGIN);
            let baseline = centred_baseline(&self.fonts, bar, 32, Weight::Regular);
            self.fonts.draw(&mut self.canvas, &text, 32, Weight::Regular, MARGIN, baseline, WHITE);
        }
        self.draw_rail();
        if self.menu.is_some() {
            self.draw_menu();
        }
    }

    /// Menu button, time and battery, top right on every screen.
    fn draw_rail(&mut self) {
        draw::menu_button(&mut self.canvas, MENU_BUTTON, self.menu.is_some(), BLACK, WHITE);
        let cx = RAIL_X + RAIL_W / 2;
        let (asc, _) = self.fonts.line_metrics(36, Weight::Bold);
        let time_top = MENU_BUTTON.bottom() + 14;
        let clock = self.shown_clock.clone();
        self.fonts.draw_centered(&mut self.canvas, &clock, 36, Weight::Bold, cx, time_top + asc, BLACK);
        let batt_y = time_top + asc + 22;
        let (percent, charging) = self.battery;
        draw::battery(&mut self.canvas, cx - 46, batt_y, percent, charging, BLACK, WHITE);
        let (a, d) = self.fonts.line_metrics(20, Weight::Regular);
        let mut y = batt_y + 34 + 6 + a;
        if let Some(p) = percent {
            let text = format!("{p}%");
            self.fonts.draw_centered(&mut self.canvas, &text, 20, Weight::Regular, cx, y, DARK_GRAY);
            y += a + d + 14;
        }
        // The board can't reach Home Assistant: rooms and weather go stale.
        if matches!(self.screen, Screen::Dashboard) && self.state.as_ref().is_some_and(|s| !s.mqtt) {
            for line in ["HA", "offline"] {
                self.fonts.draw_centered(&mut self.canvas, line, 20, Weight::Bold, cx, y, BLACK);
                y += a + d;
            }
        }
    }

    fn draw_menu(&mut self) {
        let first = Self::menu_item_rect(0);
        let all = Rect::new(first.x, first.y, first.w, first.h * MENU_ITEMS.len() as i32);
        self.canvas.fill_rect(Rect::new(all.x - 12, all.y - 12, all.w + 24, all.h + 24), WHITE);
        self.canvas.fill_round_rect(all, 12.0, WHITE);
        self.canvas.stroke_round_rect(all, 12.0, 4.0, BLACK);
        for (i, item) in MENU_ITEMS.iter().enumerate() {
            let r = Self::menu_item_rect(i);
            if i > 0 {
                self.canvas.fill_rect(Rect::new(r.x, r.y - 1, r.w, 2), BLACK);
            }
            let label = self.menu_label(*item);
            let baseline = centred_baseline(&self.fonts, r, 40, Weight::Regular);
            self.fonts.draw(&mut self.canvas, label, 40, Weight::Regular, r.x + 36, baseline, BLACK);
        }
    }

    /// A big house icon with a title and one line under it: the "Starting up" screen.
    fn draw_house_screen(&mut self, icon: fn(&mut Canvas, i32, i32, i32, u8), title: &str, detail: &str) {
        let cx = W / 2;
        let size = 300;
        let mut y = 250;
        icon(&mut self.canvas, cx - size / 2, y, size, BLACK);
        y += size + 36;
        let (a, d) = self.fonts.line_metrics(68, Weight::Bold);
        self.fonts.draw_centered(&mut self.canvas, title, 68, Weight::Bold, cx, y + a, BLACK);
        y += a + d + 24;
        let (a, _) = self.fonts.line_metrics(32, Weight::Regular);
        self.fonts.draw_centered(&mut self.canvas, detail, 32, Weight::Regular, cx, y + a, DARK_GRAY);
    }

    /// Shows a plain full-screen message straight away, e.g. while the Kindle UI restarts
    /// after we exit (that takes about a minute in "stop" mode).
    pub fn show_farewell(&mut self, display: &mut Display, title: &str, detail: &str) -> Result<()> {
        self.canvas.fill(WHITE);
        let cx = W / 2;
        let (a, d) = self.fonts.line_metrics(60, Weight::Bold);
        let top = H / 2 - (a + d);
        self.fonts.draw_centered(&mut self.canvas, title, 60, Weight::Bold, cx, top + a, BLACK);
        let (a2, _) = self.fonts.line_metrics(32, Weight::Regular);
        self.fonts.draw_centered(&mut self.canvas, detail, 32, Weight::Regular, cx, top + a + d + 24 + a2, DARK_GRAY);
        display.present(&self.canvas, Update::Full)
    }

    /// Full-screen message, used for the disconnected error.
    fn draw_message(&mut self, title: &str, detail: Option<&str>, pill: Option<&str>) {
        let cx = W / 2;
        let icon = 240;
        let mut y = if detail.is_some() { 230 } else { 300 };
        icons::draw_house_slash(&mut self.canvas, cx - icon / 2, y, icon, BLACK, WHITE);
        y += icon + 36;
        let inner = W - 2 * (RAIL_W + 2 * MARGIN);
        for line in self.fonts.wrap(title, 68, Weight::Bold, inner) {
            let (a, d) = self.fonts.line_metrics(68, Weight::Bold);
            self.fonts.draw_centered(&mut self.canvas, &line, 68, Weight::Bold, cx, y + a, BLACK);
            y += a + d + 8;
        }
        if let Some(detail) = detail {
            y += 16;
            for line in self.fonts.wrap(detail, 32, Weight::Regular, inner).into_iter().take(3) {
                let (a, d) = self.fonts.line_metrics(32, Weight::Regular);
                self.fonts.draw_centered(&mut self.canvas, &line, 32, Weight::Regular, cx, y + a, DARK_GRAY);
                y += a + d + 6;
            }
        }
        if let Some(pill) = pill {
            y += 40;
            let h = 72;
            let parts = [(pill, Weight::Regular)];
            // Measure first, then draw centred.
            let width = {
                let mut scratch = Canvas::new(1, 1);
                draw::chip(&mut scratch, &mut self.fonts, 0, 0, h, Icon::Retry, &parts, 30).w
            };
            draw::chip(&mut self.canvas, &mut self.fonts, cx - width / 2, y, h, Icon::Retry, &parts, 30);
        }
    }
}

/// Seconds until a value counting down from `left`, shown rounded up to multiples of
/// `step`, next changes.
fn until_step(left: f64, step: f64) -> f64 {
    left - ((left / step).ceil() - 1.0) * step
}

/// Compares values as sent over the link: numbers numerically ("21" == "21.0"), anything
/// else ignoring case ("ON" == "on").
fn same_value(a: &str, b: &str) -> bool {
    match (a.parse::<f64>(), b.parse::<f64>()) {
        (Ok(x), Ok(y)) => (x - y).abs() < 1e-6,
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// How a control is named in a notice.
fn control_label(key: Control) -> &'static str {
    match key {
        Control::Power => "power",
        Control::Mode => "the mode",
        Control::Fan => "the fan speed",
        Control::Thermostat => "the thermostat",
        Control::Setpoint => "the set point",
        Control::ThermostatRoom => "the thermostat's room",
        Control::TabletWifi => "Wi-Fi",
        _ => "a setting",
    }
}

#[cfg(test)]
mod tests;
