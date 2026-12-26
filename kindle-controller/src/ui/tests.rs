use aircon_link::{AVERAGE, AirconState, Fan, Mode, Operation, Room, TabletSettings, Weather};

use super::*;

fn state() -> AirconState {
    AirconState {
        power: true,
        mode: Mode::Cool,
        fan: Fan::Low,
        thermostat: true,
        setpoint: 21.0,
        hysteresis: 0.5,
        deadband: 1.0,
        min_run: 3,
        thermostat_room: AVERAGE.into(),
        compressor: true,
        no_flow: false,
        operation: Operation::Cooling,
        auto_direction: None,
        thermostat_temperature: Some(19.7),
        thermostat_status: "Running".into(),
        lockout: 0,
        wifi: true,
        mqtt: true,
        time: None,
    }
}

fn rooms() -> Vec<Room> {
    vec![
        Room { name: "Lounge".into(), temperature: Some(19.2), history: vec![(600, 18.5), (0, 19.2)] },
        Room { name: "Study".into(), temperature: Some(20.1), history: vec![] },
    ]
}

fn send_state(app: &mut App, f: impl FnOnce(&mut AirconState)) {
    let mut s = state();
    f(&mut s);
    app.on_link_message(ToKindle::State(s));
}

fn app() -> App {
    let mut app = App::new(Fonts::bitmap(), (W, H));
    app.on_link_message(ToKindle::Tablet(TabletSettings::default()));
    app.on_link_message(ToKindle::Rooms { rooms: rooms() });
    send_state(&mut app, |_| {});
    app.render();
    app.pending_update = None;
    app
}

fn centre(r: Rect) -> (i32, i32) {
    (r.x + r.w / 2, r.y + r.h / 2)
}

fn tap(app: &mut App, (x, y): (i32, i32)) -> Option<UiAction> {
    app.on_touch(TouchEvent::Down { x, y })
}

fn has_hit(app: &App, key: Control, value: &str) -> bool {
    app.hits.iter().any(|h| matches!(&h.tap, Tap::Set { key: k, desired } if *k == key && desired == value))
}

/// The hit region that sets `key` to `value`.
fn hit_for(app: &App, key: Control, value: &str) -> Rect {
    app.hits
        .iter()
        .find(|h| matches!(&h.tap, Tap::Set { key: k, desired } if *k == key && desired == value))
        .unwrap_or_else(|| panic!("no hit for {key} = {value}"))
        .rect
}

fn no_hits_for(app: &App, key: Control) -> bool {
    app.hits.iter().all(|h| !matches!(&h.tap, Tap::Set { key: k, .. } if *k == key))
}

/// Pretends the last message from the board came `ago` back.
fn last_heard(app: &mut App, ago: Duration) {
    app.last_msg = Some(Instant::now() - ago);
}

#[test]
fn starts_up_until_the_board_sends_its_state() {
    let mut app = App::new(Fonts::bitmap(), (W, H));
    assert!(matches!(app.screen, Screen::Starting { .. }));
    app.on_link_message(ToKindle::Hello { proto: aircon_link::PROTOCOL_VERSION, fw: "2.0.0".into() });
    assert!(matches!(app.screen, Screen::Starting { .. }), "nothing to show yet");
    app.render();
    assert!(app.hits.is_empty(), "no dashboard controls while starting");
    send_state(&mut app, |_| {});
    assert!(matches!(app.screen, Screen::Dashboard));
    assert_eq!(app.pending_update, Some(Update::Full));
}

#[test]
fn startup_gives_up_after_a_while() {
    let mut app = App::new(Fonts::bitmap(), (W, H));
    assert!(app.next_wakeup() <= STARTUP_TIMEOUT + Duration::from_secs(1));
    app.screen = Screen::Starting { since: Instant::now() - STARTUP_TIMEOUT };
    app.tick();
    assert!(matches!(app.screen, Screen::Disconnected { .. }));
}

#[test]
fn losing_the_link_shows_the_error_and_ignores_controls() {
    let mut app = app();
    assert!(app.link_up());
    let power = hit_for(&app, Control::Power, "OFF");
    // The board's heartbeat keeps the link alive...
    assert!(app.next_wakeup() <= aircon_link::LINK_TIMEOUT + Duration::from_millis(100));
    last_heard(&mut app, aircon_link::LINK_TIMEOUT);
    assert!(!app.link_up());
    app.tick();
    assert!(matches!(app.screen, Screen::Disconnected { .. }));
    assert_eq!(app.pending_update, Some(Update::Full));
    app.render();
    assert!(app.hits.is_empty());
    assert_eq!(tap(&mut app, centre(power)), None);
    // ...and the next message brings the dashboard back.
    send_state(&mut app, |_| {});
    assert!(matches!(app.screen, Screen::Dashboard));
}

