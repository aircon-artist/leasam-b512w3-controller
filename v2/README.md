# Aircon + Kindle Wall Controller — v2 Design & Handoff Notes

A combined, single-PCB v2 redesign that merges the v1 **ESP32 aircon controller** and **Kindle 5 V power board** into one narrow board (**`22 × 112 mm`**, **`1.2 mm`** thick) that mounts at the wall inside the existing **narrow flat-mount Kindle case** (`26.6 mm` pocket, `202.4 × 124.8 × 13.6 mm`) and plugs directly into the Kindle Paperwhite 4's micro-USB port.

> **⚠️ Safety:** Always turn the aircon off at the isolator before touching the in-wall wiring, and never connect the original Leasam B512W3 wall pad at the same time. See the [top-level README](../README.md#safety) for full safety and Australian compliance notices.

## Files

| File | Description |
|---|---|
| [`aircon-v2.kicad_pro`](aircon-v2.kicad_pro) | KiCad 10 project file (with `Power` netclass rules) |
| [`aircon-v2.kicad_pcb`](aircon-v2.kicad_pcb) | Routed 2-layer PCB with a `Case` reference layer (KiCad 10 DRC: 0 errors, 0 warnings, 0 unconnected; schematic parity clean) |
| [`aircon-v2.kicad_sch`](aircon-v2.kicad_sch) | Modular A3 schematic separated into 7 logical blocks (KiCad 10 ERC: 0 errors) |
| [`aircon-v2.kicad_sym`](aircon-v2.kicad_sym) | Project-local symbols (`ESP32-C3-MINI-1`, `LMR51606`, `TPS2553`, transistors, `USB_Micro_B_Plug`) |
| [`sym-lib-table`](sym-lib-table), [`fp-lib-table`](fp-lib-table) | Project library tables |
| [`aircon-v2.pretty/`](aircon-v2.pretty/) | Custom footprints: capacitor slots, M2 mounting slots, `J1` terminal block, `J3` clip pads |
| `easyeda_lib.*` | Symbols, footprints and 3D models imported from LCSC/EasyEDA (see below) |
| [`fabrication-toolkit-options.json`](fabrication-toolkit-options.json) | Settings for the Fabrication Toolkit plugin, which writes the JLCPCB files to `production/` (git ignores it; regenerate from the PCB) |
| [`aircon-v2.pdf`](aircon-v2.pdf) | Exported schematic PDF |
| [`aircon-v2-designators.txt`](aircon-v2-designators.txt) | Reference designators, values, footprints, and confirmed LCSC part numbers |
| [`aircon-v2-netlist.txt`](aircon-v2-netlist.txt) | Exported netlist (34 nets) |

## Logical blocks in the schematic

1. **Wall Cable + TX Switch (`J1`, `D1`, `R2`–`R4`, `Q1`, `C1`)** — `J1` (`DB301R-3.96-3P`, `C5445310`) connects to a limp `22 AWG` silicone pigtail spliced to the existing 3-wire in-wall cable (`POWER`, `COMMON`, `AUX`) with WAGO 221s inside the wall cavity. `Q1` (`AO3422`) + `R2` (`3.3 Ω`) generate the `~15 µs` TX pulses with AC-coupled gate protection (`C1`/`R4`) and `R3 = 220 Ω` (`C22962`) to soften edge ringing over the in-wall cable. `D1` (`SMBJ30A`, `C86181` in `D_SMB`, reused from v1 spares; `SMBJ24A` `C5178956` is also a drop-in fit) keeps `Q1` (55 V) and the `LMR51606` inputs (65 V) inside their ratings, while `D2` + the `~105 mA` input limiter isolate the `35 V` reservoir capacitors from short surges (`1 ms` at `105 mA` adds only `~0.12 V` to `880 µF`).
2. **Input Limiter (~105 mA) + Reservoir + VSENSE (`D2`, `R5`–`R10`, `Q2`, `Q3`, `C2`–`C6`)** — `D2` isolates `VRES` during TX pulses; `Q2`/`Q3`/`R5` cap total draw from the relay module at `~105 mA`. Four `220 µF 35 V` low-ESR radial electrolytics (`C52918214`, `Ø6.3 × 11 mm`, `160 mΩ @ 100 kHz`, `880 µF` total) lie horizontally inside milled PCB cutouts so the board stays inside the `8.6 mm` flat Kindle case. `R7`/`R8` (`EN_BUCK`) enable **both** buck converters together at `VRES ≈ 12.1 V` (off `≈ 9.9 V`).
3. **3.3 V Buck (`U1`, `L1`, `C7`–`C11`, `R11`, `R12`)** — Dedicated `LMR51606XDBVR` (`C21260865`, `400 kHz` PFM, `3.33 V`) with a `22 µH` `SRN4018TA-220M` (`C2042973`) for the ESP32-C3, isolating Wi-Fi current bursts from the 5 V Kindle and `AUX` rail.
4. **5 V Buck (`U2`, `L2`, `C12`–`C15`, `R13`, `R14`)** — `LMR51606XDBVR` with `22 µH` (`5.07 V`, `4.91–5.23 V` worst case) feeding both `TPS2553` and the `AUX` pull-up `R1`, eliminating v1's TO-252 `LP2950CDT-5.0`.
5. **AUX Input / Flow Interlock (`R1`, `R20`, `R21`, `C17`)** — `R1` (`10 kΩ` to `5V`) matches the original wall pad's `R66`. `R20`/`R21` (`100k / 100k = ÷2`) puts the `0.56–1.31 V` AUX signal cleanly into the ESP32-C3 ADC's linear range (`0.28–0.65 V`).
6. **Kindle USB Output (`U3`, `R15`, `R16`, `R22`, `R23`, `C16`, `C20`, `C21`, `J2`)** — `TPS2553DBVR` (`R15 = 220 kΩ` → `~123 mA` typ., with local `100 nF` bypass `C21`) protects `VRES` from a rebooting Kindle's 900 mA default draw before `charge_guard.rs` applies its 100 mA limit, and acts as the `GPIO5`-controlled load-shedding switch (`R16 = 10 kΩ` holds it firmly off at reset). `R22`/`R23`/`C20` (`150k / 100k = ÷2.5`) keep `VBUS` (`≤ 2.09 V` worst case) inside the ESP32-C3 ADC's `~2.5 V` calibrated ceiling on `IO1` for short-circuit detection and Home Assistant telemetry; `~FAULT` connects to `IO6` for current-limit telemetry only. `J2` (`U-G-M5WS-W-01`, `C283546`) plugs directly into the Kindle with `D+` and `D−` hard-shorted for DCP detection.
7. **ESP32-C3-MINI-1 + Prog Pads (`U4`, `J3`, `R17`–`R19`, `C18`, `C19`)** — Uses the compact `ESP32-C3-MINI-1-N4` (`C2838502`, `13.2 × 16.6 × 2.4 mm`, −39% area vs `WROOM-02`) with flush programming pads (`J3`) and no status LED.

## Key changes vs. v1

* **58 schematic symbols (57 placed parts; `J3` is bare pads) vs. 80 symbols (76 BOM parts across two boards) in v1:** Eliminated Limiter 2 (`Q4`–`Q6`, `D4`, `J2`), tablet input protection (`J1`, `D1`, `D2`, `C1`), the second buck `EN` divider (`R1`/`R2`), the TO-252 `LP2950` (`U3`/`C15`), the invisible status LED (`D3`/`R16`), `JP1`, `R6`, and duplicate decoupling caps.
* **All LCSC part numbers finalized:** `22 µF 25 V 0805` (`C45783`) is unified across 3.3 V out, 5 V out, and `VBUS`; `150 kΩ 1%` (`C22807`) and `100 kΩ 1%` (`C25803`) are reused across `VSENSE`, `AUX`, and `VBUS` dividers. Every placed part in [`aircon-v2-designators.txt`](aircon-v2-designators.txt) has a confirmed LCSC number.

## Mechanical, PCB layout & assembly decisions

* **Enclosure fit:** Designed for [`kindle-controller/case/case_flat.py`](../kindle-controller/case/case_flat.py) `narrow` (`POCKET = 26.6 mm`, back-plate cable hole `x = 24.0..34.0`, `y = −27.5..+27.5`). Case coordinates: origin midway between the wall-box screws, `x` right, `y` up, `z'` measured from the back panel surface the Kindle lies on (pocket `z' = 0..8.6`). The PCB's grid/aux origin is this case origin (`KiCad X = 100 + x`, `Y = 100 − y`), and the `Case` user layer (User.1) draws the Kindle edge, pocket, cable hole, low stops, wall-box screw head, USB port and power button.
* **Board ([`aircon-v2.kicad_pcb`](aircon-v2.kicad_pcb)): `22 × 112 mm`, 2 layers, `1.2 mm`,** spanning `x = 26.8..48.8`, `y = −56..+56` (`2.2 mm` from the pocket wall, `2.4 mm` from the pocket ends). The left edge is `2.8 mm` from the Kindle's right edge, set by `J2`'s plug. Copper-to-edge clearance is `0.3 mm` (for `J3`).
* **Mounting (`H1`–`H3`):** `M2` slots (`2.2 × 4.2 mm`, `±1 mm` travel along `x` so the plug can seat fully before tightening) at `(30.6, 35.0)`, `(45.5, 7.5)` and `(37.8, −35.75)`, screwed with `M2 × 5` self-tappers into `Ø5 × 2.75 mm` bosses on the narrow case's back panel (`PCB_BOSSES` in `case_flat.py`). The bosses avoid the cable hole, the wall-box screw head at `(42, 0)` and the Kindle stops (now only `1.5 mm` tall, so the board passes over them).
* **PCB thickness and height:** Order **`1.2 mm`** FR-4. The bosses put the PCB at `z' = 2.75..3.95`, so the plug's centreline (`~0.25 mm` above the PCB top) is at `z' ≈ 4.2`, the middle of the Kindle's `8.4 mm` thickness. The port only looks roughly centred, so print `flat_narrow_test_back_end.stl` and check the plug lines up; adjust `PCB_BOSS_H` if not. This leaves `4.65 mm` above the PCB top (tallest part: `U4`, `2.4 mm`) and `2.75 mm` below.
* **`J2` (`U-G-M5WS-W-01`, `C283546`) micro-USB plug:** on the top side at the left edge, centred on the Kindle's port at `y = −10.75`. It's a sink-board (mid-mount) plug: the pins leave the back of the shell `~0.7 mm` from its lower face, so past the board edge the `1.8 mm` shell extends `~0.6 mm` below the PCB top surface and its centreline is `~0.25 mm` above it. Per the HRO drawing the board edge is `1.60 mm` from the peg holes and `1.70 mm` from the shell-tab slots, and the shell runs `8.80 mm` past it. The EasyEDA footprint has been fixed to match: shell pads renamed `SH` (GND), the two locating pegs made NPTH, and its built-in board-edge line moved to `F.Fab` and corrected from `2.70` to `2.44 mm` (on the board edge). **Measure the seated gap between the Kindle and the PCB edge with calipers once `C283546` arrives**; the layout assumes `2.8 mm`.
* **`J1` (`DB301R-3.96-3P`, `C5445310`) top-entry screw terminal:** [`aircon-v2:TerminalBlock_Dorabo_DB301R-3.96-3P`](aircon-v2.pretty/TerminalBlock_Dorabo_DB301R-3.96-3P.kicad_mod), from the Dorabo drawing (`3.96 mm` pitch, `Ø1.2 mm` holes, body `11.88 × 8.40 mm`, `6.80 mm` tall, pin row `2.20 mm` from the back face and `6.20 mm` from the screw face). Mounted on the **bottom** with pins at `x = 30.8`, `y = −3.96 / 0 / +3.96` (pin 1 `POWER` at the top, then `COMMON`, `AUX`). The body spans `x ≈ 24.6..33.0` through the back-plate cable hole; the wires enter its face from the wall cavity, straight up. The screws face the Kindle, so tighten them with the board out of the case. Flush-trim the `3.40 mm` pins on the top side.
* **`C2`–`C5` (`C52918214`, `220 µF 35 V`, `Ø6.3 × 11 mm`, max `Ø6.8 × 12.0`) lying in milled slots:** [`aircon-v2:CP_Radial_D6.3mm_L11mm_P2.50mm_Horizontal_Slot`](aircon-v2.pretty/CP_Radial_D6.3mm_L11mm_P2.50mm_Horizontal_Slot.kicad_mod), a `7.4 × 13.0 mm` `Edge.Cuts` slot with the lead holes `2.5 mm` beyond its end. Placed `2 × 2` at `x = 32.0 / 43.6`, slots `y = −19.5..−32.5` and `−39.0..−52.0`. A max-size cap only fits the `8.6 mm` pocket with its axis at `z' ≈ 4.3`, about `0.35 mm` above the PCB top face, giving `~0.9 mm` clearance above and below. The leads leave the seal just above the board surface; bend them down gently, at least `2 mm` from the seal, into the holes. The `Ø6.3 mm` size has no safety vent. Fix each cap to its slot edge with a dab of silicone.
* **`U4` (`ESP32-C3-MINI-1-N4`, `C2838502`) & DIY hot-air assembly:**
  * Install Espressif's KiCad library (`PCM_Espressif`) for the `ESP32-C3-MINI-1` footprint. Placed with the antenna end flush with the board's top edge (`y = +56`); the footprint's keep-out zone keeps copper away from the antenna.
  * **Hot-air reflow tip:** Extend the outer LGA pads outward by `~0.5 mm` past the module body so fillets are visible/touch-up-able. Use sparse paste on the centre ground pad (4–5 small dots), preheat gently from the underside, and use low airflow.
* **`J3` (edge programming pads):** [`aircon-v2:ProgClip_1x08_P1.00mm_Edge`](aircon-v2.pretty/ProgClip_1x08_P1.00mm_Edge.kicad_mod), flat pads for an 8-contact, `1.00 mm`-pitch clamp-on test clip (`0.5 mm` flat contacts landing `~2 mm` from the edge). Eight `0.6 × 3.2 mm` pads run from `0.3 mm` to `3.5 mm` in from the board edge. Pads 1–6 are `3V3, GND, EN, IO9, RXD0, TXD0` (the v1 `J_PROG` order); positions 7–8 are spare copper with no net, so all the clip's contacts land on a pad. Place it on a board edge (origin on the edge) and keep the underside opposite it clear (`B.CrtYd`) for the clip's other jaw. Silkscreen bars at both ends of the row help line the clip up. Flash with the board out of the case and powered through `J1`; leave the clip's 3V3 contact unconnected at the adapter.
* **Routing:** `0.2 mm` signal and `0.6 mm` power tracks. `GND` is poured on both layers (`0.25 mm` clearance, thermal reliefs `0.3 mm` gap / `0.4 mm` spokes) and stitched with `0.6 / 0.3 mm` vias. `Q2`'s (`BCP53-16`) tab sits in a solid `VRES` pour of `≥ 1 cm²` for heat sinking. `C10` + `C18` sit at `U4` pin 3 (`3V3`), and `C21` + `C15` at `U3` pin 1 (`IN`). In both bucks, the input cap sits right across `VIN`/`GND`, the boot cap across `CB`/`SW`, and `SW` stays on the top layer. A QR code on the back silkscreen links to this repository.

## Manufacturing (JLCPCB)

1. **Generate the files:** in KiCad's PCB editor run **Fabrication Toolkit** (settings are in [`fabrication-toolkit-options.json`](fabrication-toolkit-options.json); *Auto translate* is off because the EasyEDA footprints already match JLCPCB's rotations). It writes `production/aircon-v2.zip` (Gerbers and drill files), `bom.csv` and `positions.csv`. CPL positions are relative to the aux origin (the case origin).
2. **PCB order:** 2 layers, FR-4, **`1.2 mm`**, 1 oz copper, any colour, tented vias, *Remove Order Number* (the back has a QR code instead). The oval `NPTH` slots in `Edge.Cuts`/drill are routed by default; no extra options are needed. Surface finish: ENIG or OSP both work. With **OSP**, the unsoldered `J3` pads tarnish over time, so tin them thinly with an iron during assembly; solder within ~6 months of delivery, and use no-clean or rosin flux.
3. **Assembly (Economic, top side):** upload `bom.csv` and `positions.csv`. Leave out **`J1`** and **`C2`–`C5`** (hand-soldered: the terminal block is on the bottom, and the caps lie in their slots). Check in the placement preview that `U4`'s antenna points at the top edge and that pin 1 of `U1`–`U3`, `Q1`–`Q3` and the polarity of `D1`, `D2` and `C11` match the silkscreen.
4. **Hand assembly:** fit `C2`–`C5` (see above) and `J1` from the bottom. Over the case's back panel there are only `2.75 mm` below the board, so trim the `C3`–`C5` leads to `≤ 1.5 mm` below the board and flush-trim `J1`'s pins on the top side. Tin the `J3` pads if the board is OSP.
5. **Mount:** print `flat_narrow_back_plate.stl` (or the `dome` variant), whose bosses have `Ø1.6 mm` pilot holes for the `M2 × 5` self-tappers. Seat the plug in the Kindle, push the board towards it within the slots, then tighten the screws.

