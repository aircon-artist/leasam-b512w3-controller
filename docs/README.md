# Technical Documentation

Detailed reference notes, reverse-engineering logs, circuit analyses, and CAD documentation moved here to keep the folder `README.md` files concise and approachable.

| Document | Contents |
|---|---|
| [`leasam-b512w3-notes.md`](leasam-b512w3-notes.md) | Reverse-engineering notes on the original Leasam B512W3 wall pad: circuit tracing, pulse protocol, power measurements, and pump flow interlock. |
| [`replacement-board-technical.md`](replacement-board-technical.md) | Power budget, block diagrams, two-transistor current limiters, ESP32-C3 pinouts, Kindle power board circuit, firmware state machine, flow interlock, thermostat logic, and bench bring-up tests. |
| [`breadboard-prototype.md`](breadboard-prototype.md) | Two-stage breadboard test circuit using common parts to verify signalling before fabricating PCBs. |
| [`design-changes.md`](design-changes.md) | Hardware design review log and JLCPCB part-selection changes. |
| [`kindle-controller-technical.md`](kindle-controller-technical.md) | Kindle Rust UI internals: e-ink refresh/ghosting, idle power, ROHM BD71827 charge guard, the USB link to the aircon board, Wi-Fi and charge control, upstart boot jobs, and PC preview rendering. |
| [`kindle-case-technical.md`](kindle-case-technical.md) | Detailed dimensions, section drawings, and parametric CAD notes for the Kindle wall cases. |
| [`esp32-case-technical.md`](esp32-case-technical.md) | Detailed dimensions, section drawings, and parametric CAD notes for the ESP32 cupboard enclosure. |