#[test]
fn tapping_a_mode_sets_it_optimistically() {
    let mut app = app();
    let heat = hit_for(&app, Control::Mode, "Heat");
    let action = tap(&mut app, centre(heat));
    let Some(UiAction::Set { id, key: Control::Mode, value }) = action else { panic!("expected a set, got {action:?}") };
    assert_eq!(value, "Heat");
    assert!(id > 0);
    assert_eq!(app.effective(Control::Mode).as_deref(), Some("Heat"));
    assert_eq!(app.pending_update, Some(Update::Fast));
    // The board confirms: the optimistic value goes away.
    send_state(&mut app, |s| s.mode = Mode::Heat);
    assert!(app.optimistic.is_empty());
}

#[test]
fn a_refused_set_is_undone_with_a_notice() {
    let mut app = app();
    let high = hit_for(&app, Control::Fan, "High");
    let Some(UiAction::Set { id, .. }) = tap(&mut app, centre(high)) else { panic!() };
    assert_eq!(app.effective(Control::Fan).as_deref(), Some("High"));
    app.on_link_message(ToKindle::Ack { id, ok: false, err: Some("nope".into()) });
    assert_eq!(app.effective(Control::Fan).as_deref(), Some("Low"));
    assert!(app.notice.as_ref().is_some_and(|(t, _)| t.contains("fan speed") && t.contains("nope")));
}

#[test]
fn optimistic_values_time_out() {
    let mut app = app();
    let high = hit_for(&app, Control::Fan, "High");
    tap(&mut app, centre(high));
    app.optimistic.get_mut(&Control::Fan).unwrap().since = Instant::now() - PENDING_TIMEOUT;
    app.tick();
    assert_eq!(app.effective(Control::Fan).as_deref(), Some("Low"));
}

#[test]
fn setpoint_steps_and_power_toggles() {
    let mut app = app();
    let plus = hit_for(&app, Control::Setpoint, "21.5");
    let Some(UiAction::Set { value, .. }) = tap(&mut app, centre(plus)) else { panic!() };
    assert_eq!(value, "21.5");
    app.render();
    // The next tap builds on the optimistic value.
    let plus = hit_for(&app, Control::Setpoint, "22");
    assert!(tap(&mut app, centre(plus)).is_some());
    // Confirmed as 22.0: same value.
    send_state(&mut app, |s| s.setpoint = 22.0);
    assert!(!app.optimistic.contains_key(&Control::Setpoint));

    let power = hit_for(&app, Control::Power, "OFF");
    let Some(UiAction::Set { key: Control::Power, value, .. }) = tap(&mut app, centre(power)) else { panic!() };
    assert_eq!(value, "OFF");
}

#[test]
fn setpoint_stops_at_its_limits() {
    let mut app = app();
    send_state(&mut app, |s| s.setpoint = aircon_link::SETPOINT_MAX);
    app.render();
    assert!(has_hit(&app, Control::Setpoint, "29.5"));
    assert!(!has_hit(&app, Control::Setpoint, "30.5"));
}

#[test]
fn tapping_a_room_selects_it_and_tapping_again_goes_back_to_average() {
    let mut app = app();
    let lounge = hit_for(&app, Control::ThermostatRoom, "Lounge");
    let Some(UiAction::Set { value, .. }) = tap(&mut app, centre(lounge)) else { panic!() };
    assert_eq!(value, "Lounge");
    send_state(&mut app, |s| s.thermostat_room = "Lounge".into());
    app.render();
    assert_eq!(app.selected_room().as_deref(), Some("Lounge"));
    // The selected room has the thick border.
    assert_eq!(app.canvas.pixel(lounge.x + 2, lounge.y + lounge.h / 2), BLACK);
    assert_eq!(hit_for(&app, Control::ThermostatRoom, AVERAGE), lounge);
    hit_for(&app, Control::ThermostatRoom, "Study");
}

