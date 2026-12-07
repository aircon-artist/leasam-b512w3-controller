# v2 change: direct USB link between the ESP32 and the Kindle

Handoff spec for updating the v2 schematic, netlist, designator list and docs, plus an outline of the firmware work that goes with it.

> **Status (2026-12-07):** the schematic, netlist, designators list, BOM and docs are updated, with these differences: the USBLC6-2SC6 (`U5`) and the not-fitted caps (`C22`/`C23`) were left out; the connector-side nets are named `J2_DN`/`J2_DP` (not `USB_DN_CONN`/`USB_DP_CONN`); and `JP1`, an open solder jumper between `J2_DN` and `J2_DP`, was added as a fallback to restore the DCP short. `R24`/`R25` are fitted as `0 Ω` (`C21189`). 35 nets in total. The PCB has since been re-placed and routed for the S3. `J3`'s pins were then reordered to `3V3, GND, BOOT, TXD0, RXD0, EN`; the tables below show the new `J3` pins.
>
> **Software (2026-12-07):** implemented, with a wider scope than section 4 below: the Kindle no longer talks to Home Assistant at all and gets everything (state, rooms, weather) over the link. See [`esp32-firmware/README.md`](../esp32-firmware/README.md) and [`docs/kindle-controller-technical.md`](../docs/kindle-controller-technical.md). Sections 3–4 are kept as the original plan. Not yet tried on hardware.

## Goal and decisions

Today the Kindle and the ESP32 only talk through Home Assistant over Wi-Fi. This change adds a direct USB data link through the existing `J2` micro-USB plug, so the aircon can still be controlled from the Kindle when Wi-Fi or Home Assistant is down.

| Decision | Choice | Why |
|---|---|---|
| USB host | **ESP32** | The Kindle's USB controller is device-only. Its device tree has `dr_mode: peripheral`, the kernel has no `CONFIG_USB_OTG` and no extcon, and the `ci_hdrc.0` role is `gadget`. Making the Kindle a host would need a custom device tree on a signed-boot device. |
| USB device | **Kindle**, as a CDC-ACM serial gadget (`/dev/ttyGS0`) | The kernel has `libcomposite`, `usb_f_acm`, `u_serial` and `CONFIG_USB_CONFIGFS_ACM=y`. CDC-ACM is a standard class with a ready-made ESP-IDF host driver. |
| MCU | **ESP32-S3-MINI-1-N8** replaces ESP32-C3-MINI-1-N4 | The C3's native USB is a fixed device-only Serial/JTAG port and can't be a host. The S3 has a USB OTG controller (full speed) on GPIO19/20. The S2-MINI-1 also has OTG, but its datasheet (v1.6) marks every variant NRND or end-of-life. |
| Module variant | **-N8** (8 MB quad flash, no PSRAM) | The firmware doesn't need PSRAM, and -N8 leaves GPIO26 free (-N4R2 uses it for PSRAM). The module contains an ESP32-S3FN8. Use the module, not the bare chip: it brings the crystal, RF matching, antenna and radio certification. |
| Power | VBUS still comes from `U3` (TPS2553) | That's already correct for the host side. The power budget was reviewed: the S3 adds only ~3–5 mA at the ~16 V input, against ~15–20 mA of headroom below limiter 1's ~105 mA. |

Out of scope for this change: input-current monitoring (INA226). It was discussed and deferred.

Source: ESP32-S3-MINI-1 & MINI-1U datasheet v1.7 (pin table 3-1, strapping table 4-1, peripheral schematic figure 9-1).

---

## 1. Electrical changes

### 1.1 Summary

1. Replace `U4` with an ESP32-S3-MINI-1-N8, using a new project-local symbol and the `PCM_Espressif:ESP32-S3-MINI-1` footprint.
2. Remap every `U4` net to S3 pads (table in 1.3).
3. Remove the D+/D− short on `J2`. Route D−/D+ through `R24`/`R25` (0 Ω, 0603) to S3 pads 23/24 (GPIO19/GPIO20).
4. Add `U5` USBLC6-2SC6 ESD protection on D+/D−, close to `J2`.
5. Add `C22`/`C23` as **not-fitted** 0603 footprints from D−/D+ to GND, matching the caps marked "TBD" in Espressif's reference.
6. Move `R18` (10 kΩ) from the C3's IO2 strap to the S3's IO0 boot strap (`BOOT` net).
7. Delete `R19` (C3-only IO8 strap pull-up).
8. Leave `J2` pin 4 (ID) unconnected, as it is now.

