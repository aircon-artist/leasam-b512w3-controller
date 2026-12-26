//! Settings in NVS, as JSON (so fields can be added without a migration: missing ones take
//! their defaults).

use aircon_control::Settings;
use aircon_control::net::{self, NetSettings, Saved};
use esp_idf_svc::nvs::{EspDefaultNvs, EspDefaultNvsPartition};
use log::{info, warn};

const NAMESPACE: &str = "aircon";
/// Two copies, since NVS can lose a value if the power goes while it's being replaced.
/// Older firmware only knows the first.
const KEYS: [&str; 2] = ["settings", "settings_b"];
/// Two copies as well: see `Saved`.
const NET_KEYS: [&str; 2] = ["net_a", "net_b"];

pub struct Store {
    nvs: EspDefaultNvs,
}

impl Store {
    pub fn new(part: EspDefaultNvsPartition) -> anyhow::Result<Self> {
        Ok(Self { nvs: EspDefaultNvs::new(part, NAMESPACE, true)? })
    }

    fn copies(&self) -> [Option<(u32, Settings)>; 2] {
        KEYS.map(|key| {
            let mut buf = vec![0u8; 2048];
            match self.nvs.get_blob(key, &mut buf) {
                Ok(Some(b)) => Settings::from_saved(b).map_err(|e| warn!("saved {key} unreadable: {e}")).ok(),
                Ok(None) => None,
                Err(e) => {
                    warn!("reading {key} failed: {e}");
                    None
                }
            }
        })
    }

    pub fn load(&self) -> Settings {
        match Settings::newest(self.copies()) {
            Some((_, _, s)) => s,
            None => {
                info!("no saved settings, using defaults");
                Settings::default()
            }
        }
    }

    /// Losing power meanwhile leaves the old ones.
    pub fn save(&self, s: &Settings) {
        let (i, n) = match Settings::newest(self.copies()) {
            Some((_, _, old)) if old == *s => return,
            Some((i, n, _)) => (1 - i, n.saturating_add(1)),
            None => (0, 1),
        };
        if let Err(e) = self.nvs.set_blob(KEYS[i], s.to_saved(n).as_bytes()) {
            warn!("saving settings failed: {e}");
        }
    }

    fn net_copies(&self) -> [Option<Saved>; 2] {
        NET_KEYS.map(|key| {
            let mut buf = vec![0u8; 2048];
            match self.nvs.get_blob(key, &mut buf) {
                Ok(Some(b)) => serde_json::from_slice(b).map_err(|e| warn!("saved {key} unreadable: {e}")).ok(),
                Ok(None) => None,
                Err(e) => {
                    warn!("reading {key} failed: {e}");
                    None
                }
            }
        })
    }

    pub fn load_net(&self) -> Option<NetSettings> {
        net::newest(self.net_copies()).map(|(_, c)| c.net)
    }

    /// Saves them and reads them back. Losing power meanwhile leaves the old ones.
    pub fn save_net(&self, new: &NetSettings) -> bool {
        if self.load_net().as_ref() == Some(new) {
            return true;
        }
        let (i, copy) = net::next_copy(self.net_copies(), new.clone());
        let json = serde_json::to_vec(&copy).expect("settings serialize");
        if let Err(e) = self.nvs.set_blob(NET_KEYS[i], &json) {
            warn!("saving the network settings failed: {e}");
        }
        self.load_net().as_ref() == Some(new)
    }
}