#[test]
fn rooms_cant_be_picked_in_continuous_mode() {
    let mut app = app();
    send_state(&mut app, |s| s.thermostat = false);
    app.render();
    assert!(no_hits_for(&app, Control::ThermostatRoom));
}

#[test]
fn no_rooms_means_no_room_chips() {
    let mut app = app();
    app.on_link_message(ToKindle::Rooms { rooms: vec![] });
    app.render();
    assert!(no_hits_for(&app, Control::ThermostatRoom));
}

#[test]
fn continuous_mode_greys_out_the_setpoint() {
    let mut app = app();
    let cont = hit_for(&app, Control::Thermostat, "OFF");
    send_state(&mut app, |s| s.thermostat = false);
    app.render();
    assert!(no_hits_for(&app, Control::Setpoint));
    // The same button goes back to the thermostat.
    assert_eq!(hit_for(&app, Control::Thermostat, "ON"), cont);
}

#[test]
fn without_a_temperature_the_thermostat_is_greyed_out() {
    // Continuous: no way back to the thermostat, but nothing moves.
    let mut app = app();
    let heat = hit_for(&app, Control::Mode, "Heat");
    send_state(&mut app, |s| {
        s.thermostat = false;
        s.thermostat_temperature = None;
    });
    app.render();
    assert!(no_hits_for(&app, Control::Thermostat));
    assert!(no_hits_for(&app, Control::Setpoint));
    assert!(!has_hit(&app, Control::Mode, "Auto"), "Auto needs the thermostat");
    assert_eq!(hit_for(&app, Control::Mode, "Heat"), heat);

    // Thermostat on (so the unit sits idle): no set point, but a way back to Continuous.
    send_state(&mut app, |s| {
        s.thermostat_temperature = None;
        s.thermostat_status = "Idle: no temperature".into();
    });
    app.render();
    assert!(no_hits_for(&app, Control::Setpoint));
    assert!(!has_hit(&app, Control::Thermostat, "ON"));
    let continuous = hit_for(&app, Control::Thermostat, "OFF");
    let Some(UiAction::Set { key: Control::Thermostat, value, .. }) = tap(&mut app, centre(continuous)) else { panic!() };
    assert_eq!(value, "OFF");
    // Rooms can still be picked: one with a reading is another way out.
    hit_for(&app, Control::ThermostatRoom, "Study");

    // In Auto, Continuous isn't allowed: another mode has to be picked first.
    send_state(&mut app, |s| {
        s.mode = Mode::Auto;
        s.thermostat_temperature = None;
    });
    app.render();
    assert!(!has_hit(&app, Control::Thermostat, "OFF"));
    hit_for(&app, Control::Mode, "Heat");
}

#[test]
fn auto_and_continuous_exclude_each_other() {
    // In Auto, Continuous can't be picked, but the other modes can.
    let mut app = app();
    send_state(&mut app, |s| s.mode = Mode::Auto);
    app.render();
    assert!(no_hits_for(&app, Control::Thermostat));
    assert!(has_hit(&app, Control::Mode, "Heat"));

    // In Continuous, Auto can't be picked.
    send_state(&mut app, |s| s.thermostat = false);
    app.render();
    assert!(!has_hit(&app, Control::Mode, "Auto"));
    assert!(has_hit(&app, Control::Thermostat, "ON"));

    // Both at once (it shouldn't happen, but the unit would sit idle): either way out works.
    send_state(&mut app, |s| {
        s.mode = Mode::Auto;
        s.thermostat = false;
    });
    app.render();
    assert!(has_hit(&app, Control::Thermostat, "ON"));
    assert!(has_hit(&app, Control::Mode, "Heat"));

    // With the thermostat on, both can.
    send_state(&mut app, |_| {});
    app.render();
    assert!(has_hit(&app, Control::Mode, "Auto"));
    assert!(has_hit(&app, Control::Thermostat, "OFF"));
}

#[test]
fn auto_direction_shows_in_auto() {
    let mut app = app();
    send_state(&mut app, |s| {
        s.mode = Mode::Auto;
        s.auto_direction = Some(aircon_link::Direction::Heat);
    });
    assert_eq!(app.auto_direction(), Some("Heat"));
    send_state(&mut app, |s| s.auto_direction = Some(aircon_link::Direction::Heat));
    assert_eq!(app.auto_direction(), None, "only in Auto");
}

