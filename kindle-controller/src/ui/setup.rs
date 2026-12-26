//! Setting up the board's Wi-Fi from a phone: a QR code to join the board's hotspot, one to
//! open the page on it, then how it went. The board runs all of it (`aircon_link::Setup`).

use std::time::{Duration, Instant};

use aircon_link::{Setup, SetupStage as Stage};

use super::{App, H, Hit, MARGIN, RAIL_X, Tap, UiAction, W};
use crate::display::Update;
use crate::display::canvas::{BLACK, Rect, WHITE};
use crate::display::font::Weight;
use crate::display::icons;
use crate::display::qr::{self, Qr};
use crate::ui::draw::{BORDER, DARK_GRAY, RADIUS, centred_baseline};

/// The board answers at once, unless its firmware doesn't know about setup.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(15);
/// Longer than the board ever takes to start, or to finish trying earlier settings first.
const STARTING_TIMEOUT: Duration = Duration::from_secs(120);
/// Longer than it leaves the hotspot on.
const OPEN_TIMEOUT: Duration = Duration::from_secs(11 * 60);
/// Longer than the board ever takes to try settings.
const TRYING_TIMEOUT: Duration = Duration::from_secs(180);
/// Then back to the dashboard.
const RESULT_TIMEOUT: Duration = Duration::from_secs(120);
/// After cancelling, for messages already on their way.
const IGNORE_FOR: Duration = Duration::from_secs(5);

const QR_SIZE: i32 = 640;
const BUTTON: Rect = Rect::new(MARGIN + QR_SIZE + 60, H - MARGIN - 110, 300, 110);

pub struct SetupScreen {
    /// None until the board answers.
    pub(super) state: Option<Setup>,
    pub(super) since: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Cancel,
    Close,
    Again,
}

fn active(s: Stage) -> bool {
    matches!(s, Stage::Starting | Stage::Join | Stage::Page | Stage::Trying)
}

fn closed(message: &str) -> Setup {
    Setup {
        stage: Stage::Closed,
        ssid: String::new(),
        password: String::new(),
        url: String::new(),
        network: String::new(),
        message: Some(message.into()),
    }
}

impl App {
    pub(super) fn start_setup(&mut self) -> UiAction {
        self.setup = Some(SetupScreen { state: None, since: Instant::now() });
        self.setup_left = None;
        self.invalidate(Update::Full);
        UiAction::Setup(true)
    }

    fn leave_setup(&mut self) {
        self.setup = None;
        self.setup_left = Some(Instant::now());
        self.invalidate(Update::Full);
    }

    pub(super) fn setup_button(&mut self, b: Button) -> Option<UiAction> {
        match b {
            Button::Cancel => {
                self.leave_setup();
                Some(UiAction::Setup(false))
            }
            Button::Close => {
                self.leave_setup();
                None
            }
            Button::Again => Some(self.start_setup()),
        }
    }

    pub(super) fn on_setup(&mut self, s: Setup) {
        let left = self.setup_left.is_some_and(|t| t.elapsed() < IGNORE_FOR);
        if s.stage == Stage::Unknown || self.setup.is_none() && (left || !active(s.stage)) {
            return;
        }
        self.show_setup(s);
    }

    /// The board has said hello. If it's still setting up, it says so next.
    pub(super) fn setup_after_hello(&mut self) {
        if self.setup.as_ref().and_then(|s| s.state.as_ref()).is_some_and(|s| active(s.stage)) {
            self.show_setup(closed("The aircon restarted"));
        }
    }

    fn show_setup(&mut self, s: Setup) {
        let old = self.setup.as_ref().and_then(|o| o.state.as_ref());
        if old == Some(&s) {
            return;
        }
        // Flash for each new screen, so no ghost of the last code confuses a camera.
        let update = if old.is_some_and(|o| o.stage == s.stage) { Update::Normal } else { Update::Full };
        self.setup = Some(SetupScreen { state: Some(s), since: Instant::now() });
        self.invalidate(update);
    }

    /// How long until `setup_tick` has something to do.
    pub(super) fn setup_wait(&self) -> Option<Duration> {
        let s = self.setup.as_ref()?;
        let after = match s.state.as_ref().map(|s| s.stage) {
            None => ANSWER_TIMEOUT,
            Some(Stage::Trying) => TRYING_TIMEOUT,
            Some(Stage::Done | Stage::Closed) => RESULT_TIMEOUT,
            Some(Stage::Join | Stage::Page) => OPEN_TIMEOUT, // normally the board times it
            Some(Stage::Starting | Stage::Unknown) => STARTING_TIMEOUT,
        };
        Some(after.saturating_sub(s.since.elapsed()))
    }

    pub(super) fn setup_tick(&mut self) {
        if self.setup_wait() != Some(Duration::ZERO) {
            return;
        }
        match self.setup.as_ref().and_then(|s| s.state.as_ref()).map(|s| s.stage) {
            None => self.show_setup(closed("The aircon board didn't answer. Its firmware may need updating.")),
            Some(s) if active(s) => self.show_setup(closed("The aircon board stopped answering")),
            _ => self.leave_setup(),
        }
    }

