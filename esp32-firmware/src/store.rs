//! Settings in NVS, as JSON (so fields can be added without a migration: missing ones take
//! their defaults).

use aircon_control::Settings;
use esp_idf_svc::nvs::{EspDefaultNvs, EspDefaultNvsPartition};
use log::{info, warn};

const NAMESPACE: &str = "aircon";
const KEY: &str = "settings";

pub struct Store {
    nvs: EspDefaultNvs,
}

impl Store {
    pub fn new(part: EspDefaultNvsPartition) -> anyhow::Result<Self> {
        Ok(Self { nvs: EspDefaultNvs::new(part, NAMESPACE, true)? })
    }

    pub fn load(&self) -> Settings {
        let mut buf = vec![0u8; 2048];
        match self.nvs.get_blob(KEY, &mut buf) {
            Ok(Some(b)) => match serde_json::from_slice::<Settings>(b) {
                Ok(s) => return s,
                Err(e) => warn!("saved settings unreadable ({e}), using defaults"),
            },
            Ok(None) => info!("no saved settings, using defaults"),
            Err(e) => warn!("reading settings failed ({e}), using defaults"),
        }
        Settings::default()
    }

    pub fn save(&self, s: &Settings) {
        let json = serde_json::to_vec(s).expect("settings serialize");
        if let Err(e) = self.nvs.set_blob(KEY, &json) {
            warn!("saving settings failed: {e}");
        }
    }
}