#[test]
fn idle_reason_replaces_the_lockout_countdown() {
    let mut app = app();
    send_state(&mut app, |s| {
        s.lockout = 161;
        s.thermostat_status = "Idle: at set point".into();
    });
    assert_eq!(app.idle_reason().as_deref(), Some("at set point"));
    assert_eq!(app.lockout_shown(), None);
    send_state(&mut app, |s| s.lockout = 150);
    assert_eq!(app.lockout_shown(), Some(150));
}

#[test]
fn status_says_what_the_aircon_is_doing() {
    use aircon_link::Direction;
    let status = |f: &dyn Fn(&mut AirconState)| {
        let mut app = app();
        send_state(&mut app, f);
        let (word, detail) = app.status_text();
        (word, detail.join(" / "))
    };
    let plain = |word| (word, String::new());
    assert_eq!(status(&|s| s.mode = Mode::Heat), plain("Heating"));
    assert_eq!(status(&|s| s.mode = Mode::Cool), plain("Cooling"));
    assert_eq!(status(&|s| s.mode = Mode::FanOnly), plain("Fan only"));
    assert_eq!(status(&|s| s.power = false), plain("Off"));
    let auto = |dir| status(&move |s: &mut AirconState| (s.mode, s.auto_direction) = (Mode::Auto, dir));
    assert_eq!(auto(Some(Direction::Heat)), plain("Heating"));
    assert_eq!(auto(Some(Direction::Cool)), plain("Cooling"));
    assert_eq!(auto(None), plain("Auto"));
    assert_eq!(status(&|s| s.thermostat_status = "Idle: at set point".into()), ("Idle", "At set point".into()));

    // The compressor only keeps the unit waiting if it's wanted.
    let lockout = "Compressor lockout / 02:50".to_string();
    assert_eq!(status(&|s| s.lockout = 161), ("Waiting", lockout.clone()));
    assert_eq!(status(&|s| (s.lockout, s.mode) = (161, Mode::FanOnly)), ("Fan only", lockout.clone()));
    assert_eq!(status(&|s| (s.lockout, s.power) = (161, false)), ("Off", lockout));

    // Taps show straight away.
    let mut app = app();
    let power = hit_for(&app, Control::Power, "OFF");
    tap(&mut app, centre(power));
    assert_eq!(app.status_text().0, "Off");
}

#[test]
fn lockout_counts_down_from_the_last_value() {
    let mut app = app();
    assert_eq!(app.lockout_shown(), None);
    send_state(&mut app, |s| s.lockout = 161);
    // 161 s left shows as 02:50 and changes to 02:40 in about a second.
    assert_eq!(app.lockout_shown(), Some(170));
    assert!(app.next_wakeup() <= Duration::from_millis(1100));
}

#[test]
fn heartbeats_that_change_nothing_dont_redraw() {
    let mut app = app();
    send_state(&mut app, |s| s.time = Some(1_800_000_000));
    assert_eq!(app.pending_update, None);
    send_state(&mut app, |s| s.fan = Fan::High);
    assert_eq!(app.pending_update, Some(Update::Normal));
}

const NO_FLOW_HEADING: (i32, i32) = (50, 515);

#[test]
fn no_flow_panel_replaces_every_aircon_control() {
    let mut app = app();
    let heat = hit_for(&app, Control::Mode, "Heat");
    let medium = hit_for(&app, Control::Fan, "Medium");
    let power = hit_for(&app, Control::Power, "OFF");
    assert_eq!(app.canvas.pixel(NO_FLOW_HEADING.0, NO_FLOW_HEADING.1), WHITE);

    send_state(&mut app, |s| s.no_flow = true);
    assert!(app.no_flow());
    // Coming up flashes the whole screen.
    assert_eq!(app.pending_update, Some(Update::Full));
    app.render();
    app.pending_update = None;
    assert_eq!(app.canvas.pixel(NO_FLOW_HEADING.0, NO_FLOW_HEADING.1), BLACK);
    // The firmware keeps the whole unit off, so no aircon control can be tapped, not even
    // power; only the rooms in the top half still can.
    assert!(app.hits.iter().all(|h| matches!(&h.tap, Tap::Set { key: Control::ThermostatRoom, .. })));
    for spot in [heat, medium, power] {
        assert_eq!(tap(&mut app, centre(spot)), None);
    }
    assert!(app.optimistic.is_empty());

    // Flow back: the controls return, with another full flash.
    send_state(&mut app, |_| {});
    assert_eq!(app.pending_update, Some(Update::Full));
    app.render();
    assert_eq!(app.canvas.pixel(NO_FLOW_HEADING.0, NO_FLOW_HEADING.1), WHITE);
    hit_for(&app, Control::Mode, "Heat");
}

