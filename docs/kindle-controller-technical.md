# Kindle wall controller — technical reference

For a gentle overview and installation walkthrough, see [`kindle-controller/README.md`](../kindle-controller/README.md).

A full-screen touch UI for a jailbroken **Kindle Paperwhite 10th gen (FW 5.16.4)**. It talks to Home Assistant over the WebSocket API and registers in HA as an **Aircon Wall Controller** device via the built-in `mobile_app` integration.

## Behaviour & features

- **Dashboard** (1448×1072 landscape):
  - **Weather** from a `weather.*` entity: current conditions, a rain summary and today's high/low.
  - **Next 24 hours:** temperature line and rain bars from `weather.get_forecasts`, refreshed every 30 min.
  - **Rooms:** up to four temperature chips, each with a sparkline of the last hour. The rooms come from the aircon controller's **Rooms** entity, set up in HA with the *Aircon rooms* blueprint ([`home-assistant-blueprints/aircon_rooms.yaml`](../home-assistant-blueprints/aircon_rooms.yaml)), not in `config.toml`. History comes from HA's recorder when the room list arrives, then from live updates. The last room list is kept while the aircon is unavailable.
    - In Thermostat mode, tapping a room makes the thermostat follow that room (**Thermostat room** select) with a thick black border. Tapping it again returns to the average of all rooms. Rooms can't be picked in Continuous mode.
  - **Aircon panel:**
    - On/Off button.
    - Compressor lockout chip (`MM:SS`, counted down locally and redrawn every 10 s; only the chip itself gets the occasional cleaning flash).
    - **Idle** chip in place of the lockout chip while the thermostat has switched the unit off (`Idle · at set point`, `Idle · near set point`, `Idle · no temperature`, `Idle · no rooms configured`, or `Idle · Auto needs the thermostat`).
    - Continuous/Thermostat toggle and a set point with −/+ (hidden in Continuous mode), with "Now 21.4° · average" (or the selected room) under it. Controls whose entities HA lacks are omitted.
    - Heat/Cool/Fan/Auto tiles. Unsupported options are greyed out. In Auto, the tile shows `Auto · Heat` or `Auto · Cool`. Auto requires Thermostat mode.
    - Low/Medium/High fan speed.
  - **Aircon unavailable:** if the power entity is `unavailable`, shows "Aircon unavailable" with when it was last seen.
  - **No water flow:** while `binary_sensor.aircon_no_flow` is `on`, the aircon panel is replaced by a black-framed **ERROR** panel with a sad house icon, "No water flow", and "The aircon is off until the building's water pump is running." No aircon controls can be tapped; room chips still work. Both appearing and clearing trigger a full GC16 flash. A missing, `unavailable`, or `unknown` entity counts as flow OK.
  - **Right-hand column:** menu button (`⋮`), local time (`HH:MM`), and battery gauge (filled to charge level, with a bolt while charging from sysfs status rather than `powerd`'s `isCharging`).
- **Taps & e-ink refresh:** taps show their result immediately with a fast DU refresh and send the service call. The area is redrawn cleanly (GL16) ~1.5 s later, and optimistic state clears once HA confirms or after 8 s. Ghosting is tracked in 32 px tiles: an area gets a GC16 flash after 20 partial refreshes (`display.full_refresh_every`), and the whole screen flashes only when over half of it is due. Redraws within a minute that change nothing on screen are skipped.
- **Idle power:** nothing polls.
  - The HA client thread sleeps in `poll()` until HA sends an event, the UI makes a service call, or a ping (every 30 s) or diagnostics update is due.
  - The UI loop sleeps until the next minute, waking more often only for active countdowns (lockout on 10 s boundaries, reconnect on 5 s boundaries, pending tap/notice/menu timeout).
  - Battery and charger are checked on the minute wake-up. Signals wake the loop through a pipe for immediate shutdown.
- **Charging from the tablet board (`src/charge_guard.rs`):** the board's USB port is current-limited to ~123 mA. The Kindle's ROHM BD71827 charger runs an adaptive input limit that trips on that limit and suspends charging until replugged (while `powerd` still reports "charging"). If the charger is suspended with USB power present on two consecutive minute checks (and the battery isn't full), the controller writes a fixed 100 mA input limit and resets the charger via the driver's `registers` sysfs file, yielding ~+50 mA into the battery. Because turning off the adaptive limit causes the chip to back-feed ~3.8 V onto VBUS when unplugged, a VBUS reading below 4.3 V re-enables the adaptive limit so unplugging is detected within a minute. (The optional [`home-assistant-blueprints/tablet_charging.yaml`](../home-assistant-blueprints/tablet_charging.yaml) blueprint is no longer necessary for the Kindle, as the Kindle firmware shuts off battery supply itself.)
- **Starting up & disconnected screens:** shows a waking house with "Starting up" / "Waiting for Wi-Fi" / "Connecting to Home Assistant" for up to a minute before falling back to "Can't reach Home Assistant" with backoff retries (1 s–60 s). Listens for `com.lab126.cmd connectionAvailable` via `lipc-wait-event` to skip backoff as soon as Wi-Fi returns. Pings HA every 30 s so a dead Wi-Fi link is caught within ~50 s.
- **Device in HA:** registers via `mobile_app` with six diagnostic sensors pushed every 5 minutes: battery level (%), charging status (sent immediately on change), battery current (mA), battery temperature (°C), uptime (s), and Wi-Fi signal (dBm).
- **Menu (`⋮`):** Toggle backlight (`flIntensity`), Exit controller (restores Kindle UI), Reboot (two-tap confirm).
- **Kindle UI lifecycle:** `framework.mode = "stop"` (default) stops `lab126_gui` and pauses X/`blanket`/`kindle_browser` with `SIGSTOP`, roughly halving idle CPU from ~1.0% to ~0.4%. `"coexist"` leaves the UI paused for faster exits. Touch and power button are grabbed, and `preventScreenSaver` keeps the Kindle awake. `supervise.sh` restarts the controller 10 s after any crash.

## Source layout

| Path | Role |
|---|---|
| `src/main.rs` | Startup and event loop |
| `src/display/` | Framebuffer (`mmap`), e-ink refresh via `libfbink` (`build.rs`, `csrc/`), anti-aliased vector canvas (`tiny-skia`), fonts, icons |
| `src/input.rs` | Touchscreen (`evdev`) thread |
| `src/framework.rs` | Stopping/pausing and restoring the Kindle UI |
| `src/network.rs` | Wi-Fi status and `lipc-wait-event` reconnect listener |
| `src/ha/` | WebSocket client, entity state tracking, `mobile_app` registration |
| `src/diagnostics.rs` | Battery, uptime, and Wi-Fi readings |
| `src/charge_guard.rs` | Keeps the Kindle charging from the current-limited USB port |
| `src/ui/` | Screens and touch handling (`mod.rs`), dashboard (`dashboard.rs`), drawing helpers (`draw.rs`) |
| `src/clock.rs` | Local time and ISO timestamps |
| `kual/aircon-controller/` | KUAL extension, supervisor/stop scripts, Library scriptlet (`aircon-controller.sh`), cover (`icon.png`) |
| `kual/aircon-controller/upstart/` | Upstart boot jobs for the controller (`autostart.sh`) and SSH server (`aircon-sshd.conf`) |

## Entity discovery, configuration & previewing on a PC

Run on the Kindle to list relevant HA entity IDs for `config.toml`:

```bash
/mnt/us/extensions/aircon-controller/bin/aircon-wall-controller --list-entities
```

The `[dashboard]` and `[aircon]` sections of `config.example.toml` document every option. The `[aircon]` defaults match the IDs HA gives the controller's entities, and with `aircon.device` set they're found on the device even if HA renames them. Controls whose entities HA lacks are left out. If the mode select's option names differ from `Heat` / `Cool` / `Fan only` / `Auto`, set them in `[aircon.mode_options]`. `aircon.no_flow` defaults to `binary_sensor.aircon_no_flow`. `[[dashboard.rooms]]` from older versions is ignored (with a warning in the log) since rooms are now configured in HA.

Render sample screens on a PC without a Kindle (raw 8-bit 1448×1072 files):

```bash
PREVIEW_DIR=/tmp/preview PREVIEW_FONT=regular.ttf PREVIEW_BOLD=bold.ttf cargo test preview -- --ignored
```

Render the Library cover icon (`icon.pgm`), convert with `magick icon.pgm icon.png`, and copy to `kual/aircon-controller/` (use the Kindle's `/usr/java/lib/fonts/Amazon-Ember-{Regular,Bold}.ttf` to match its UI):

```bash
PREVIEW_DIR=/tmp/preview PREVIEW_FONT=regular.ttf PREVIEW_BOLD=bold.ttf cargo test scriptlet_icon -- --ignored
```

## Build notes

- Builds static musl (`armv7-unknown-linux-musleabihf`) linked with `rust-lld`, so it doesn't depend on the Kindle's libc.
- Zig 0.17.x only compiles [FBInk](https://github.com/NiLuJe/FBInk) (git submodule in `vendor/FBInk`, pinned to v1.25.0). `build.rs` uses `zig` from `PATH` or the `ZIG` environment variable, and refuses other Zig series.
- Host builds (`cargo test`) skip FBInk and don't need Zig.

## Upstart boot jobs & background activity

- **Autostart (`autostart.sh install`):** installs `upstart/aircon-controller.conf` and patches `/etc/upstart/x_prelaunch.conf` (backup saved as `upstart/x_prelaunch.conf.orig`) so neither X nor the Kindle UI starts at boot. Supports `disable`, `enable`, and `uninstall`. If the binary or `config.toml` is missing, it falls back to starting the Kindle UI.
- **SSH at boot (`upstart/aircon-sshd.conf`):** keeps dropbear running on port 22. Install with `mntroot rw`, `cp aircon-sshd.conf /etc/upstart/`, `mntroot ro`, and start with `initctl start aircon-sshd`.
- **Kindle cron jobs:** `tinyrot` and `loginfo` run every 15 minutes; leave them enabled so `/var/log` (RAM disk) doesn't fill up.
- **Logs & state:** `/mnt/us/extensions/aircon-controller/controller.log` (set `AIRCON_LOG=debug` in `supervise.sh` for verbose logs). Delete `state.json` to re-register as a new HA device.

## Tested on device & known limitations

Tested on **Kindle Paperwhite 4 (10th gen, FW 5.16.4)** with HA 2026.10.4: HA WebSocket + `mobile_app` registration, touch mapping (no `touch.*` fixes needed), landscape rendering, menu (open, close, backlight, arming reboot), restoring Kindle UI on exit (`stop.sh`), boot autostart without X, crash supervision (`kill -9`), and `autostart.sh` commands.

- **Exit and Reboot from the menu haven't been tried yet.**
- `display.rotation = 270` flips landscape orientation (touch follows automatically).
- `touch.*`, `display.invert`, waveform, `display.font`, and `framework.pause_processes` are configurable for other Kindle models.
- **KUAL launch:** if menu entries do nothing, check that your KUAL version supports `"params"` in `menu.json`. KUAL wasn't installed on the test Kindle (launched via Library scriptlet or `sh bin/start.sh` over SSH).
- Not yet implemented: HTTPS / `wss://` (plain `http://` on LAN only), and automatic night-time backlight dimming.
