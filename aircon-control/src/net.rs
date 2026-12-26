//! The board's network settings, and trying new ones without risking the ones that work.

use serde::{Deserialize, Serialize};

/// Wi-Fi and MQTT. Saved on the board as JSON.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetSettings {
    pub wifi_ssid: String,
    /// Empty for an open network.
    pub wifi_password: String,
    pub mqtt_host: String,
    pub mqtt_port: u16,
    /// Empty for a broker that needs no login.
    pub mqtt_user: String,
    pub mqtt_password: String,
}

impl Default for NetSettings {
    fn default() -> Self {
        Self {
            wifi_ssid: String::new(),
            wifi_password: String::new(),
            mqtt_host: String::new(),
            mqtt_port: 1883,
            mqtt_user: String::new(),
            mqtt_password: String::new(),
        }
    }
}

/// Without the passwords, so they can't end up in a log.
impl std::fmt::Debug for NetSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Wi-Fi {:?}, MQTT {:?} port {}", self.wifi_ssid, self.mqtt_host, self.mqtt_port)
    }
}

impl NetSettings {
    /// Whether there's a network to connect to at all. A new board has none.
    pub fn configured(&self) -> bool {
        !self.wifi_ssid.is_empty() && !self.mqtt_host.is_empty()
    }

    /// As `check`, but the MQTT address may be empty: the board then looks for it.
    pub fn check_form(&self) -> Result<(), &'static str> {
        if self.mqtt_host.is_empty() { Self { mqtt_host: "auto".into(), ..self.clone() }.check() } else { self.check() }
    }

    /// Finds mistakes that could never work, as a message for whoever typed them.
    pub fn check(&self) -> Result<(), &'static str> {
        let control = |s: &str| s.chars().any(char::is_control);
        let (ssid, pass, host) = (&self.wifi_ssid, &self.wifi_password, &self.mqtt_host);
        if ssid.is_empty() {
            return Err("Choose a Wi-Fi network");
        }
        if ssid.len() > 32 || ssid.contains('\0') {
            return Err("The Wi-Fi name is too long");
        }
        let pass_ok = match pass.len() {
            0 => true,
            8..=63 => pass.bytes().all(|b| (0x20..0x7F).contains(&b)),
            64 => pass.bytes().all(|b| b.is_ascii_hexdigit()),
            _ => false,
        };
        if !pass_ok {
            return Err("A Wi-Fi password has 8 to 63 letters, numbers or symbols");
        }
        if host.is_empty() {
            return Err("Enter the MQTT address");
        }
        // It goes into a URL, so nothing that means something there.
        if host.len() > 253 || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)) {
            return Err("The MQTT address should be a name or an IP address, without mqtt:// or a port");
        }
        if self.mqtt_port == 0 {
            return Err("The MQTT port should be 1 to 65535");
        }
        if self.mqtt_user.len() > 128 || self.mqtt_password.len() > 128 || control(&self.mqtt_user) || control(&self.mqtt_password) {
            return Err("The MQTT username or password isn't valid");
        }
        if self.mqtt_user.is_empty() && !self.mqtt_password.is_empty() {
            return Err("Enter the MQTT username too");
        }
        Ok(())
    }
}

/// One of the two saved copies. NVS can lose a value altogether if the power goes while it's
/// being replaced, so a save only ever replaces the older copy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    /// Counts saves: the higher one is current.
    pub n: u32,
    pub net: NetSettings,
}

/// The current copy, and which one it is. One that could never work doesn't count.
pub fn newest(copies: [Option<Saved>; 2]) -> Option<(usize, Saved)> {
    copies.into_iter().enumerate().filter_map(|(i, c)| Some((i, c?))).filter(|(_, c)| c.net.check().is_ok()).max_by_key(|(_, c)| c.n)
}

/// Which copy to replace, and with what.
pub fn next_copy(copies: [Option<Saved>; 2], net: NetSettings) -> (usize, Saved) {
    let n = copies.iter().flatten().map(|c| c.n).max().unwrap_or(0).saturating_add(1);
    (newest(copies).map_or(0, |(i, _)| 1 - i), Saved { n, net })
}