#[test]
fn room_history_is_placed_by_age() {
    let mut app = app();
    let before = clock::now();
    app.on_link_message(ToKindle::Rooms { rooms: rooms() });
    assert!(app.rooms_at >= before);
    assert_eq!(app.rooms[0].history[0], (600, 18.5));
}

#[test]
fn weather_comes_from_the_board() {
    let mut app = app();
    let hour = aircon_link::ForecastHour { time: 1_800_000_000, temperature: Some(9.5), precipitation: Some(0.4), condition: "rainy".into() };
    app.on_link_message(ToKindle::Weather(Weather { condition: "rainy".into(), temperature: Some(9.4), forecast: vec![hour], age: 0 }));
    assert_eq!(app.weather, Some(("rainy".to_string(), Some(9.4f32 as f64))));
    assert_eq!(app.forecast[0].time, 1_800_000_000.0);
    assert_eq!(app.forecast[0].precipitation, Some(0.4f32 as f64));
}

#[test]
fn menu_toggles_wifi_through_the_board() {
    let mut app = app();
    assert_eq!(tap(&mut app, centre(MENU_BUTTON)), None);
    assert_eq!(app.menu_label(MenuItem::Wifi), "Turn Wi-Fi on");
    let wifi = App::menu_item_rect(1);
    let Some(UiAction::Set { key: Control::TabletWifi, value, .. }) = tap(&mut app, centre(wifi)) else { panic!() };
    assert_eq!(value, "ON");
    assert!(app.is_on(Control::TabletWifi), "shown straight away");
    app.on_link_message(ToKindle::Tablet(TabletSettings { wifi: true, ..TabletSettings::default() }));
    assert!(app.optimistic.is_empty());
    tap(&mut app, centre(MENU_BUTTON));
    assert_eq!(app.menu_label(MenuItem::Wifi), "Turn Wi-Fi off");

    // Without the link there's no one to tell (and Wi-Fi is on anyway).
    last_heard(&mut app, aircon_link::LINK_TIMEOUT);
    assert_eq!(app.menu_label(MenuItem::Wifi), "Wi-Fi: on (no aircon link)");
    assert_eq!(tap(&mut app, centre(wifi)), None);
}

#[test]
fn menu_still_exits() {
    let mut app = app();
    tap(&mut app, centre(MENU_BUTTON));
    assert!(app.menu.is_some());
    assert_eq!(tap(&mut app, centre(App::menu_item_rect(3))), Some(UiAction::Exit));
}

fn setup_msg(stage: aircon_link::SetupStage) -> aircon_link::Setup {
    aircon_link::Setup {
        stage,
        ssid: "Aircon setup".into(),
        password: "abcdefgh2345".into(),
        url: "http://192.168.71.1".into(),
        network: "Home".into(),
        message: None,
    }
}

/// Opens the menu, starts setup, and draws it.
fn app_in_setup() -> App {
    let mut app = app();
    tap(&mut app, centre(MENU_BUTTON));
    assert_eq!(app.menu_label(MenuItem::Setup), "Set up Wi-Fi");
    assert_eq!(tap(&mut app, centre(App::menu_item_rect(2))), Some(UiAction::Setup(true)));
    app.render();
    app
}

fn setup_stage(app: &App) -> Option<aircon_link::SetupStage> {
    app.setup.as_ref()?.state.as_ref().map(|s| s.stage)
}

fn press(app: &mut App, b: setup::Button) -> Option<UiAction> {
    let r = app.hits.iter().find(|h| matches!(&h.tap, Tap::Setup(x) if *x == b)).unwrap_or_else(|| panic!("no {b:?} button")).rect;
    tap(app, centre(r))
}

fn setup_waited(app: &mut App, d: Duration) {
    app.setup.as_mut().unwrap().since = Instant::now() - d;
    app.tick();
    app.render();
}

