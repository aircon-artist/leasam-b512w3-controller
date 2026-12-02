# Replacement Boards & ESP32 Firmware

> **⚠️ Use at your own risk — Licensed electrician required in Australia.** These boards wire directly into the aircon's relay module in the internal aircon cupboard. Under **AS/NZS 3000 (Wiring Rules)** and Australian state and territory electrical safety laws, fixed wiring and mains-connected appliance installation work **must be performed by a licensed electrician**. Always isolate the aircon at the isolator before touching any wiring, and never connect the original wall pad and this board at the same time. See the [top-level safety notice](../README.md#safety).

This folder contains the hardware and firmware that take over from the original Leasam B512W3 wall pad:

1. **ESP32 aircon controller board** (`kicad/esp32-board/`) — Sits inside the internal aircon cupboard next to the relay module. It connects to the module's `POWER`, `COMMON`, and `AUX` terminals, reproduces the exact pulse frames the original wall pad sent, monitors the building's water-flow interlock, runs a thermostat, and connects to Home Assistant over Wi-Fi (MQTT). It also sends switched, current-limited power up the old in-wall cable.
2. **Kindle power board** (`kicad/tablet-board/`) — Sits behind the wall mount at the other end of the old in-wall cable. It steps the cable voltage down to a current-limited 5 V USB-A output to trickle-charge the Kindle without exceeding the original wall pad's power draw.
3. **ESP32 firmware** (`firmware/`) — A single Arduino sketch that drives the relay module, exposes controls and diagnostics to Home Assistant via MQTT auto-discovery, and manages the Kindle power output.
4. **3D-printable cupboard enclosure** (`case/`) — A snap-fit tray and lid for the ESP32 board.

## Setup instructions

### 1. Fabricate and assemble the PCBs

- Open `kicad/esp32-board/` and `kicad/tablet-board/` in KiCad to plot Gerbers and drill files for your fab (each project's `production/` folder already includes the BOM and component placement files for assembly).
- On the **Kindle power board** (`tablet-board`), solder jumper **JP1** closed if you are powering a Kindle Paperwhite (it tells the Kindle the port is a dedicated charger).

### 2. Configure and flash the firmware

1. Copy `firmware/secrets.example.h` to `firmware/secrets.h` (git-ignored) and fill in your Wi-Fi credentials, MQTT broker details, and OTA update password.
2. Install the **ESP32** board package (tested with Arduino-ESP32 **3.3.12**) and the **PubSubClient** library in Arduino IDE or `arduino-cli`.
3. Select **ESP32C3 Dev Module** (`esp32:esp32:esp32c3`) and open `firmware/firmware.ino`.
4. For the first flash, connect a 3.3 V USB-UART adapter to `J_PROG` (`GND`, `RXD0`, `TXD0` — leave `3V3` unconnected and power the board from a bench supply or `J_MOD`). Hold `IO9` to `GND`, briefly tap `EN` to `GND`, release `IO9`, and upload.
5. Future firmware updates can be pushed over Wi-Fi via ArduinoOTA (`aircon`).

### 3. Bench-test before installing

Before connecting anything to the aircon, verify VRES charging, Wi-Fi/MQTT, pulse waveforms, tablet output load-shedding/fault trip, and the 5 V USB current limit on the bench. Follow the step-by-step checklist in [`docs/replacement-board-technical.md`](../docs/replacement-board-technical.md#4-bench-bring-up).

### 4. Connect to Home Assistant

1. Make sure Home Assistant has the **MQTT** integration enabled and pointing at the same broker configured in `secrets.h`.
2. Once the ESP32 boots and joins Wi-Fi, an **Aircon** device appears automatically under *Settings → Devices & services → MQTT* with Power, Mode, Fan speed, Thermostat, and Tablet output controls.
3. Import the *Aircon rooms* blueprint in [`../home-assistant-blueprints/`](../home-assistant-blueprints/) to feed room temperatures to the thermostat.

### 5. Enclose and install

> **⚠️ Australia:** Connecting these boards to the relay module and in-wall cable is regulated electrical work under **AS/NZS 3000 (Wiring Rules)** and state/territory electrical safety legislation — **this installation must be performed by a licensed electrician**.

1. Print the snap-fit enclosure in [`case/`](case/) to protect the ESP32 board inside the aircon cupboard.
2. Turn the aircon **off at the isolator**. At the wall, disconnect and remove the original Leasam wall pad from the in-wall cable. In the aircon cupboard, remove the other end of that in-wall cable from the relay module's `POWER`, `COMMON`, and `AUX` terminals.
3. Run **short lengths of wire** (a few centimetres long, kept physically brief) from the relay module's `POWER`, `COMMON`, and `AUX` terminals to `J_MOD` on the ESP32 board (pin 1 `POWER`, pin 2 `COMMON`, pin 3 `AUX`).
4. Reuse two conductors of the old in-wall cable (for example, the old `POWER` and `COMMON` conductors; insulate the unused `AUX` conductor at both ends) to connect `J_TAB` on the ESP32 board (pin 1 `OUT+`, pin 2 `GND`) to `J_IN` (`J1`) on the Kindle power board at the wall (pin 1 `+`, pin 2 `GND`). Label both ends and verify end-to-end continuity (`OUT+` → `J_IN` pin 1, `GND` → `J_IN` pin 2) with a multimeter before turning the isolator back on.

## Detailed technical documentation

If you want to understand the circuit design, power budget, bench bring-up procedure, or build a breadboard prototype first:

- [`docs/replacement-board-technical.md`](../docs/replacement-board-technical.md) — Power budget, block diagrams, current limiters, pinouts, flow interlock, thermostat logic, and bench bring-up tests.
- [`docs/breadboard-prototype.md`](../docs/breadboard-prototype.md) — How to test the protocol on a breadboard with common parts before ordering PCBs.
- [`docs/design-changes.md`](../docs/design-changes.md) — Hardware revision log and part-selection notes.
- [`docs/leasam-b512w3-notes.md`](../docs/leasam-b512w3-notes.md) — Reverse-engineering notes for the original Leasam B512W3 wall pad.
