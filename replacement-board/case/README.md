# ESP32 Board Case

> **⚠️ Use at your own risk.** This enclosure houses the ESP32 controller board inside the internal aircon cupboard. See the [top-level safety notice](../../README.md#safety).

A simple two-part 3D-printable enclosure (tray + snap-on lid) for the ESP32 aircon controller board, with built-in wire combs and cable-tie strain-relief lugs so it can sit safely inside the aircon cupboard.

![Assembled case](assembled.png)

## Printing and assembly

1. **Print the test pieces first** (`stl/test_tray_end.stl` and `stl/test_lid_end.stl`) to check wire-comb fit, antenna clearance, and snap-tab tension.
2. **Print the full enclosure** (`stl/tray.stl` and `stl/lid.stl`): PLA or PETG, 0.2 mm layers, 3 perimeters, **no supports** (print both as exported — the lid prints upside down on its flat top).
3. **Wire and close:** Drop the ESP32 board into the tray, terminate your relay-module and in-wall cables in the screw terminals, lay the wires into the comb notches, zip-tie each cable sheath to the strain-relief lug outside the comb, and snap the lid on.

## Dimensions, diagrams & customising

For exploded views, section drawings, and instructions for regenerating the STLs from `case.py`, see [`docs/esp32-case-technical.md`](../../docs/esp32-case-technical.md).