#[test]
fn setup_follows_the_board() {
    use aircon_link::SetupStage as Stage;
    let mut app = app_in_setup();
    assert!(no_hits_for(&app, Control::Power), "instead of the dashboard");
    let mut last = app.canvas.clone();
    for stage in [Stage::Starting, Stage::Join, Stage::Page, Stage::Trying, Stage::Done] {
        app.pending_update = None;
        app.on_link_message(ToKindle::Setup(setup_msg(stage)));
        assert_eq!(app.pending_update, Some(Update::Full), "{stage:?}");
        app.render();
        assert!(stage == Stage::Starting || last.diff_bounds(&app.canvas).is_some(), "{stage:?}");
        last = app.canvas.clone();
        // The board's usual messages don't end it.
        send_state(&mut app, |_| {});
        assert_eq!(setup_stage(&app), Some(stage));
    }
    app.render();
    assert_eq!(press(&mut app, setup::Button::Close), None);
    assert!(app.setup.is_none());
    app.render();
    assert!(!no_hits_for(&app, Control::Power), "back to the dashboard");
}

#[test]
fn cancelling_setup_tells_the_board_and_stays_cancelled() {
    use aircon_link::SetupStage as Stage;
    let mut app = app_in_setup();
    app.on_link_message(ToKindle::Setup(setup_msg(Stage::Join)));
    app.render();
    assert_eq!(press(&mut app, setup::Button::Cancel), Some(UiAction::Setup(false)));
    // One already on its way, then the board's goodbye.
    for stage in [Stage::Join, Stage::Closed] {
        app.on_link_message(ToKindle::Setup(setup_msg(stage)));
        assert!(app.setup.is_none(), "{stage:?}");
    }
    // Much later, the board says it's still on: show it.
    app.setup_left = Some(Instant::now() - Duration::from_secs(60));
    app.on_link_message(ToKindle::Setup(setup_msg(Stage::Closed)));
    assert!(app.setup.is_none());
    app.on_link_message(ToKindle::Setup(setup_msg(Stage::Join)));
    assert_eq!(setup_stage(&app), Some(Stage::Join));
}

#[test]
fn setup_never_waits_for_ever() {
    use aircon_link::SetupStage as Stage;
    // Old firmware says nothing.
    let mut app = app_in_setup();
    assert!(app.next_wakeup() < Duration::from_secs(16));
    setup_waited(&mut app, Duration::from_secs(15));
    assert_eq!(setup_stage(&app), Some(Stage::Closed));
    assert_eq!(press(&mut app, setup::Button::Again), Some(UiAction::Setup(true)));
    // The board restarts.
    app.on_link_message(ToKindle::Setup(setup_msg(Stage::Page)));
    app.on_link_message(ToKindle::Hello { proto: aircon_link::PROTOCOL_VERSION, fw: "2.1.0".into() });
    assert_eq!(setup_stage(&app), Some(Stage::Closed));
    // Its last word got lost.
    for (stage, secs) in [(Stage::Starting, 120), (Stage::Join, 660), (Stage::Page, 660), (Stage::Trying, 180)] {
        app.on_link_message(ToKindle::Setup(setup_msg(stage)));
        setup_waited(&mut app, Duration::from_secs(secs - 5));
        assert_eq!(setup_stage(&app), Some(stage));
        setup_waited(&mut app, Duration::from_secs(secs));
        assert_eq!(setup_stage(&app), Some(Stage::Closed), "{stage:?}");
    }
    // Results go away.
    setup_waited(&mut app, Duration::from_secs(120));
    assert!(app.setup.is_none());
    // Losing the link ends it.
    let mut app = app_in_setup();
    last_heard(&mut app, aircon_link::LINK_TIMEOUT);
    app.tick();
    assert!(app.setup.is_none() && matches!(app.screen, Screen::Disconnected { .. }));
    assert_eq!(app.menu_label(MenuItem::Setup), "Set up Wi-Fi (no aircon link)");
}

#[test]
fn ha_offline_shows_in_the_rail() {
    let mut app = app();
    let first = app.canvas.clone();
    send_state(&mut app, |s| s.mqtt = false);
    app.render();
    let diff = first.diff_bounds(&app.canvas).expect("the rail changed");
    assert!(diff.x >= W * 3 / 4 && diff.y > MENU_BUTTON.bottom(), "only the rail changed: {diff:?}");
}