/// Which settings to use after a restart: the saved ones, or else those built into the
/// firmware. Built-in ones are saved once they've worked, so that a later firmware doesn't
/// need them.
pub fn at_boot(saved: Option<NetSettings>, built_in: NetSettings) -> (NetSettings, Source) {
    match saved {
        Some(s) if s.check().is_ok() => (s, Source::Saved),
        _ if built_in.configured() => (built_in, Source::BuiltIn),
        _ => (NetSettings::default(), Source::None),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Saved,
    BuiltIn,
    None,
}

/// Long enough for several attempts, since the first often fails.
pub const WIFI_WAIT_MS: u64 = 45_000;
/// From when Wi-Fi is up.
pub const MQTT_WAIT_MS: u64 = 25_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failure {
    Wifi,
    /// Nothing answered as an MQTT broker.
    Mqtt,
    /// Home Assistant wasn't found, and no address was given.
    NotFound,
    /// The broker refused the login.
    MqttLogin,
}

impl Failure {
    /// For the phone's page and the Kindle.
    pub fn text(self) -> &'static str {
        match self {
            Failure::Wifi => "Couldn't join that Wi-Fi network. Check its password.",
            Failure::Mqtt => "Joined the Wi-Fi, but no MQTT broker answered. Check its address.",
            Failure::NotFound => "Joined the Wi-Fi, but couldn't find Home Assistant. Enter the MQTT address.",
            Failure::MqttLogin => "Joined the Wi-Fi, but the MQTT username or password is wrong.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Wait,
    /// They work: save them.
    Keep,
    /// Reconnect with the old ones.
    GoBack(Failure),
}

/// Trying new settings. The board uses them meanwhile, but they aren't saved, so a restart
/// at any point brings the old ones back.
pub struct Trial {
    pub old: NetSettings,
    pub new: NetSettings,
    began: u64,
    wifi_up_at: Option<u64>,
}

impl Trial {
    pub fn new(old: NetSettings, new: NetSettings, now: u64) -> Self {
        Self { old, new, began: now, wifi_up_at: None }
    }

    /// Call every second or so. `login_refused`: the broker answered, and said no.
    pub fn step(&mut self, now: u64, wifi_up: bool, mqtt_up: bool, login_refused: bool) -> Step {
        if wifi_up && mqtt_up {
            return Step::Keep;
        }
        if login_refused {
            return Step::GoBack(Failure::MqttLogin);
        }
        if wifi_up {
            self.wifi_up_at.get_or_insert(now);
        }
        // Wi-Fi that comes and goes doesn't restart the clock.
        match self.wifi_up_at {
            Some(t) if now.saturating_sub(t) >= MQTT_WAIT_MS => Step::GoBack(if wifi_up { Failure::Mqtt } else { Failure::Wifi }),
            None if now.saturating_sub(self.began) >= WIFI_WAIT_MS => Step::GoBack(Failure::Wifi),
            _ => Step::Wait,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> NetSettings {
        NetSettings {
            wifi_ssid: "Home".into(),
            wifi_password: "correct horse".into(),
            mqtt_host: "192.168.1.10".into(),
            ..Default::default()
        }
    }

    fn with(f: impl FnOnce(&mut NetSettings)) -> Result<(), &'static str> {
        let mut s = good();
        f(&mut s);
        s.check()
    }

    #[test]
    fn good_settings_pass() {
        assert_eq!(good().check(), Ok(()));
        assert!(with(|s| s.wifi_password = String::new()).is_ok());
        assert!(with(|s| s.wifi_password = "a".repeat(64)).is_ok());
        assert!(with(|s| s.wifi_ssid = "Café ☕ upstairs".into()).is_ok());
        assert!(with(|s| s.mqtt_host = "home-assistant.local".into()).is_ok());
        assert!(with(|s| (s.mqtt_user, s.mqtt_password) = ("aircon".into(), "p@ss: wörd".into())).is_ok());
    }

    #[test]
    fn mistakes_are_caught() {
        for ssid in [String::new(), "x".repeat(33), "é".repeat(17), "a\0b".into()] {
            assert!(with(|s| s.wifi_ssid = ssid).is_err());
        }
        for p in ["short".to_string(), "x".repeat(65), "z".repeat(64), "pässword1".into(), "tab\tinside".into()] {
            assert!(with(|s| s.wifi_password = p).is_err());
        }
        for h in ["", "mqtt://10.0.0.1", "10.0.0.1:1883", "a b", "user@host", "host/path"] {
            assert!(with(|s| s.mqtt_host = h.into()).is_err(), "{h}");
        }
        assert!(with(|s| s.mqtt_port = 0).is_err());
        assert!(with(|s| s.mqtt_password = "but no user".into()).is_err());
        assert!(with(|s| s.mqtt_user = "x".repeat(129)).is_err());
    }

    #[test]
    fn passwords_stay_out_of_logs() {
        let s = NetSettings { mqtt_user: "u".into(), mqtt_password: "hunter2hunter2".into(), ..good() };
        let d = format!("{s:?}");
        assert!(!d.contains("correct horse") && !d.contains("hunter2"), "{d}");
    }

    #[test]
    fn they_survive_saving_and_missing_fields() {
        let s = NetSettings { mqtt_port: 8883, mqtt_user: "u".into(), ..good() };
        assert_eq!(serde_json::from_str::<NetSettings>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
        let old: NetSettings = serde_json::from_str(r#"{"wifi_ssid":"Home","mqtt_host":"h","from_later":1}"#).unwrap();
        assert_eq!((old.mqtt_port, old.configured()), (1883, true));
    }

    #[test]
    fn saved_settings_win_over_built_in_ones() {
        let built = NetSettings { wifi_ssid: "Built in".into(), ..good() };
        assert_eq!(at_boot(Some(good()), built.clone()), (good(), Source::Saved));
        assert_eq!(at_boot(None, built.clone()), (built.clone(), Source::BuiltIn));
        for bad in [NetSettings::default(), NetSettings { wifi_password: "short".into(), ..good() }] {
            assert_eq!(at_boot(Some(bad), built.clone()), (built.clone(), Source::BuiltIn));
        }
        assert_eq!(at_boot(None, NetSettings::default()).1, Source::None);
    }

    #[test]
    fn a_save_never_touches_the_current_copy() {
        let net = |i: u32| NetSettings { wifi_ssid: format!("net {i}"), ..good() };
        let mut copies = [None, None];
        for i in 1..20 {
            let before = newest(copies.clone());
            let (slot, c) = next_copy(copies.clone(), net(i));
            assert!(before.clone().is_none_or(|(cur, _)| cur != slot));
            // Power lost while writing: that copy may be gone, but the current one isn't.
            let mut lost = copies.clone();
            lost[slot] = None;
            assert_eq!(newest(lost), before);
            copies[slot] = Some(c);
            assert_eq!(newest(copies.clone()).unwrap().1.net, net(i));
        }
    }

    #[test]
    fn a_bad_copy_doesnt_hide_a_good_one() {
        let ok = Saved { n: 1, net: good() };
        let copies = [Some(ok.clone()), Some(Saved { n: 7, net: NetSettings::default() })];
        assert_eq!(newest(copies.clone()), Some((0, ok)));
        let (slot, c) = next_copy(copies, good());
        assert_eq!((slot, c.n), (1, 8));
    }

    fn trial() -> Trial {
        Trial::new(good(), NetSettings { wifi_ssid: "New".into(), ..good() }, 1_000)
    }

    #[test]
    fn working_settings_are_kept() {
        let mut t = trial();
        assert_eq!(t.step(2_000, false, false, false), Step::Wait);
        assert_eq!(t.step(40_000, true, false, false), Step::Wait);
        assert_eq!(t.step(60_000, true, true, false), Step::Keep);
    }

    #[test]
    fn wifi_that_never_comes_up_goes_back() {
        let mut t = trial();
        assert_eq!(t.step(1_000 + WIFI_WAIT_MS - 1, false, false, false), Step::Wait);
        assert_eq!(t.step(1_000 + WIFI_WAIT_MS, false, false, false), Step::GoBack(Failure::Wifi));
    }

    #[test]
    fn no_broker_goes_back() {
        let mut t = trial();
        assert_eq!(t.step(5_000, true, false, false), Step::Wait);
        assert_eq!(t.step(5_000 + MQTT_WAIT_MS - 1, true, false, false), Step::Wait);
        assert_eq!(t.step(5_000 + MQTT_WAIT_MS, true, false, false), Step::GoBack(Failure::Mqtt));
        assert_eq!(trial().step(5_000, true, false, true), Step::GoBack(Failure::MqttLogin));
    }

    #[test]
    fn it_always_ends_even_with_flapping_wifi() {
        let mut t = trial();
        let end = (0..600u64).find(|s| t.step(1_000 + s * 1000, s % 3 == 2, false, false) != Step::Wait).unwrap();
        assert!(end * 1000 <= WIFI_WAIT_MS + MQTT_WAIT_MS, "{end}");
    }

    /// A stale "connected" from the old broker mustn't count before the new Wi-Fi is up.
    #[test]
    fn mqtt_without_wifi_isnt_enough() {
        assert_eq!(trial().step(2_000, false, true, false), Step::Wait);
    }
}
