# Leasam B512W3 Aircon Wall Controller Replacement

This project replaces an older **Leasam Controls B512W3** ducted aircon wall controller with a Home Assistant–connected ESP32 controller and a wall-mounted Kindle e-ink touchscreen.

<table>
  <thead>
    <tr>
      <th width="50%">Before</th>
      <th width="50%">After</th>
    </tr>
  </thead>
  <tbody>
    <tr>
      <td width="50%" align="center"><img src="pcb-images/buttons.jpeg" alt="Original Leasam B512W3 wall controller" width="420"></td>
      <td width="50%" align="center"><img src="kindle-controller/preview.jpg" alt="Kindle Paperwhite wall controller in 3D-printed case" width="420"></td>
    </tr>
    <tr>
      <td align="center">Original Leasam B512W3 wall pad</td>
      <td align="center">Repurposed Kindle Paperwhite running the wall UI</td>
    </tr>
  </tbody>
</table>

## How it works

The original wall pad connected over an in-wall cable to the aircon's **relay module**, which lives in an internal cupboard inside the apartment. Rather than trying to emulate the wall pad at the wall, this project splits the job into three parts:

1. **Aircon controller board** ([`replacement-board/`](replacement-board/)) — A small ESP32-C3 board that sits in the internal aircon cupboard and wires directly to the relay module. It sends the same control signals as the original wall pad, enforces the building's water-flow interlock, runs a multi-room thermostat, and connects to Home Assistant over Wi-Fi (MQTT). It also sends low-current power up the old in-wall cable.
2. **Kindle power board** ([`replacement-board/`](replacement-board/)) — A tiny step-down board that sits behind the wall mount at the other end of the old in-wall cable. It converts the cable power into a safe, current-limited 5 V USB supply so the Kindle stays charged without drawing more current than the original wall pad did.
3. **Kindle wall controller** ([`kindle-controller/`](kindle-controller/)) — Custom Rust software for a jailbroken Kindle Paperwhite 10th gen, paired with a 3D-printed wall case. It talks to Home Assistant over Wi-Fi to display local weather, room temperatures, and aircon controls on a crisp, glare-free e-ink screen.

A **v2 single-board design** ([`v2/`](v2/)) combines the controller and the Kindle power board on one narrow PCB that sits beside the Kindle in its wall case and plugs straight into its micro-USB port. It's routed and ready to order, but not yet built or tested; see [`v2/README.md`](v2/README.md).

Two **Home Assistant blueprints** ([`home-assistant-blueprints/`](home-assistant-blueprints/)) are also included: **Aircon rooms** forwards room temperature sensors to the ESP32 (required for Thermostat and Auto modes; Continuous mode works without it), and **Tablet charging** is an optional blueprint for cycling USB charging power (no longer necessary for the Kindle, as the Kindle firmware shuts off battery charging itself).

## Getting started

Each part has its own step-by-step setup guide:

1. **Build and flash the replacement boards** — Follow [`replacement-board/README.md`](replacement-board/README.md) to fabricate the two PCBs, flash the ESP32 firmware, and connect the controller to Home Assistant.
2. **Import the Home Assistant blueprints** — Follow [`home-assistant-blueprints/README.md`](home-assistant-blueprints/README.md) to configure your room temperature sensors for the thermostat.
3. **Set up the Kindle wall controller** — Follow [`kindle-controller/README.md`](kindle-controller/README.md) to build and install the e-ink UI, and [`kindle-controller/case/README.md`](kindle-controller/case/README.md) to print the wall mount.

## Repository layout

| Path | What's inside |
|---|---|
| [`replacement-board/`](replacement-board/) | KiCad designs for both PCBs, the ESP32 firmware (`firmware/`), and a 3D-printable cupboard enclosure (`case/`). |
| [`v2/`](v2/) | KiCad design for the v2 single board (controller + Kindle power) that mounts in the Kindle wall case. |
| [`kindle-controller/`](kindle-controller/) | Rust e-ink touch UI for a jailbroken Kindle Paperwhite, KUAL/autostart scripts, and the 3D-printable wall case (`case/`). |
| [`home-assistant-blueprints/`](home-assistant-blueprints/) | Home Assistant blueprints for multi-room thermostat temperatures (and optional tablet charge limiting). |
| [`docs/`](docs/) | Detailed reverse-engineering notes, schematics/power-budget deep dives, breadboard prototype guide, and design history. |
| [`pcb-images/`](pcb-images/) | Photos of the original Leasam B512W3 wall pad used to trace the circuit. |
| [`scope-screenshots/`](scope-screenshots/) | Oscilloscope captures of the original pad's control signals across modes and fan speeds. |

## Safety

> **⚠️ Use at your own risk.**
>
> - This project replaces control electronics for a **mains-powered air conditioner / heat pump**. Wiring mistakes can damage the unit, trip breakers, or create a shock or fire hazard.
> - Nothing here is endorsed or certified by Leasam or any HVAC manufacturer, and installing it may void your warranty, insurance, or local electrical compliance.
> - **Australia — licensed electrician required:** Leasam Controls units are primarily sold in Australia. Under **AS/NZS 3000 (Australian/New Zealand Wiring Rules)** and Australian state and territory electrical safety legislation (such as the NSW *Home Building Act 1989*, VIC *Electricity Safety Act 1998*, and QLD *Electrical Safety Act 2002*), work on fixed building wiring or inside mains-powered appliance enclosures **must be carried out by a licensed electrician**. Do not attempt to wire this yourself.
> - Every measurement here was taken from **one specific installation** — other models or revisions may differ.
> - **Always turn the aircon off at the isolator before changing any wiring, and never connect the replacement board and the original wall pad at the same time.**

## License

See [LICENSE](LICENSE).
