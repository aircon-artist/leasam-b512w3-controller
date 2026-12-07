# Home Assistant Blueprints

An automation blueprint (requires **Home Assistant 2024.10 or later**) that pairs with the ESP32 aircon controller and the Kindle wall controller:

- **`aircon_rooms.yaml`** (*Aircon rooms*): lets you pick up to four temperature sensors in Home Assistant and forwards their names and live readings to the ESP32 thermostat over MQTT. The ESP32 passes the rooms on to the Kindle wall controller over USB.

The old *Tablet charging* blueprint is gone: the Kindle now keeps its own battery between the **Tablet charge start** and **Tablet charge stop** levels, which are number entities on the Aircon device.

## How to install

1. Copy `aircon_rooms.yaml` into `config/blueprints/automation/aircon/` in your Home Assistant config directory (or, if hosted publicly, import by raw URL under *Settings → Automations & scenes → Blueprints → Import blueprint*).
2. Reload automations (*Developer tools → YAML → Reload automations*).
3. Under *Settings → Automations & scenes → Blueprints*, click **Create automation**, pick your **Aircon** MQTT device and up to four room temperature sensors.
