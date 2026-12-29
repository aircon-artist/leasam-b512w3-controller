# Kindle wall controller — technical reference

For a gentle overview and installation walkthrough, see [`kindle-controller/README.md`](../kindle-controller/README.md).

A full-screen touch UI for a jailbroken **Kindle Paperwhite 10th gen (FW 5.16.4)**. It talks only to the aircon board's ESP32-S3, over the USB cable that powers it (protocol: [`aircon-link`](../aircon-link/src/lib.rs); board side: [`esp32-firmware/`](../esp32-firmware/README.md)). Everything it shows comes from the board, which gets the rooms and weather from Home Assistant, and its taps go back to the board. It doesn't need Wi-Fi, and doesn't appear in HA as a device of its own: its diagnostics are published on the board's **Aircon** device.

## Behaviour & features

- **Dashboard** (1448×1072 landscape):
  - **Weather** from the board (which gets it from the *Aircon rooms* blueprint): current conditions, a rain summary and today's high/low.
  - **Next 24 hours:** temperature line and rain bars from the board's hourly forecast, refreshed every 30 min.
  - **Rooms:** up to four temperature chips, each with a sparkline of the last hour. The rooms come from the aircon controller's **Rooms** entity, set up in HA with the *Aircon rooms* blueprint ([`home-assistant-blueprints/aircon_rooms.yaml`](../home-assistant-blueprints/aircon_rooms.yaml)), not in `config.toml`. The board sends each room's last hour of readings (backfilled from HA's recorder after a reboot). A room whose reading is over 5 minutes old shows `--.-°`.
    - In Thermostat mode, tapping a room makes the thermostat follow that room (**Thermostat room** select) with a thick black border. Tapping it again returns to the average of all rooms. Rooms can't be picked in Continuous mode. They can while the thermostat has no temperature, since picking a room that has one is a way out.
  - **Aircon panel:**
    - **Left, status:** a word for what the aircon is doing (`Heating`, `Cooling`, `Fan only`, `Waiting`, `Idle` or `Off`; `Auto` until Auto has picked a direction), with any detail under it. That's the compressor lockout (`MM:SS`, counted down locally and redrawn every 10 s; only the countdown itself gets the occasional cleaning flash), or why the thermostat has switched the unit off (`At set point`, `Near set point`, `No temperature`, `No rooms configured`, or `Auto needs the thermostat`). The temperature the thermostat goes by is at the bottom, with the selected room or "average".
    - **Middle, detail controls:** the set point with −/+, then **Cont** and Low/Medium/High fan speed, then Fan/Heat/Cool/Auto. Cont (continuous) switches the thermostat off, and tapping it again switches it back on. The set point is greyed out in Continuous mode. Auto needs the thermostat, so Cont is greyed out in Auto, and Auto in Continuous mode.
    - **Right:** a full-height On/Off button.
    - **No temperature:** without a fresh temperature to go by (no rooms, stale readings, or the board can't reach HA), the set point and Auto are greyed out. If the thermostat is on at the time, the unit sits idle until you tap Cont (from Auto, pick another mode first) or a room that has a reading. In Continuous mode, Cont can't be tapped until there's a temperature again.
  - **No water flow:** while the board reports no flow, the aircon panel is replaced by a black-framed **ERROR** panel with a sad house icon, "No water flow", and "The aircon is off until the building's water pump is running." No aircon controls can be tapped; room chips still work. Both appearing and clearing trigger a full GC16 flash.
  - **Right-hand column:** menu button (`⋮`), local time (`HH:MM`), battery gauge (filled to charge level, with a bolt while charging from sysfs status rather than `powerd`'s `isCharging`), and "HA offline" while the board can't reach Home Assistant.
- **Taps & e-ink refresh:** taps show their result immediately with a fast DU refresh and send a `set` to the board. The area is redrawn cleanly (GL16) ~1.5 s later. The optimistic state clears once the board reports the new value, or after 8 s; if the board refuses (`ack` with an error) it's undone at once with a notice. Ghosting is tracked in 32 px tiles: an area gets a GC16 flash after 20 partial refreshes (`display.full_refresh_every`), and the whole screen flashes only when over half of it is due. Redraws within a minute that change nothing on screen are skipped.
- **Idle power:** nothing polls.
  - The link thread sleeps in `poll()` on `/dev/ttyGS0`.
  - The UI loop sleeps until the next minute, the next lockout step (10 s boundaries), a pending tap/notice/menu timeout, or its next ping to the board (every 5 s). While the link is up, the board's state heartbeat (every 5 s) also wakes it; a heartbeat that changes nothing on screen doesn't redraw.
  - Battery, charge thresholds and the charger are checked on the minute wake-up. Signals wake the loop through a pipe for immediate shutdown.
- **USB link (`src/esp_link.rs`, `bin/usb-gadget.sh`):** `supervise.sh` swaps the stock `g_mass_storage` gadget for a CDC-ACM serial gadget (VID:PID `1d6b:0104`) through configfs; `stop.sh` swaps it back. The link thread opens `/dev/ttyGS0` non-blocking in raw mode and reopens it if it fails. The link counts as up while the board has said something in the last 15 s; otherwise the screen shows "Can't reach the aircon".
- **Wi-Fi (`src/tablet.rs`):** follows the board's **Tablet Wi-Fi** setting (`lipc-set-prop com.lab126.cmd wirelessEnable`), and turns on by itself after a minute without the link (including at boot, before the board has said anything), so the Kindle stays reachable over SSH. The ⋮ menu's Wi-Fi item asks the board, so HA's switch stays in step.
- **The board's network (`src/wifi.rs`):** once the board has been set up, the Kindle joins the network the board uses rather than the one in Amazon's settings. It stops Amazon's manager (`wifid`), tells `wpa_supplicant` what to join over its control socket, and runs `udhcpc` as `wifid` does. The last network that worked is kept in `/var/local/aircon/wifi.json` (mode 0600). `wifid` gets Wi-Fi back if nothing works (retried every 10 minutes), on exit, and after a crash; none of Amazon's files change. When Wi-Fi is turned off, `wifid` is started again first. It ignores `wirelessEnable` and connects if that goes to 0 before it's listening, so the controller waits for its `cmState` to answer. In case that isn't enough, while Wi-Fi is off, `wlan0` is checked every 30 s, and if it still has a connection and an address, `wirelessEnable` is set to 1 and back to 0 (after four tries in a row, every 10 minutes). Amazon's `wpa_supplicant` takes a network name in hex as the name itself, so it's sent in quotes. `aircon-wall-controller --wifi-test < network.json` tries it for a minute, with a separate process that puts everything back if that goes wrong.
- **Clock:** set from the board's SNTP time when they differ by over 30 s (`clock_settime`, then `hwclock -w`), since with Wi-Fi off nothing else keeps it right.
- **Charge limits (`src/tablet.rs`):** charging pauses at the board's **Tablet charge stop** level and resumes at **Tablet charge start** (default 75 % / 40 %), by clearing and setting the BD71827's charge-enable bit (`CHG_SET1` 0x47 bit 0) through the driver's `registers` file. The 5 V supply stays on throughout, since it carries the link. It's re-applied every minute in case the driver resets it, and charging is turned back on when the controller exits.
- **Charging from the tablet board (`src/charge_guard.rs`):** the board's USB port is current-limited to ~123 mA. The Kindle's ROHM BD71827 charger runs an adaptive input limit that trips on that limit and suspends charging until replugged (while `powerd` still reports "charging"). If the charger is suspended with USB power present on two consecutive minute checks (and the battery isn't full), the controller writes a fixed 100 mA input limit and resets the charger via the driver's `registers` sysfs file, yielding ~+50 mA into the battery. Because turning off the adaptive limit causes the chip to back-feed ~3.8 V onto VBUS when unplugged, a VBUS reading below 4.3 V re-enables the adaptive limit, so VBUS falls away and the driver sees the unplug. That check runs straight away when the link to the board drops (usually the cable coming out), so the charging bolt clears within a second or two, and otherwise once a minute. While charging is paused on purpose, a suspended charger is expected, so the sign of being stuck is the battery draining (average current of -20 mA or below) with power present; the same fix is applied and charging stays paused. This happens when the board sheds its output during a pause. The charger also has a 10-hour safety timer (set by the Kindle's driver), which runs out before the battery fills at this current and leaves it in "battery error" (`CHG_STATE` 0x7F, "Not charging"). It's then reset to start again, but not when it stopped because of temperature, and only again after an hour's charging.
- **Starting up & disconnected screens:** a waking house with "Starting up · Connecting to the aircon" until the board's first `state`, for up to a minute, then "Can't reach the aircon" with when contact was lost. The dashboard returns with the next message.
- **Status to HA:** every minute (and straight away when the link comes up, Wi-Fi changes or charging pauses) the Kindle sends battery level, charging status, battery current, battery temperature, uptime, Wi-Fi state, signal and IP address, whether charging is paused, and its version. The board publishes them as **Tablet …** entities.
- **Menu (`⋮`):** Toggle backlight (`flIntensity`), toggle Wi-Fi (through the board), Set up Wi-Fi (`src/ui/setup.rs`: QR codes for the board's hotspot and setup page, then the result), Exit controller (restores Kindle UI), Reboot (two-tap confirm).
- **Kindle UI lifecycle:** `framework.mode = "stop"` (default) stops `lab126_gui` and pauses X/`blanket`/`kindle_browser` with `SIGSTOP`, roughly halving idle CPU from ~1.0% to ~0.4%. `"coexist"` leaves the UI paused for faster exits. Touch and power button are grabbed, and `preventScreenSaver` keeps the Kindle awake. `supervise.sh` restarts the controller 10 s after any crash.

## Source layout

| Path | Role |
|---|---|
| `src/main.rs` | Startup and event loop |
| `src/display/` | Framebuffer (`mmap`), e-ink refresh via `libfbink` (`build.rs`, `csrc/`), anti-aliased vector canvas (`tiny-skia`), fonts, icons |
| `src/input.rs` | Touchscreen (`evdev`) thread |
| `src/framework.rs` | Stopping/pausing and restoring the Kindle UI |
| `src/esp_link.rs` | The USB serial link to the aircon board |
| `src/tablet.rs` | Wi-Fi control and fallback, charge limits, status for the board, clock sync |
| `src/wifi.rs` | Joining the board's Wi-Fi network in place of `wifid` |
| `src/diagnostics.rs` | Battery, uptime, and Wi-Fi readings |
| `src/charge_guard.rs` | Keeps the Kindle charging from the current-limited USB port |
| `src/ui/` | Screens and touch handling (`mod.rs`), dashboard (`dashboard.rs`), drawing helpers (`draw.rs`) |
| `src/clock.rs` | Local time |
| `kual/aircon-controller/` | KUAL extension, supervisor/stop scripts, USB gadget setup (`bin/usb-gadget.sh`), Library scriptlet (`aircon-controller.sh`), cover (`icon.png`) |
| `kual/aircon-controller/upstart/` | Upstart boot jobs for the controller (`autostart.sh`) and SSH server (`aircon-sshd.conf`) |

## Configuration & previewing on a PC

`config.toml` is optional: `config.example.toml` documents the display, touch, framework and link settings. The `[home_assistant]`, `[device]`, `[dashboard]`, `[aircon]` and `[wifi]` sections of older versions are ignored, with a warning in the log.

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
- **Logs & state:** `/mnt/us/extensions/aircon-controller/controller.log` (set `AIRCON_LOG=debug` in `supervise.sh` for verbose logs).

## Tested on device & known limitations

The HA-era controller was tested on a **Kindle Paperwhite 4 (10th gen, FW 5.16.4)**: touch mapping (no `touch.*` fixes needed), landscape rendering, the menu (open, close, backlight, arming reboot), restoring the Kindle UI on exit (`stop.sh`), boot autostart without X, crash supervision (`kill -9`), and the `autostart.sh` commands.

The USB link version was first run on the same Kindle with the v2 board on 2026-12-21: the gadget swap and enumeration by the ESP32-S3, Wi-Fi control through `lipc` from both HA and the **⋮** menu, setting the clock from the board, the `charge_guard` fix against the board's current limit (about +24 mA with Wi-Fi on), and unplug/replug (the charging bolt clears a second after the link drops, and the link comes back as soon as the cable does: the gadget driver hangs `/dev/ttyGS0` up when the host goes, so `esp_link` reopens it on end-of-file). Still to check: charge pausing through `CHG_SET1` (at the charge-stop level), and what reloads `g_mass_storage` on exit.

- **Exit and Reboot from the menu haven't been tried yet.**
- `display.rotation = 270` flips landscape orientation (touch follows automatically).
- `touch.*`, `display.invert`, waveform, `display.font`, and `framework.pause_processes` are configurable for other Kindle models.
- **KUAL launch:** if menu entries do nothing, check that your KUAL version supports `"params"` in `menu.json`. KUAL wasn't installed on the test Kindle (launched via Library scriptlet or `sh bin/start.sh` over SSH).
- Not yet implemented: automatic night-time backlight dimming.
