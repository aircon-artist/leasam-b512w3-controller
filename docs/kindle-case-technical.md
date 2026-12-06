# Kindle wall case — technical reference

For printing quick-start instructions, see [`kindle-controller/case/README.md`](../kindle-controller/case/README.md).

A two-part PLA case for mounting the Paperwhite 4 on an Australian wall-plate bracket, in landscape with the USB port on the right.

![Layout](../kindle-controller/case/layout.png)

## Standard variant (`case.py`)

| STL (`kindle-controller/case/stl/`) | Print orientation | Size |
|---|---|---|
| `back_plate.stl` | wall side down, as exported | 193 × 125 × 17.6 mm |
| `front_plate.stl` | face down, as exported | 193 × 125 × 12.4 mm |
| `test_back_end.stl`, `test_front_end.stl` | as above | the right-hand 45 mm of each |

**Print settings:** PLA, 0.2 mm layers, 3 perimeters, no supports (all overhangs ≤ 45°).

### How it fits together

![Section through a pair of tabs](../kindle-controller/case/section.png)

- **Back plate:** held on by the two bracket screws (84 mm centres), slotted ±1 mm sideways.
  - **Wall opening:** 64 × 70 mm opening between the screws.
  - **Cable space:** the Kindle sits on 5 mm ledges, 6 mm off the back panel, leaving room behind it for the cable and screw heads.
  - **Clearance:** 0.4 mm all round the Kindle.
- **Plug pocket & USB cable:** 17 mm pocket down the right-hand end, with locating stops (8–22 mm from top, 5–13 mm from bottom). Sized for a right-angle micro-USB plug sticking out ≤ 15.5 mm (leaving ~1.5 mm spare; a full-size plug won't fit — increase `POCKET` if needed, noting that the case is centred on the screws so a wider pocket shifts the Kindle left). From the port (65–72 mm from the top), the cable can route down (~30 mm to the bottom stop) or up (~43 mm to the top stop) before diving behind the Kindle.
- **Front plate:** wraps over the back plate's walls down to a seam 7 mm off the wall, with three snap tabs top and bottom, a finger scoop underneath, a 45° chamfered screen opening (+0.75 mm margin), and a closed right-hand end covering the power button.

## Flat-mount variant (`case_flat.py`)

In this design the Kindle lies directly on the back panel with no space behind it; the case sits off-centre on the wall box so the cable drops straight from the plug pocket into the box.

![Flat-mount layout](../kindle-controller/case/flat_layout.png)

| STL (`kindle-controller/case/stl/`) | Print orientation | Size |
|---|---|---|
| `flat_back_plate.stl` | wall side down, as exported | 213 × 125 × 11.6 mm |
| `flat_front_plate.stl` | face down, as exported | 213 × 125 × 9.4 mm |
| `flat_test_back_end.stl`, `flat_test_front_end.stl` | as above | the right-hand 55 mm of each |

- **Narrow version (`python case_flat.py narrow`):** writes `flat_narrow_*.stl`, 10.4 mm narrower (202.4 mm), 26.6 mm pocket, 10 mm cable hole.
- **Dome-head versions (`python case_flat.py dome` or `narrow dome`):** writes `flat_dome_*.stl` / `flat_narrow_dome_*.stl` with 8.6 × 2.7 mm counterbores for dome-head M3.5 wall-plate screws (heads up to ~8 mm across and 2.5 mm high; adjust `DOME_HEAD_D` / `DOME_HEAD_H` if larger). The back panel is 4.2 mm thick (14.8 mm total depth vs. 13.6 mm), and each dome variant has its own taller front plate.
- **Screws:** two wall-box M3.5 screws (must be **flat countersunk** M3.5 × 0.6 on the non-dome variants and tightened just snug, since the left screw sits under the Kindle and a raised head would touch it) plus a third countersunk 4 mm (#8) plasterboard anchor screw 20 mm from the left edge.
- **Cable hole:** 20.4 × 55 mm in the standard flat variant (10 × 55 mm in `narrow`), running from the Kindle's right edge to 8 mm short of the right-hand screw, with a 37 mm pocket (26.6 mm in `narrow`) to loop the 90° cable.
- **Back panel:** 3 mm thick (4.2 mm for `dome`).
- **Locating stops:** only 1.5 mm tall (`STOP_H`). They still catch the Kindle's edge, which lies on the panel, but let the v2 PCB (2.75 mm off the panel) pass over them.
- **v2 PCB bosses (`narrow` variants only):** three Ø5 × 2.75 mm bosses (`PCB_BOSSES`) at the v2 board's mounting slots H1–H3, each with a Ø1.6 × 4 mm pilot hole (`PCB_PILOT_D`, `PCB_PILOT_DEPTH`) for M2 × 5 self-tapping screws. `PCB_BOSS_H` sets the board's height and so lines the micro-USB plug up with the Kindle's port: change it if the test print shows the plug sitting high or low.
- **Front plate:** hooks over a top rib and clips into two bottom catches. Fit by tilting ~4–10° to engage the top hook, then swinging the bottom in until it clicks.

![Section through the hook and a catch](../kindle-controller/case/flat_section.png)

## Regenerating the STLs

```bash
pip install manifold3d numpy trimesh
cd kindle-controller/case
python case.py
python case_flat.py [narrow] [dome]
```

Key parameters at the top of `case.py` / `case_flat.py`: `USB_FROM_TOP`, `TOP_STOP`, `BOTTOM_STOP`, `SCREEN_*`, `CLR`, `BUMP`, `GROOVE`, `POCKET`, `PCB_BOSSES`, `PCB_BOSS_H`.