#[test]
fn sleeps_until_the_next_minute_or_the_link_timeout() {
    let app = app();
    let wait = app.next_wakeup().as_secs_f64();
    let to_minute = 60.0 - clock::now().rem_euclid(60.0);
    let expected = to_minute.min(aircon_link::LINK_TIMEOUT.as_secs_f64());
    assert!((wait - expected).abs() < 0.2, "{wait} vs {expected}");
}

#[test]
fn countdown_steps() {
    assert_eq!(until_step(161.0, 10.0), 1.0);
    assert_eq!(until_step(160.0, 10.0), 10.0);
    assert_eq!(until_step(7.5, 5.0), 2.5);
}

#[test]
fn values_compare_like_the_board_sends_them() {
    assert!(same_value("21", "21.0"));
    assert!(same_value("on", "ON"));
    assert!(!same_value("Heat", "Cool"));
}

#[test]
fn redraws_within_a_minute_are_identical() {
    // Start 5 s into a minute, then redraw 40 s later: the sparklines and everything else
    // must come out the same, or the e-ink refreshes for nothing.
    clock::test_offset::set(0.0);
    clock::test_offset::set(5.0 - clock::now().rem_euclid(60.0));
    let mut app = app();
    send_state(&mut app, |s| {
        s.lockout = 179;
        s.thermostat_status = "Running".into();
    });
    app.render();
    let first = app.canvas.clone();
    clock::test_offset::set(clock::test_offset::get() + 40.0);
    send_state(&mut app, |s| s.lockout = 138);
    app.render();
    clock::test_offset::set(0.0);
    // 138 s shows as 02:20 rather than 03:00, so only the countdown may differ.
    let diff = first.diff_bounds(&app.canvas).expect("the countdown changed");
    assert!(diff.y >= 480 && diff.h <= 60, "redrew more than the countdown: {diff:?}");
}

/// Renders sample screens to raw 8-bit files for eyeballing the layout on a PC:
/// `PREVIEW_DIR=... PREVIEW_FONT=regular.ttf PREVIEW_BOLD=bold.ttf cargo test preview -- --ignored`
#[test]
#[ignore]
fn preview() {
    use std::path::Path;
    let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
    let font = |var: &str| std::env::var(var).expect(var);
    let fonts = || Fonts::from_files(Path::new(&font("PREVIEW_FONT")), Path::new(&font("PREVIEW_BOLD")));
    let now = clock::now();
    let forecast: Vec<aircon_link::ForecastHour> = (0..30)
        .map(|i| aircon_link::ForecastHour {
            time: ((now / 3600.0).floor() * 3600.0) as i64 + i * 3600,
            temperature: Some((8.0 + 4.0 * ((i as f64 - 6.0) / 24.0 * std::f64::consts::TAU).cos()) as f32),
            precipitation: Some(if (15..22).contains(&i) { [0.6, 1.4, 2.0, 1.8, 1.1, 0.5, 0.2][i as usize - 15] } else { 0.0 }),
            condition: "cloudy".into(),
        })
        .collect();
    let rooms: Vec<Room> = ["Lounge", "Kitchen", "Bedroom 1", "Bedroom 2"]
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let history = (0..13)
                .map(|k| ((3600 - k * 300) as u32, (16.0 + i as f64 * 0.4 + k as f64 * 0.15 + 0.1 * (k as f64 * 1.7).sin()) as f32))
                .collect();
            Room { name: (*n).into(), temperature: Some([19.2, 18.9, 17.4, 18.0][i]), history }
        })
        .collect();

    let shot = |name: &str, f: &dyn Fn(&mut AirconState), connected: bool| {
        let mut app = App::new(fonts(), (W, H));
        app.set_battery(Some(45), true);
        app.on_link_message(ToKindle::Rooms { rooms: rooms.clone() });
        app.on_link_message(ToKindle::Weather(Weather { condition: "cloudy".into(), temperature: Some(9.4), forecast: forecast.clone(), age: 0 }));
        let mut s = AirconState { mode: Mode::Heat, fan: Fan::High, lockout: 161, thermostat_temperature: Some(18.4), ..state() };
        f(&mut s);
        app.on_link_message(ToKindle::State(s));
        if !connected {
            app.screen = Screen::Disconnected { since: now - 300.0 };
        }
        if name == "starting" {
            app.screen = Screen::Starting { since: Instant::now() };
        }
        app.render();
        std::fs::write(Path::new(&dir).join(format!("{name}.raw")), app.canvas.raw()).unwrap();
    };
    let setup = |name: &str, s: Option<aircon_link::Setup>| {
        let mut app = App::new(fonts(), (W, H));
        app.set_battery(Some(45), true);
        app.on_link_message(ToKindle::State(state()));
        app.start_setup();
        if let Some(s) = s {
            app.on_link_message(ToKindle::Setup(s));
        }
        if name == "setup_menu" {
            app.setup = None;
            app.render();
            app.on_touch(TouchEvent::Down { x: centre(MENU_BUTTON).0, y: centre(MENU_BUTTON).1 });
        }
        app.render();
        std::fs::write(Path::new(&dir).join(format!("{name}.raw")), app.canvas.raw()).unwrap();
    };
    {
        use aircon_link::SetupStage as Stage;
        let failed = |stage, why: &str| Some(aircon_link::Setup { message: Some(why.into()), ..setup_msg(stage) });
        setup("setup_menu", None);
        setup("setup_starting", None);
        setup("setup_join", Some(setup_msg(Stage::Join)));
        setup("setup_page", Some(setup_msg(Stage::Page)));
        setup("setup_failed", failed(Stage::Page, "Joined the Wi-Fi, but couldn't find Home Assistant. Enter the MQTT address."));
        setup("setup_trying", Some(setup_msg(Stage::Trying)));
        setup("setup_done", Some(setup_msg(Stage::Done)));
        setup("setup_closed", failed(Stage::Closed, "Turn the aircon off first"));
    }
    shot("dashboard", &|_| {}, true);
    shot("continuous", &|s| {
        s.thermostat = false;
        s.lockout = 0;
    }, true);
    shot("off", &|s| {
        s.power = false;
        s.lockout = 0;
    }, true);
    shot("room_selected", &|s| {
        s.thermostat_room = "Kitchen".into();
        s.thermostat_temperature = Some(18.9);
    }, true);
    shot("idle", &|s| {
        s.thermostat_status = "Idle: at set point".into();
        s.thermostat_temperature = Some(21.0);
    }, true);
    shot("auto", &|s| {
        s.mode = Mode::Auto;
        s.auto_direction = Some(aircon_link::Direction::Heat);
    }, true);
    shot("no_temperature", &|s| {
        s.thermostat_temperature = None;
        s.thermostat_status = "Idle: no temperature".into();
        s.mqtt = false;
    }, true);
    shot("no_flow", &|s| {
        s.no_flow = true;
        s.lockout = 0;
    }, true);
    shot("disconnected", &|_| {}, false);
    shot("starting", &|_| {}, true);
}

