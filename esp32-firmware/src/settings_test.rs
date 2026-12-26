//! Test builds only (`--features settings_test`): checks on the real board that network
//! settings that don't work are given up, and the old ones come back. Publish one of the
//! names below to `<base>/settings_test/set`. The result goes to `<base>/settings_test` once
//! the board is connected again. No passwords go over MQTT: the variants are made here.

use aircon_control::discovery;
use aircon_control::net::NetSettings;

use crate::{App, now_ms};

fn variant(name: &str, good: &NetSettings) -> Option<NetSettings> {
    let mut s = good.clone();
    match name {
        // Goes through the broker reconnection and the saving, and should be kept.
        "same" => {}
        "bad_ssid" => s.wifi_ssid = "no such network 7f3a".into(),
        "bad_wifi_password" => s.wifi_password = "not the password 7f3a".into(),
        // Reserved for documentation: nothing answers there.
        "bad_host" => s.mqtt_host = "192.0.2.1".into(),
        // Refused by `check`, so the board shouldn't even disconnect.
        "invalid" => s.mqtt_host = "mqtt://nope".into(),
        _ => return None,
    }
    Some(s)
}

impl App {
    pub fn settings_test(&mut self, name: &str) {
        let before = self.net.clone();
        let r = match variant(name.trim(), &before) {
            Some(s) => self.try_net(s),
            None => Err("no such test"),
        };
        if let Err(e) = r {
            self.test_report = Some(format!("refused: {e}"));
            self.publish_test_report();
        }
    }

    pub fn set_test_report(&mut self, failure: Option<&str>) {
        let r = failure.map_or("kept".into(), |why| format!("went back: {why}"));
        self.test_report = Some(format!("{r}; at {} s", now_ms() / 1000));
        self.publish_test_report();
    }

    pub fn publish_test_report(&mut self) {
        if !self.mqtt_up {
            return; // again once connected
        }
        let r = self.test_report.take().unwrap_or_else(|| "connected".into());
        let msg = format!("{r}; {}", self.saved());
        self.publish_raw(&discovery::topic(&self.node_id, "settings_test"), &msg, false);
    }

    fn saved(&self) -> String {
        let same = self.store.load_net().is_some_and(|s| s == self.net);
        format!("source={:?} saved_matches_used={same}", self.net_source)
    }
}