### 1.2 New and changed parts

| Ref | Value / part | Footprint | LCSC | Fit | Notes |
|---|---|---|---|---|---|
| U4 | ESP32-S3-MINI-1-N8 | `PCM_Espressif:ESP32-S3-MINI-1` | C2913206 | Yes | Replaces ESP32-C3-MINI-1-N4 (C2838502). 15.4 × 20.5 × 2.4 mm, 65 pads. |
| R24 | 0 Ω | `Resistor_SMD:R_0603_1608Metric` | C21189 | Yes | USB D− series. Placeholder: can be swapped for 22 Ω if bench testing shows ringing or EMI. |
| R25 | 0 Ω | `Resistor_SMD:R_0603_1608Metric` | C21189 | Yes | USB D+ series, as R24. |
| U5 | USBLC6-2SC6 | `Package_TO_SOT_SMD:SOT-23-6` | C7519 | Yes (recommended; may be left off) | ESD protection on D+/D−. Use KiCad's `Power_Protection:USBLC6-2SC6` symbol. |
| C22 | DNP | `Capacitor_SMD:C_0603_1608Metric` | — | **No** | D− to GND, footprint only. Mark DNP in the BOM. |
| C23 | DNP | `Capacitor_SMD:C_0603_1608Metric` | — | **No** | D+ to GND, footprint only. Mark DNP in the BOM. |
| R18 | 10k (unchanged part) | unchanged | C25804 | Yes | **Moves** to the IO0 / `BOOT` net (pull-up to 3V3). |
| R19 | — | — | — | **Delete** | Was the C3's IO8 strap pull-up. |

The LCSC numbers were checked against LCSC product page titles on 2026-12-07: C2913206 = ESPRESSIF ESP32-S3-MINI-1-N8, C7519 = ST USBLC6-2SC6, C21189 = UNI-ROYAL 0603WAF0000T5E. The 0 Ω value of C21189 comes from the part number and wasn't shown on the page. Confirm stock before ordering.

