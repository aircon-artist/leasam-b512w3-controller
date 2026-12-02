# ESP32 board case — technical reference

For printing quick-start instructions, see [`replacement-board/case/README.md`](../replacement-board/case/README.md).

A two-part case for the ESP32 board: a tray the board drops into, and a snap-on lid tall enough to clear C2/C3 (the two 30 mm capacitors). Meant to sit loose or on double-sided tape in the internal aircon cupboard (below 60 °C).

![Assembled](../replacement-board/case/assembled.png)

![Exploded](../replacement-board/case/exploded.png)

## Parts

| STL (`replacement-board/case/stl/`) | Print orientation | Size |
|---|---|---|
| `tray.stl` | floor down, as exported | 109 × 68 × 12.5 mm (95 mm without cable-tie lugs) |
| `lid.stl` | flat top down, as exported | 95 × 68 × 33.4 mm |
| `test_tray_end.stl`, `test_lid_end.stl` | as above | the right-hand 34–41 mm of each |

**Print settings:** PLA or PETG, 0.2 mm layers, 3 perimeters, no supports. The lid prints upside down on its flat top so the walls and hold-down strips grow straight up without bridges.

## How it fits together

![Section through J1](../replacement-board/case/section_j1.png)

- **Board & antenna:** sits on a 1.5 mm ledge 3 mm off the floor (clears 2.5 mm through-hole solder), located with 0.3 mm clearance on three sides and a low stop on the right below the antenna. Tray extends 6.5 mm past the board for the antenna overhang.
- **Hold-down strips & posts:** four 3 mm strips hang from the lid's roof onto bare board (≥ 0.6 mm from every part courtyard), backed by square posts in the tray underneath so the board can't bow.
- **Wire combs:** 2.2 mm notches (2.6–6.1 mm above the board face) with open-bottom slots in the lid skirt so the lid drops over wired terminals. Adjust `NOTCH_W` if your wire gauge differs.
- **Snap tabs:** two tabs per long side (45° bumps into tray grooves) with a finger scoop in the middle of the top long side.

![Section through C2/C3 and J2](../replacement-board/case/section_caps.png)

![Section along the longest strip](../replacement-board/case/section_strips.png)

## Cable-tie strain relief

A lug outside each comb has a tunnel for a cable tie up to 4 mm wide. Strip the cable sheath so it ends just past the lug, terminate the wires, lay them in the comb notches with a little slack, zip-tie the sheath to the lug, and snap the lid on. Set `ZIP = False` in `case.py` to omit the lugs (14 mm shorter tray).

## Regenerating the STLs

```bash
pip install manifold3d numpy trimesh
cd replacement-board/case
python case.py
```

Constants at the top of `case.py` are taken from `aircon-esp32-board.kicad_pcb`. If the PCB layout changes, re-verify `PRESS` strips (must land on bare board) and `POSTS` (must clear through-hole solder).