/// Renders the Library cover for the scriptlet (`kual/aircon-controller/icon.png`) as a PGM:
/// `PREVIEW_DIR=... PREVIEW_FONT=regular.ttf PREVIEW_BOLD=bold.ttf cargo test scriptlet_icon -- --ignored`,
/// then `magick icon.pgm icon.png`. Use the Kindle's Amazon Ember fonts to match its UI.
#[test]
#[ignore]
fn scriptlet_icon() {
    use std::path::Path;
    let dir = std::env::var("PREVIEW_DIR").expect("PREVIEW_DIR");
    let font = |var: &str| std::env::var(var).expect(var);
    let mut fonts = Fonts::from_files(Path::new(&font("PREVIEW_FONT")), Path::new(&font("PREVIEW_BOLD")));
    let (w, h) = (600, 900);
    let mut c = Canvas::new(w, h);
    c.fill(WHITE);
    c.stroke_round_rect(Rect::new(18, 18, w - 36, h - 36), 28.0, 4.0, BLACK);
    let size = 440;
    let mut y = 120;
    icons::draw_waking_house(&mut c, (w - size) / 2, y, size, BLACK);
    y += size + 60;
    let (a, d) = fonts.line_metrics(104, Weight::Bold);
    fonts.draw_centered(&mut c, "Aircon", 104, Weight::Bold, w / 2, y + a, BLACK);
    y += a + d + 12;
    let (a, _) = fonts.line_metrics(46, Weight::Regular);
    fonts.draw_centered(&mut c, "Wall Controller", 46, Weight::Regular, w / 2, y + a, DARK_GRAY);
    let mut pgm = format!("P5\n{w} {h}\n255\n").into_bytes();
    pgm.extend_from_slice(c.raw());
    std::fs::write(Path::new(&dir).join("icon.pgm"), pgm).unwrap();
}
