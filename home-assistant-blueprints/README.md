# Home Assistant Blueprints

An automation blueprint (requires **Home Assistant 2026.12 or later**) that pairs with the ESP32 aircon controller and the Kindle wall controller:

- **`aircon_rooms.yaml`** (*Aircon rooms*): lets you pick up to four temperature sensors in Home Assistant and forwards their names and live readings to the ESP32 thermostat over MQTT. It also sends the forecast of a weather entity you pick, and the last hour of the rooms' temperatures, for the graphs. The ESP32 passes it all on to the Kindle wall controller over USB.

The old *Tablet charging* blueprint is gone: the Kindle now keeps its own battery between the **Tablet charge start** and **Tablet charge stop** levels, which are number entities on the Aircon device.

## How to install

1. Copy `aircon_rooms.yaml` into `config/blueprints/automation/aircon/` in your Home Assistant config directory (or, if hosted publicly, import by raw URL under *Settings → Automations & scenes → Blueprints → Import blueprint*).
2. Reload automations (*Developer tools → YAML → Reload automations*).
3. Under *Settings → Automations & scenes → Blueprints*, click **Create automation**, pick your **Aircon** MQTT device a weather entity with an hourly forecast, and up to four room temperature sensors.

After updating the blueprint, reload automations and pick the weather entity in your existing automation: it's empty until you do.