All other parts are unchanged, including `R17`/`C19` (EN RC, 10 kΩ/1 µF, which matches Espressif's recommendation), `C10`/`C18`/`C11` (3V3 decoupling at the module's 3V3 pad, which matches Espressif's 22 µF + 0.1 µF), `R16`, `U3` and its dividers, and `J2`'s footprint.

### 1.3 U4 net map (C3-MINI-1 → S3-MINI-1)

| Net | Old U4 pad (C3 GPIO) | **New U4 pad (S3 GPIO, function)** | Notes |
|---|---|---|---|
| 3V3 | 3 | **3** | |
| GND | 1, 2, 11, 14, 36–53 | **1, 2, 42, 43, 46–65** | 46–65 includes the centre pad |
| EN_ESP | 8 (EN) | **45 (EN)** | R17 pull-up, C19 to GND, J3.6 |
| BOOT | 23 (IO9) | **4 (IO0)** | J3.3. R18 10k pull-up to 3V3 (moved, see 1.4) |
| RXD0 | 30 (IO20) | **40 (RXD0 / GPIO44)** | J3.5 |
| TXD0 | 31 (IO21) | **39 (TXD0 / GPIO43)** | J3.4 |
| VBUS_SENSE | 13 (IO1) | **5 (IO1, ADC1_CH0)** | |
| AUX_SENSE | 12 (IO0) | **6 (IO2, ADC1_CH1)** | |
| VSENSE | 6 (IO3) | **8 (IO4, ADC1_CH3)** | IO3 skipped because it's the JTAG-source strap |
| TX_GPIO | 18 (IO4) | **9 (IO5)** | RMT output to R3 |
| TAB_EN_GPIO | 19 (IO5) | **10 (IO6)** | R16 still holds U3 off at reset |
| USB_FAULT | 20 (IO6) | **11 (IO7)** | Firmware enables the internal pull-up |
| USB_DN (new) | — | **23 (IO19, USB_D−)** | via R24 |
| USB_DP (new) | — | **24 (IO20, USB_D+)** | via R25 |
| (strap) Net-(U4-IO2) | 5 (IO2) + R18 | **deleted** | R18 moves to BOOT |
| (strap) Net-(U4-IO8) | 22 (IO8) + R19 | **deleted** | R19 deleted |

All S3 pads not listed above are not connected. In particular, leave these open:
- **IO3 (pad 7):** JTAG-source strap, floating by default.
- **IO45 (pad 41):** VDD_SPI voltage strap. Its internal pull-down selects 3.3 V, which is correct for -N8.
- **IO46 (pad 44):** boot-mode / ROM-print strap. Its internal pull-down gives a normal boot.
- **IO26 (pad 26).**

All three analogue inputs stay on ADC1 (GPIO1–10), which works while Wi-Fi is active. Their dividers are unchanged and stay under ~2.1 V.

### 1.4 New and changed nets (complete)

| Net | Members |
|---|---|
| USB_DN_CONN (new) | J2.2, R24.1, U5.1, U5.6, C22.1 |
| USB_DP_CONN (new) | J2.3, R25.1, U5.3, U5.4, C23.1 |
| USB_DN (new) | R24.2, U4.23 |
| USB_DP (new) | R25.2, U4.24 |
| VBUS (changed) | C16.1, J2.1, R22.1, U3.6, **U5.5** |
| GND (changed) | add **U5.2, C22.2, C23.2**. U4 GND pins become 1, 2, 42, 43, 46–65 |
| BOOT (changed) | J3.3, **U4.4**, **R18.1** |
| 3V3 (changed) | R18.2 stays; **R19.2 removed**; U4.3 |
| EN_ESP (changed) | C19.1, J3.6, R17.2, **U4.45** |
| RXD0 / TXD0 (changed) | J3.5, **U4.40** / J3.4, **U4.39** |
| VBUS_SENSE (changed) | C20.1, R22.2, R23.1, **U4.5** |
| AUX_SENSE (changed) | C17.1, R20.2, R21.1, **U4.6** |
| VSENSE (changed) | C6.1, R10.1, R9.2, **U4.8** |
| TX_GPIO (changed) | R3.1, **U4.9** |
| TAB_EN_GPIO (changed) | R16.1, U3.3, **U4.10** |
| USB_FAULT (changed) | U3.4, **U4.11** |
| Net-(J2-D+) | **deleted** (the D+/D− short) |
| Net-(U4-IO2) | **deleted** |
| Net-(U4-IO8) | **deleted** |

The net count goes from 34 to 35: 3 deleted, 4 added.

USBLC6-2SC6 pinout (SOT-23-6): 1 = I/O1, 2 = GND, 3 = I/O2, 4 = I/O2, 5 = VBUS, 6 = I/O1. Pins 1 and 6 are the same channel, as are 3 and 4.

### 1.5 New symbol: ESP32-S3-MINI-1 (project-local, `aircon-v2.kicad_sym`)

Follow the style of the existing `ESP32-C3-MINI-1` symbol (function-grouped, NC pins marked no-connect). Pad → name, from datasheet table 3-1:

| Pads | Name |
|---|---|
| 1, 2, 42, 43, 46–65 | GND (power_in) |
| 3 | 3V3 (power_in) |
| 4–15 | IO0–IO11 (in order: pad 4 = IO0 … pad 15 = IO11) |
| 16–25 | IO12–IO21 (pad 16 = IO12 … pad 25 = IO21; IO19 = USB_D−, IO20 = USB_D+) |
| 26 | IO26 |
| 27 | IO47 |
| 28 | IO33 |
| 29 | IO34 |
| 30 | IO48 |
| 31–38 | IO35–IO42 (pad 31 = IO35 … pad 38 = IO42) |
| 39 | TXD0 (GPIO43) |
| 40 | RXD0 (GPIO44) |
| 41 | IO45 |
| 44 | IO46 |
| 45 | EN (input) |

Suggested pin names on the symbol: `IO0/BOOT`, `IO1/ADC1_CH0`, `IO2/ADC1_CH1`, `IO4/ADC1_CH3`, `IO19/USB_D-`, `IO20/USB_D+`, `TXD0`, `RXD0`, `EN`. Mark the unused pins no-connect.

### 1.6 Layout notes (for the eventual PCB, not the schematic)

- **D+/D− routing:** route as a ~90 Ω differential pair over unbroken ground, keep it short, and avoid vias and stubs.
- **Placement:** put U5 right at J2, then R24/R25, then the module. Put the module's USB pads (23/24) towards J2 if the antenna placement allows. Full speed tolerates a few centimetres.
- **Module position:** it's 15.4 × 20.5 mm, against the C3's 13.2 × 16.6. That's ~3.9 mm more length, and it leaves ~2 mm each side on the 19–20 mm wide board. Antenna end at the outer top edge with a copper keep-out, as before.
- **Decoupling:** C10 (22 µF) + C18 (100 nF) at pad 3, as before.
- **Hot-air assembly:** the same advice applies (extend the outer pads ~0.5 mm, sparse paste on the centre pad).

### 1.7 Documentation to update

- `v2/aircon-v2.kicad_sch`: the changes above, then run ERC (target 0 errors as before) and re-export `aircon-v2.pdf`.
- `v2/aircon-v2.kicad_sym`: add the `ESP32-S3-MINI-1` symbol. Remove the C3 symbol if nothing else uses it.
- `v2/aircon-v2-netlist.txt`: re-export (35 nets).
- `v2/aircon-v2-designators.txt`: U4 → ESP32-S3-MINI-1-N8 / C2913206. Add R24, R25 (C21189), U5 (C7519), C22/C23 (DNP, no LCSC). Remove R19.
- `v2/README.md`:
  - Block 6: J2 no longer has "D+ and D− hard-shorted for DCP detection". It carries USB data to the ESP32.
  - Block 7: ESP32-S3-MINI-1-N8 and the new pin map.
  - The "58 schematic symbols" count: +R24, R25, U5, C22, C23 and −R19 gives 62 symbols and 59 fitted parts (was 57: +R24, R25, U5, −R19; J3 is bare pads and C22/C23 are DNP footprints). Recount after editing.
  - The firmware section: pin numbers.
  - The `U4` / hot-air assembly bullet: S3 footprint and size.
- `docs/design-changes.md`: add a dated entry (2026-12-07) summarising this change and its reasons.

---

## 2. Bench checks before a respin

Do these with an ESP32-S3 dev board and the current hardware before ordering boards:

1. **The Kindle doesn't go into USB drive mode.** With the CDC-ACM gadget set up (section 4), let a host enumerate the Kindle. Check that `/mnt/us` stays mounted and the controller keeps running. Use a laptop first, then the S3.
2. **Charging behaviour.** Without the D+/D− short, the Kindle sees a computer port (SDP) instead of a dedicated charger (DCP). Check that it charges once enumerated, what input limit the BD71827 picks, and whether `charge_guard.rs` still recovers it against the TPS2553's ~123 mA limit. Also check what happens with VBUS present but the ESP32's host stack not running.
3. **Re-enumeration.** Power-cycle VBUS via TAB_EN with the S3 host running. Check the link comes back and `/dev/ttyGS0` reopens.
4. **Power.** VRES and its minimum with the S3 at 80 MHz, Wi-Fi connected and the USB link active.

---

## 3. ESP32 firmware outline (`replacement-board/firmware/firmware.ino`)

### 3.1 Port to the S3

- **New build target:** add the S3 (`esp32:esp32:esp32s3`) as the v2 board. The sketch already picks pins by chip (C3 = v1 PCB, classic = breadboard).
- **v2 pin constants:**
  ```cpp
  constexpr int PIN_VTAB      = 1;   // VBUS_SENSE, ÷2.5 (150k/100k)
  constexpr int PIN_AUX       = 2;   // AUX_SENSE, ÷2 (100k/100k)
  constexpr int PIN_VRES      = 4;   // VSENSE
  constexpr int PIN_TX        = 5;   // TX_GPIO (RMT)
  constexpr int PIN_TAB_EN    = 6;   // TAB_EN_GPIO, high = Kindle VBUS on
  constexpr int PIN_USB_FAULT = 7;   // TPS2553 ~FAULT, INPUT_PULLUP, telemetry only
  // USB host: GPIO19 (D−) / GPIO20 (D+), owned by the USB OTG peripheral
  // No status LED
  ```
- **Existing v2 items still apply** (v2 README, "Firmware updates needed for v2"): AUX ratio 2.0, VTAB ratio 2.5 and `TAB_FAULT_V` ≈ 2.0 V, `~FAULT` for telemetry only, faster load-shedding in `samplerTask`. Re-check ADC calibration on the S3.
- **CPU clock:** run at 80 MHz to keep the idle current down. Modem-sleep at 80 MHz is 22–47 mA per the datasheet, against 33–108 mA at 240 MHz.
- **USB console:** turn off the Arduino "USB CDC on boot" console and USB-Serial-JTAG logging. The OTG controller must own the PHY. Keep logging on UART0 (J3).

### 3.2 USB host

- **Driver:** ESP-IDF USB Host Library plus Espressif's `usb_host_cdc_acm` class driver. Check whether the Arduino-ESP32 core in use exposes `usb/usb_host.h` for the S3. If it does, vendor the small `usb_host_cdc_acm` driver into the sketch folder. If it doesn't, build with Arduino as an ESP-IDF component (or pioarduino).
- **Tasks:** one task runs the host library event loop; one opens the device by VID/PID (`0x1d6b`/`0x0104`, set by the Kindle gadget in section 4) and reads lines.
- **Startup sequence:**
  1. Install the USB host.
  2. Switch TAB_EN off for ~500 ms and back on. This forces the Kindle to re-run its charger detection and enumerate cleanly after the S3's boot ROM has finished with the data lines.
  3. Open the CDC-ACM device and assert DTR.
  4. Send `hello` and the full state.
- **Never suspend the bus.**
- **Disconnects:** handle disconnect and reconnect, which happen on every Kindle reboot, VBUS shed or TAB_EN cycle. Re-send the full state each time the device reconnects.
- **Watchdog:** if the device hasn't enumerated after ~30 s with VBUS on, power-cycle TAB_EN again (with backoff).

### 3.3 Link protocol (shared with the Kindle; newline-delimited JSON, UTF-8, `\n`-terminated)

Keys mirror the existing MQTT topic names, so both paths share handlers.

ESP32 → Kindle:
```json
{"t":"hello","proto":1,"fw":"<version>"}
{"t":"state","power":"ON","mode":"cool","fan":"auto","thermostat":"ON","setpoint":22.0,
 "hysteresis":0.5,"deadband":1.0,"min_run":3,"thermostat_room":"Average",
 "compressor":"ON","no_flow":"OFF","operation":"cooling","auto_direction":"cool",
 "thermostat_temperature":23.1,"thermostat_status":"ok","lockout":0,
 "wifi":true,"mqtt":true}
{"t":"ack","id":7,"ok":true}
{"t":"ack","id":8,"ok":false,"err":"unknown key"}
```
- Send a full `state` on connect and whenever anything changes. Partial updates are optional later; the full state is small.
- Send a heartbeat `state` (or `{"t":"ping"}`) at least every 10 s, so the Kindle can detect a dead link.

Kindle → ESP32:
```json
{"t":"set","id":7,"key":"power","value":"ON"}
{"t":"get"}
{"t":"ping"}
```
- **Writable keys:** `power`, `mode`, `fan`, `thermostat`, `setpoint`, `hysteresis`, `deadband`, `min_run`, `thermostat_room`. Not `tablet`: the Kindle mustn't be able to switch off its own power.
- **Handling:** route `set` into the same handlers as the MQTT `<topic>/set` callbacks. They already publish the new state to MQTT, which keeps Home Assistant in sync.
- **Robustness:** ignore malformed or overlong lines (cap ~1 KB). Ignore unknown `t` values so the protocol can grow.

### 3.4 Offline behaviour

- **Without HA:** manual control (power, mode, fan, setpoint) must work without HA.
- **Thermostat mode:** it depends on room temperatures from HA. Define a fallback for stale data, such as holding the current state or dropping to manual with a `thermostat_status` that says why, and report it in `state` so the Kindle can show it.
- **New telemetry to HA:** a `kindle_link` binary sensor (connected / disconnected), plus a reconnect counter.

---

## 4. Kindle software outline (`kindle-controller/`)

Facts from the target device (PW4, firmware 5.16.4, kernel 4.1.15-lab126, i.MX6 SoloLite):
- The UDC is `ci_hdrc.0`.
- `g_mass_storage` is loaded at boot. I haven't found which job loads it; it's not referenced in `/etc/upstart`.
- configfs is a module and isn't mounted by default.
- The charger reports `bd71827_ac` `type: USB_DCP` today. It will become SDP after this change.

### 4.1 USB gadget setup (new upstart job or a step in `kual/aircon-controller/bin/start.sh`)

```sh
rmmod g_mass_storage usb_f_mass_storage 2>/dev/null
modprobe configfs; modprobe libcomposite; modprobe usb_f_acm
mountpoint -q /sys/kernel/config || mount -t configfs none /sys/kernel/config
G=/sys/kernel/config/usb_gadget/aircon
mkdir -p $G && cd $G
echo 0x1d6b > idVendor          # must match the ESP32's open() VID/PID
echo 0x0104 > idProduct
mkdir -p strings/0x409 configs/c.1/strings/0x409 functions/acm.GS0
echo "aircon-kindle" > strings/0x409/product
echo 100 > configs/c.1/MaxPower # mA. Experiment: may make the charger take ≤100 mA after enumeration
ln -sf functions/acm.GS0 configs/c.1/
echo ci_hdrc.0 > UDC            # fails with EBUSY if another gadget already holds the controller
```

- **Boot order:** run it at boot, before the ESP32 can enumerate the Kindle.
- **Find the `g_mass_storage` loader.** Only one gadget can be bound at a time: if anything rebinds mass storage first, our bind fails; if it tries after us, it fails harmlessly. Track the loader down, and stop it if it reloads on plug events.
- **Teardown in `bin/stop.sh`:** clear `UDC`, remove the configfs tree, and reload `g_mass_storage` so the Kindle behaves as stock.
- **Check that the framework and `volumd` don't react to the plug-in.** No USB drive mode, no dialog, `/mnt/us` stays mounted. The USBNetwork hack's `usbnetd` swaps gadgets the same way, so there is precedent.

### 4.2 `src/esp_link.rs` (new)

- **Own thread.** Open `/dev/ttyGS0` with `O_RDWR | O_NOCTTY | O_NONBLOCK`, then put it in raw mode (`cfmakeraw`). This is essential, because default tty echo would send the ESP32's lines back to it.
- **Read loop:** read lines, parse the protocol (3.3) and emit events for the UI, the same way the HA client does with `HaEvent`. Use an `EspEvent` or extend the existing enum.
- **Write path:** a channel from the UI with `set` commands, each with an `id`. Show pending commands until the matching `ack` arrives (time out after ~3 s).
- **Link-down detection:** EOF, `EIO`, a hangup, or no `state`/`ping` for 15 s means the link is down. Close, back off and reopen. While it's down, drop non-blocking writes that fail with `EAGAIN`.

### 4.3 UI and data flow

- **Aircon panel:** it takes its state from the USB link and sends commands over it. The USB link becomes the only control path for the aircon, which avoids HA and USB commands racing each other.
- **HA keeps the rest:** weather, room temperatures, sparkline history and the mobile_app diagnostics.
- **Error messages:** the "can't reach Home Assistant" message only applies to the HA-only panels. Add a separate message for a down USB link.
- **Wi-Fi status:** optionally show the ESP32's `wifi`/`mqtt` flags from `state`.
- **Code to adapt:**
  - `ui/dashboard.rs`: `draw_aircon`, `draw_setpoint`, `draw_no_flow`, `thermostat_on`, `auto_direction`, `selected_room`.
  - `ha/resolve.rs`: aircon entity resolution may become unnecessary for control.
- **Tests:** add tests for the protocol parser and the link state machine, alongside `ui/tests.rs`.

### 4.4 `charge_guard.rs`

- **Bench-check first:** check behaviour under SDP (bench check 2). The logic reads charger registers rather than the supply type, so it may work unchanged.
- **Thresholds:** check that the VBUS unplug threshold (< 4.3 V) and the timing still hold.

### 4.5 Diagnostics

- **New mobile_app sensors:** link state, reconnect count, last-message age.
- **Logging:** log gadget setup failures (for example `EBUSY` on bind) clearly.
