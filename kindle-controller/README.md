# Kindle Wall Controller

> **⚠️ Use at your own risk.** This is the touchscreen front-end for the system in [`replacement-board/`](../replacement-board/). See the [top-level safety notice](../README.md#safety).

A full-screen Rust e-ink touch UI that turns a jailbroken **Kindle Paperwhite 10th gen (PW4)** into a wall-mounted aircon controller. It connects to Home Assistant over Wi-Fi (WebSocket API), displays local weather, 24-hour forecast, room temperatures, and aircon controls, and reports its own battery and Wi-Fi diagnostics back to Home Assistant.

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

The compiled binary lands at `target/armv7-unknown-linux-musleabihf/release/aircon-wall-controller`.

### 3. Stage files and configure Home Assistant access

1. Copy the compiled binary into `kual/aircon-controller/bin/`.
2. Copy `config.example.toml` to `kual/aircon-controller/config.toml`.
3. Edit `config.toml` and set:
   - Your Home Assistant URL using its **IP address** (static musl binaries cannot resolve `.local` hostnames).
   - A Home Assistant **long-lived access token** (created from your HA user profile).
   - Your `weather.*` entity ID (aircon entities are matched automatically from the ESP32's MQTT device).

### 4. Install and run on the Kindle

1. Copy the `kual/aircon-controller` folder onto the Kindle at `/mnt/us/extensions/aircon-controller/` (over USB or via `scp`).
2. *(Optional)* Copy `kual/aircon-controller/aircon-controller.sh` to `/mnt/us/documents/` to add an *Aircon Wall Controller* launcher tile to the Kindle Library.
3. Launch it from the Library tile or KUAL (*Aircon Wall Controller → Start*).
4. *(Optional)* To boot straight into the wall controller without starting the Kindle UI, run over SSH:

   ```bash
   sh /mnt/us/extensions/aircon-controller/upstart/autostart.sh install
   ```

   Use the **⋮** menu in the top-right corner of the controller at any time to toggle the backlight, exit back to the Kindle UI, or reboot.

### 5. Mount it on the wall

Print the 3D-printable wall mount in [`case/`](case/) and connect the Kindle to the USB power board behind the wall plate.

## Detailed technical documentation

For deep dives on e-ink refresh/ghosting management, the ROHM BD71827 low-current charge guard, idle power behavior, PC preview rendering, and upstart scripts, see [`docs/kindle-controller-technical.md`](../docs/kindle-controller-technical.md).