    pub(super) fn render_setup(&mut self) {
        let Some(s) = self.setup.as_ref() else { return };
        let Some(s) = s.state.clone() else {
            return self.setup_message("Set up Wi-Fi", "Starting the aircon's hotspot", &[Button::Cancel]);
        };
        match s.stage {
            Stage::Join => {
                let rows = [("Network", s.ssid.as_str()), ("Password", s.password.as_str())];
                let text = qr::wifi_text(&s.ssid, &s.password);
                self.setup_code(&text, "Step 1 of 2", "Join the aircon's hotspot", "Scan this with your phone's camera.", &rows, s.message.as_deref());
            }
            Stage::Page => {
                let rows = [("Address", s.url.as_str())];
                self.setup_code(&s.url, "Step 2 of 2", "Open the setup page", "If it hasn't opened by itself, scan this.", &rows, s.message.as_deref());
            }
            Stage::Trying => self.setup_message(&format!("Trying {}", s.network), "This takes up to a minute", &[]),
            Stage::Done => self.setup_message("Connected", &format!("The aircon now uses {}", s.network), &[Button::Close]),
            Stage::Closed => {
                self.setup_message("Wi-Fi setup stopped", s.message.as_deref().unwrap_or(""), &[Button::Again, Button::Close])
            }
            Stage::Starting | Stage::Unknown => {
                self.setup_message("Set up Wi-Fi", "Starting the aircon's hotspot", &[Button::Cancel])
            }
        }
    }

    /// A code on the left, what to do with it on the right.
    fn setup_code(&mut self, code: &str, step: &str, title: &str, detail: &str, rows: &[(&str, &str)], problem: Option<&str>) {
        let r = Rect::new(MARGIN, (H - QR_SIZE) / 2, QR_SIZE, QR_SIZE);
        if let Some(q) = Qr::new(code) {
            q.draw(&mut self.canvas, r);
        }
        let x = BUTTON.x;
        let w = RAIL_X - 24 - x;
        let mut y = 150;
        let mut text = |app: &mut App, s: &str, px: u32, weight: Weight, color: u8, gap: i32| {
            for line in app.fonts.wrap(s, px, weight, w) {
                let (a, d) = app.fonts.line_metrics(px, weight);
                app.fonts.draw(&mut app.canvas, &line, px, weight, x, y + a, color);
                y += a + d + 4;
            }
            y += gap;
        };
        if let Some(p) = problem {
            text(self, p, 32, Weight::Bold, BLACK, 36);
        }
        text(self, step, 30, Weight::Regular, DARK_GRAY, 8);
        text(self, title, 54, Weight::Bold, BLACK, 20);
        text(self, detail, 34, Weight::Regular, BLACK, 36);
        for (name, value) in rows {
            text(self, name, 28, Weight::Regular, DARK_GRAY, 0);
            text(self, value, 40, Weight::Bold, BLACK, 18);
        }
        self.setup_buttons(BUTTON.x, BUTTON.y, &[Button::Cancel]);
    }

    fn setup_message(&mut self, title: &str, detail: &str, buttons: &[Button]) {
        let (cx, size) = (W / 2, 220);
        let mut y = 190;
        icons::draw_waking_house(&mut self.canvas, cx - size / 2, y, size, BLACK);
        y += size + 36;
        for (s, px, weight, color) in [(title, 60, Weight::Bold, BLACK), (detail, 34, Weight::Regular, DARK_GRAY)] {
            for line in self.fonts.wrap(s, px, weight, RAIL_X - 200) {
                let (a, d) = self.fonts.line_metrics(px, weight);
                self.fonts.draw_centered(&mut self.canvas, &line, px, weight, cx, y + a, color);
                y += a + d + 6;
            }
            y += 20;
        }
        let n = buttons.len() as i32;
        self.setup_buttons(cx - (n * BUTTON.w + (n - 1) * 32) / 2, 780, buttons);
    }

    fn setup_buttons(&mut self, x: i32, y: i32, buttons: &[Button]) {
        for (i, b) in buttons.iter().enumerate() {
            let r = Rect::new(x + i as i32 * (BUTTON.w + 32), y, BUTTON.w, BUTTON.h);
            let label = match b {
                Button::Cancel => "Cancel",
                Button::Close => "Close",
                Button::Again => "Try again",
            };
            self.canvas.fill_round_rect(r, RADIUS, WHITE);
            self.canvas.stroke_round_rect(r, RADIUS, BORDER, BLACK);
            let baseline = centred_baseline(&self.fonts, r, 40, Weight::Bold);
            self.fonts.draw_centered(&mut self.canvas, label, 40, Weight::Bold, r.x + r.w / 2, baseline, BLACK);
            self.hits.push(Hit { rect: r, tap: Tap::Setup(*b) });
        }
    }
}