## Importing LCSC / EasyEDA footprints & 3D models into KiCad

Any part on LCSC that has an EasyEDA footprint and 3D model (such as `C283546`, `U4`, etc.) can be imported directly into KiCad using [`easyeda2kicad`](https://github.com/uPesy/easyeda2kicad.py):

```bash
pip install easyeda2kicad

# Import symbol, footprint, and 3D model into a project-local library folder:
easyeda2kicad --full --lcsc_id=C283546 --output v2/easyeda_lib
```

This adds to `easyeda_lib.kicad_sym`, `easyeda_lib.pretty/` and `easyeda_lib.3dshapes/`, which the project's library tables already include.

**Delete the `LCSC Part` property that `easyeda2kicad` adds** to the symbol and footprint (and to the footprint on the board, if it was placed before you deleted it). Fabrication Toolkit reads `LCSC Part` before the schematic's `JLCPCB Part #` field, so a stale one puts the wrong part number in the BOM.

*Always verify imported EasyEDA footprints against the datasheet before ordering* — check pad numbering (e.g., renaming `C283546` shield pads `6`/`7` to `SH`), pin 1 orientation, drill diameters, and silkscreen/courtyard clearances.

## Firmware updates needed for v2

When adapting [`replacement-board/firmware/firmware.ino`](../replacement-board/firmware/firmware.ino) for v2:

1. **AUX divider ratio:** Change `AUX_RATIO` from `(330.0f + 100.0f) / 100.0f` (`4.3f`) to **`2.0f`** (`100k / 100k`), and verify flow / no-flow readings on the full in-wall cable.
2. **VBUS sense ratio & fault threshold (`IO1`):** `PIN_VTAB` (`GPIO1`) now reads `VBUS / 2.5` (`VTAB_RATIO = 2.5f`, keeping `5.07 V` nominal at `2.03 V` inside the ESP32-C3 ADC's `~2.5 V` calibrated ceiling). Lower `TAB_FAULT_V` from `10.0f` to **`~2.0f`** (a dead short pulls VBUS near 0 V, while normal current-limiting during Kindle boot or `charge_guard` handoff only sags VBUS briefly).
3. **Optional current-limit telemetry (`IO6`):** `TPS2553` `~FAULT` is wired to `IO6` (open-drain, active-low). Configure `IO6` as `INPUT_PULLUP` (3.3 V internal pull-up) for diagnostics only — **do not** use `~FAULT` as a 2-second shutoff trigger, because `TPS2553` asserts `~FAULT` during normal constant-current limiting before `charge_guard.rs` drops the Kindle to 100 mA.
4. **Faster load-shedding (`TAB_SHED_MS` in `samplerTask`):** Because reservoir capacitance drops from `2000 µF` to `880 µF` (`4× 220 µF`), `VRES` sags ~2.3× faster during an overload. Shorten `TAB_SHED_MS` from `500 ms` to **`50–100 ms`** and run the `vresNow < TAB_SHED_V` shed check inside `samplerTask` (10 ms cadence) rather than only in `loop()` so a blocking Wi-Fi/MQTT reconnect can't delay shedding into a 9.9 V buck brownout (or add a 5th `220 µF` slot cap if bench `VRES minimum` during Wi-Fi bursts is tight).
5. **No status LED:** `IO10` is unconnected (no LED on v2).
