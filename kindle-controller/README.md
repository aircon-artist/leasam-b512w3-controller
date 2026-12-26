# Kindle Wall Controller

> **⚠️ Use at your own risk.** This is the touchscreen front-end for the system in [`replacement-board/`](../replacement-board/). See the [top-level safety notice](../README.md#safety).

A full-screen Rust e-ink touch UI that turns a jailbroken **Kindle Paperwhite 10th gen (PW4)** into a wall-mounted aircon controller. It talks to the aircon board's ESP32-S3 over the USB cable that powers it, so Wi-Fi can stay off: the board sends the aircon's state, the room temperatures and the weather (which it gets from Home Assistant), and the Kindle sends taps back. The Kindle's battery, uptime and Wi-Fi diagnostics show up on the board's **Aircon** device in Home Assistant, which also has a **Tablet Wi-Fi** switch and the charge thresholds.

![Kindle Paperwhite wall controller](preview.jpg)

## Setup instructions

### 1. Prerequisites

- A jailbroken **Kindle Paperwhite 10th gen** (tested on firmware 5.16.4) with SSH / USBNetwork or USB storage access.
- On your computer: [Rust (`rustup`)](https://rustup.rs/) and [Zig 0.17.x](https://ziglang.org/download/) (used to cross-compile the e-ink display library without needing Docker or a full ARM toolchain).

### 2. Build the binary

```bash
rustup target add armv7-unknown-linux-musleabihf
git submodule update --init kindle-controller/vendor/FBInk
cd kindle-controller
cargo kindle
```

The compiled binary lands at `../target/armv7-unknown-linux-musleabihf/release/aircon-wall-controller` (the repository's Cargo workspace keeps one `target/` at the top).

### 3. Stage files

1. Copy the compiled binary into `kual/aircon-controller/bin/`.
2. *(Optional)* Copy `config.example.toml` to `kual/aircon-controller/config.toml` to change display, touch or framework settings. Nothing in it is required: Home Assistant, the weather entity and the rooms are all set up on the aircon board ([`esp32-firmware/`](../esp32-firmware/)).

### 4. Install and run on the Kindle

1. Copy the `kual/aircon-controller` folder onto the Kindle at `/mnt/us/extensions/aircon-controller/` (over USB or via `scp`).
2. *(Optional)* Copy `kual/aircon-controller/aircon-controller.sh` to `/mnt/us/documents/` to add an *Aircon Wall Controller* launcher tile to the Kindle Library.
3. Launch it from the Library tile or KUAL (*Aircon Wall Controller → Start*).
4. *(Optional)* To boot straight into the wall controller without starting the Kindle UI, run over SSH:

   ```bash
   sh /mnt/us/extensions/aircon-controller/upstart/autostart.sh install
   ```

   Use the **⋮** menu in the top-right corner of the controller at any time to toggle the backlight or Wi-Fi, set up the aircon board's Wi-Fi from a phone, exit back to the Kindle UI, or reboot.

The controller turns the Kindle's USB port into a serial link (`bin/usb-gadget.sh`) while it runs, and gives it back to USB drive mode when stopped. Wi-Fi follows the **Tablet Wi-Fi** switch on the Aircon device, and comes on by itself if the link to the board is down for a minute, so you can always reach the Kindle over SSH to update it. The Kindle joins the network the board uses, once that's set up, rather than the one in its own settings.

### 5. Mount it on the wall

Print the 3D-printable wall mount in [`case/`](case/) and connect the Kindle to the USB power board behind the wall plate.

## Detailed technical documentation

For deep dives on e-ink refresh/ghosting management, the ROHM BD71827 low-current charge guard, idle power behavior, PC preview rendering, and upstart scripts, see [`docs/kindle-controller-technical.md`](../docs/kindle-controller-technical.md).
