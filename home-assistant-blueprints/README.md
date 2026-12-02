# Home Assistant Blueprints

Two Home Assistant automation blueprints (requires **Home Assistant 2024.10 or later**) that pair with the ESP32 aircon controller and the Kindle wall controller:

- **`aircon_rooms.yaml`** (*Aircon rooms*) — Lets you pick up to four temperature sensors in Home Assistant and forwards their names and live readings to the ESP32 thermostat over MQTT. The Kindle wall controller automatically displays these same rooms.
- **`tablet_charging.yaml`** (*Tablet charging*) — Automatically switches the ESP32's **Tablet output** on and off to keep a wall-mounted battery in a healthy range (default **40%–75%**) instead of holding it at 100% continuously, with a fail-safe if battery reporting goes stale. **This blueprint is no longer necessary for the Kindle**, as the Kindle firmware shuts off battery supply on its own; it is kept here only if you use another tablet or want HA-managed charge limits.

## How to install

1. Copy `aircon_rooms.yaml` (and optionally `tablet_charging.yaml`) into `config/blueprints/automation/aircon/` in your Home Assistant config directory (or, if hosted publicly, import by raw URL under *Settings → Automations & scenes → Blueprints → Import blueprint*).
2. Reload automations (*Developer tools → YAML → Reload automations*).
3. Under *Settings → Automations & scenes → Blueprints*, click **Create automation**:
   - For **Aircon rooms**, pick your **Aircon** MQTT device and up to four room temperature sensors.
   - *(Optional, not needed for the Kindle)* For **Tablet charging**, pick the tablet's **Battery level** sensor and the Aircon's **Tablet output** switch.
