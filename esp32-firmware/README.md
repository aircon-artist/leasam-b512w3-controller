# Aircon firmware (v2 board, ESP32-S3)

> **⚠️ Use at your own risk.** See the [top-level safety notice](../README.md#safety).

Rust firmware for the [v2 board](../v2/README.md)'s ESP32-S3-MINI-1-N8. It replaces the Arduino sketch in [`replacement-board/firmware/`](../replacement-board/firmware/), which only ran on the v1 boards.

It does three jobs:

- **Runs the aircon.** It sends the unit its control frame from power-up, runs the thermostat, the compressor lockout and the flow interlock. None of that needs the network.
- **Talks to Home Assistant** over MQTT discovery as the **Aircon** device. The entities and their ids are the same as the Arduino sketch's, so HA keeps their history. HA also sends it the weather and the rooms' recent history over MQTT, for the Kindle (see [Weather and history](#weather-and-history)).
- **Talks to the Kindle** over USB. The S3 is the USB host and the Kindle is a CDC-ACM serial gadget. The board sends everything the Kindle shows, and the Kindle sends taps back. The Kindle can therefore control the aircon with its own Wi-Fi off, and with the board's Wi-Fi down. Only the thermostat needs the network, because the room temperatures come from HA.

The control logic lives in [`aircon-control`](../aircon-control/) and the link protocol in [`aircon-link`](../aircon-link/). Both are plain Rust crates, tested on a PC (`cargo test -p aircon-control -p aircon-link` at the top of the repo). This crate is the hardware and network glue around them.

## Building

You need:
- **The `esp` Rust toolchain** (Xtensa) from [espup](https://github.com/esp-rs/espup): `cargo install espup ldproxy espflash`, then `espup install`. Load its environment before building (`. $HOME/export-esp.ps1` on Windows, `. $HOME/export-esp.sh` elsewhere).
- **Python 3.** esp-idf-sys downloads ESP-IDF v5.5.5 into `~/.espressif` on the first build, which takes a while.

Copy `secrets.example.toml` to `secrets.toml` (git ignores it) and fill it in (see [Settings](#settings)). Then:

```sh
cd esp32-firmware
cargo build --release
```

On Windows, esp-idf-sys refuses long build paths. Put the target directory somewhere short first:

```powershell
$env:CARGO_TARGET_DIR = "C:\afw"
```

### Known toolchain bug

The Xtensa LLVM backend can't compile a float constant pool ([esp-rs/rust#282](https://github.com/esp-rs/rust/issues/282)). serde_json's `f32` parser makes one, so anything the firmware *deserializes* must read `f32` fields through `aircon_control::de_f32`, which reads an `f64` and narrows it. If you see `Cannot select: ... XtensaISD::PCREL_WRAPPER TargetConstantPool`, look for a new `f32` field in something deserialized.

## Flashing

The first time, connect the board's `J3` serial pads (pad 3 `BOOT`, 4 `TXD0`, 5 `RXD0`, 6 `EN`, plus 2 `GND`) and run:

```sh
cargo run --release            # espflash flash --monitor, with partitions.csv
```

After that, update over the air. Save an image, serve it over HTTP, then send its URL:

```sh
espflash save-image --chip esp32s3 --partition-table partitions.csv \
    $CARGO_TARGET_DIR/xtensa-esp32s3-espidf/release/aircon-firmware aircon.bin
python -m http.server 8000
mosquitto_pub -h <broker> -t aircon_<mac>/ota/set -m http://<your-pc>:8000/aircon.bin
```

The board reboots into the new image. Rollback is on: an image that hasn't reached MQTT after 5 minutes (with the aircon off), or by its first reboot, is rolled back to the previous one. This needs the bootloader built with this project, not the one bundled with `espflash`.

## Settings

The board keeps its Wi-Fi and MQTT settings in its own flash (NVS). `secrets.toml` only supplies them to a board that has none saved yet: once it has reached MQTT with the built-in ones, it saves them. After that:

- Updates don't need them built in. Without a `secrets.toml`, the firmware builds without any.
- **Changing them in `secrets.toml` has no effect on that board.** To make it use the built-in ones again, erase the saved ones over serial: `espflash erase-region 0x9000 0x6000`. That also resets the thermostat and room settings.
- Firmware 2.0.1 and older ignores the saved ones, and needs its own built in.

The board can also try new settings while it's running. It only saves them if they get it to the MQTT broker; if not, or if it restarts first, it goes back to the old ones.

### From a phone

On the Kindle, **⋮ → Set up Wi-Fi** changes them without a computer:

1. The board starts a hotspot, *Aircon setup*, with a new random password each time. The Kindle shows a QR code to join it, then one for the setup page.
2. On the page, pick the network and enter its password. Under **Home Assistant (MQTT)** you can change the broker's address and login. If the address is empty, the board uses the old broker if it answers, or else looks for Home Assistant on the new network (mDNS) and tries port 1883 there. A broker on another machine needs its address typed in.
3. The board tries the settings and shows the result on the Kindle and, if the phone is still on the hotspot, on the page.

The hotspot goes off after setup, on **Cancel**, or after 10 minutes. It only starts with the aircon off, and goes off if the aircon turns on or the supply drops: its power use has only been measured with the aircon off. The page is plain HTTP, but only on the hotspot, which is encrypted (WPA2).

The board also tells the Kindle its Wi-Fi network once the settings are saved. The Kindle ignores that unless `[wifi] from_board` is set in its config.

### Weather and history

These come over MQTT from the [Aircon rooms blueprint](../home-assistant-blueprints/README.md), and need nothing here. The `ha_*` and `weather_entity` settings are for setups with an older version of it: the board then fetches them from HA's REST API. They're only ever built in.

| Key | |
|---|---|
| `wifi_ssid`, `wifi_password` | |
| `mqtt_host`, `mqtt_port`, `mqtt_user`, `mqtt_password` | Port defaults to 1883. |
| `ha_url`, `ha_token` | Home Assistant's address (an IP address is safest) and a long-lived access token. Only for an older blueprint; leave them out otherwise. |
| `weather_entity` | e.g. `weather.forecast_home`. |

## Home Assistant

These are in addition to the Arduino sketch's entities:

| Entity | |
|---|---|
| **Tablet Wi-Fi** (switch) | Turns the Kindle's Wi-Fi on or off. It shows the Kindle's real state, and is unavailable while the link is down. The Kindle's ⋮ menu has the same toggle. |
| **Tablet charge start / stop** (numbers, config) | The Kindle charges at or below *start* (default 40 %) and pauses at or above *stop* (default 75 %). The 5 V output stays on throughout, because it carries the USB link. |
| **Tablet battery, charging, current, battery temperature, uptime, Wi-Fi signal, software version** | From the Kindle, every minute. **Tablet charging** says `Paused` while the Kindle is holding off. |
| **Tablet link** (connectivity), **Tablet link reconnects** | The link counts as up while the Kindle has said something in the last 15 s. |
| **Tablet power cycles** | See below. |
| **Firmware version** | |

The Kindle no longer appears in HA as a device of its own. Delete its old *Aircon Wall Controller* `mobile_app` device, and any automation made from the old *Tablet charging* blueprint.

## How it fits together

| Thread | Does |
|---|---|
| `tx` (priority 20) | Sends the frame every 450 ms with RMT (1 µs ticks). It reads the bits from an atomic, so nothing else can hold it up. |
| `sampler` (15) | Reads AUX, VRES and the tablet output at ~1 kHz. Every 10 ms it runs the tablet output's load shedding (VRES < 13 V for 75 ms switches it off) and checks the TPS2553's current-limit flag. Every second it sends the AUX mean to the main loop for the flow interlock. |
| USB host tasks (C, `components/usb_link`) | ESP-IDF's USB host library and `usb_host_cdc_acm` driver. They open the Kindle (`1d6b:0104`) whenever it's plugged in, and pass bytes and connect/disconnect events to Rust. |
| `setup`, `setup_page`, `find_broker` | Only while Wi-Fi is being set up. The first turns the hotspot on and off and checks the supply every 10 ms, the second is the web page, and the third looks for the MQTT broker. |
| `ha_rest` | Only if `ha_url` is set, and no weather has come over MQTT lately. Fetches the weather every 30 minutes (2 minutes after a failure) and the rooms' last 75 minutes of history whenever the room list changes. |
| main | Owns the controller. Handles MQTT messages, the Kindle's messages and the above, publishes changes, sends the Kindle its state at least every 5 s, and runs the watchdogs. |

### Watchdogs

- **Wi-Fi.** After a minute without Wi-Fi it restarts the radio. After 5 minutes it reboots, but only while the aircon is off, because a reboot turns it off and locks the compressor out. The Kindle carries on controlling it either way.
- **Kindle link.** If the tablet output is on but the link isn't up after 30 s, the output is switched off for half a second so the Kindle sees a fresh plug-in. It waits twice as long each time it tries, up to 10 minutes.
- **Main loop.** The task watchdog reboots the board if the loop stalls for 30 s.

### The link

The link is newline-delimited JSON. [`aircon-link`](../aircon-link/src/lib.rs) has the details. In outline:
- **The board sends:** `hello`, `tablet` (Wi-Fi and charge settings), `state` (on change, and at least every 5 s), `rooms`, `weather`, `setup` (how far setting up Wi-Fi has got), `wifi` (the network it uses, with its password), and `ack` for each `set`.
- **The Kindle sends:** `set` for each tap (the same names and values as the MQTT command topics), `status` every minute, `setup` to start or stop setting up Wi-Fi, and `ping` every 5 s.
- **Clock.** `state` carries the board's SNTP time, and the Kindle sets its clock from it.
- **Ages, not timestamps.** The forecast and the room history are sent as ages, so they work before the board knows the time.
