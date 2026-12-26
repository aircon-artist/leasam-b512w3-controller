//! The aircon controller's logic, kept apart from the ESP32's hardware and network so it
//! can be tested on a PC (`cargo test -p aircon-control`). The firmware (`esp32-firmware/`)
//! feeds it time, readings and messages, and acts on what it decides.

pub mod discovery;
pub mod ha;
pub mod hotspot_test;
pub mod mdns;
pub mod net;
pub mod setup;
pub mod web;
pub mod tablet;
pub mod thermostat;
pub mod unit;

pub use unit::{Applied, Controller, Settings};

/// Deserializes `f32`s by way of `f64`. The ESP32's Xtensa LLVM backend can't compile
/// serde_json's `f32` parser (a float constant pool it can't select:
/// <https://github.com/esp-rs/rust/issues/282>), so nothing the firmware deserializes may
/// use it directly. Use with `#[serde(deserialize_with = "...")]`.
pub mod de_f32 {
    use serde::{Deserialize, Deserializer};

    pub fn f32<'de, D: Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
        f64::deserialize(d).map(|v| v as f32)
    }

    pub fn option<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f32>, D::Error> {
        Option::<f64>::deserialize(d).map(|v| v.map(|v| v as f32))
    }
}
