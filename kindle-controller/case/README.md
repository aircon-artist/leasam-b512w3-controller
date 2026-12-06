# Kindle Wall Case

> **⚠️ Use at your own risk.** This case mounts onto a wall-plate bracket next to low-voltage control wiring. See the [top-level safety notice](../../README.md#safety).

A two-part 3D-printable wall mount for the **Kindle Paperwhite 10th gen** in landscape orientation, designed to screw onto a standard Australian wall-plate bracket (84 mm screw centres) and hide a right-angle micro-USB power cable.

## Choosing which STLs to print

All ready-to-print models live in `stl/`:

- **Flat-mount narrow** (`flat_narrow_back_plate.stl` + `flat_narrow_front_plate.stl`) — Slimmest profile (202.4 mm wide): the Kindle lies flat against the back panel and the cable drops straight into the wall cavity. Add `dome_` (`flat_narrow_dome_*.stl`) if you're using dome-head M3.5 wall-plate screws instead of countersunk ones. The narrow back plates also have three screw bosses for the [v2 single-board controller](../../v2/README.md), which fits in the pocket beside the Kindle (fix it with M2 × 5 self-tapping screws); they don't get in the way if you use a plain cable instead.
- **Flat-mount standard** (`flat_back_plate.stl` + `flat_front_plate.stl`) — Same flat profile with 10 mm extra cable-loop room on the right.
- **Standard raised** (`back_plate.stl` + `front_plate.stl`) — Centred on the wall-plate screws with 6 mm of cable space behind the Kindle.

## Printing and mounting

1. **Print the test pieces first** (`*test_back_end.stl` and `*test_front_end.stl`) to check your Kindle's fit, your micro-USB plug clearance, and the snap-fit feel before printing the full plates.
2. **Print settings:** PLA, 0.2 mm layer height, 3 perimeters, **no supports** (print the back plate wall-side down and the front plate face-down, as exported).
3. **Mount the back plate:** Screw it to the wall-plate bracket (plus a plasterboard anchor on the left hole for the flat-mount variants) and feed your right-angle micro-USB cable through the cable opening. On non-dome flat-mount variants, use **flat countersunk** M3.5 screws tightened just snug (a raised head will press against the back of the Kindle; use a `dome` variant for dome-head wall-plate screws). Your right-angle micro-USB plug must stick out **15.5 mm or less** from the Kindle's edge — a full-size plug won't fit.
4. **Fit the Kindle and front bezel:** Plug in the Kindle, seat it against the locating stops, and clip the front plate on (for flat-mount variants, hook the top edge first and swing the bottom down until it clicks). To remove the front plate later, pull from the finger scoop on the bottom edge.

## Dimensions, diagrams & customising

For cross-section diagrams, exact clearances, and instructions for tweaking parameters in `case.py` / `case_flat.py`, see [`docs/kindle-case-technical.md`](../../docs/kindle-case-technical.md).
