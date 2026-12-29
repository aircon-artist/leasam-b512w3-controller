use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use super::*;

/// What the fake Kindle is up to.
#[derive(Default)]
struct World {
    manager: bool,
    enabled: bool,
    dhcp: bool,
    /// Networks in range: name → password.
    networks: HashMap<String, String>,
    /// The one being set up, then joined.
    fields: HashMap<String, String>,
    joined: Option<String>,
    log: Vec<String>,
    stop_fails: bool,
    dhcp_fails: bool,
    dhcp_slow: bool,
    joins: u32,
    /// Amazon's manager misses the switch while it starts, then connects.
    manager_slow: bool,
    starting: bool,
    /// Turning Wi-Fi off never works.
    off_fails: bool,
    /// Connected by Amazon's manager.
    amazons: bool,
    /// Every change of the switch.
    switched: Vec<bool>,
}

struct Fake(Arc<Mutex<World>>);

impl System for Fake {
    fn enable(&self, on: bool) -> bool {
        let mut w = self.0.lock().unwrap();
        // Only a change does anything.
        if w.enabled != on && w.manager && !w.starting && !w.off_fails {
            w.amazons = on;
        }
        w.enabled = on;
        w.switched.push(on);
        true
    }
    fn manager_running(&self) -> bool {
        self.0.lock().unwrap().manager
    }
    fn manager(&self, start: bool) -> bool {
        let mut w = self.0.lock().unwrap();
        if start || !w.stop_fails {
            w.manager = start;
            w.starting = start && w.manager_slow;
            w.amazons = false;
        }
        w.manager == start
    }
    fn start_dhcp(&self, stop: &AtomicBool) -> bool {
        while self.0.lock().unwrap().dhcp_slow && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(2));
        }
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let mut w = self.0.lock().unwrap();
        w.dhcp = w.joined.is_some() && !w.dhcp_fails;
        w.dhcp
    }
    fn stop_dhcp(&self) {
        self.0.lock().unwrap().dhcp = false;
    }
    fn connected(&self) -> bool {
        let mut w = self.0.lock().unwrap();
        if std::mem::take(&mut w.starting) {
            w.amazons = true;
        }
        w.amazons || w.dhcp
    }
}

/// Answers like the Kindle's wpa_supplicant 2.2. Amazon's takes a name in hex as the name itself.
fn supplicant(w: &mut World, cmd: &str) -> String {
    let p: Vec<&str> = cmd.splitn(4, ' ').collect();
    match p[0] {
        "PING" => return "PONG\n".into(),
        "ADD_NETWORK" => {
            w.fields.clear();
            return "0\n".into();
        }
        "REMOVE_NETWORK" => {
            w.fields.clear();
            w.joined = None;
        }
        "SET_NETWORK" => {
            w.fields.insert(p[2].into(), p[3].into());
        }
        "SELECT_NETWORK" => {
            w.joins += 1;
            let ssid = w.fields["ssid"].clone();
            let ssid = ssid.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(&ssid).to_string();
            let given = match w.fields.get("psk") {
                Some(k) if k.starts_with('"') => k[1..k.len() - 1].to_string(),
                Some(k) => k.clone(),
                None => String::new(),
            };
            w.joined = (w.networks.get(&ssid) == Some(&given)).then_some(ssid);
        }
        "AP_SCAN" => {}
        "STATUS" => {
            return match &w.joined {
                Some(s) => format!("ssid={s}\nwpa_state=COMPLETED\n{}", if w.dhcp { "ip_address=10.0.0.9\n" } else { "" }),
                None => "wpa_state=SCANNING\n".into(),
            };
        }
        _ => return "UNKNOWN COMMAND\n".into(),
    }
    "OK\n".into()
}

struct Rig {
    world: Arc<Mutex<World>>,
    setup: Setup,
    dir: PathBuf,
}

impl Rig {
    fn new(name: &str) -> Self {
        // Short: socket paths have a limit.
        let dir = PathBuf::from(format!("/tmp/aw-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ms = Duration::from_millis;
        let setup = Setup {
            control: dir.join("wlan0"),
            reply: dir.join("us"),
            marker: dir.join("marker"),
            saved: dir.join("keep/wifi.json"),
            start_wait: ms(200),
            join_wait: ms(150),
            poll: ms(5),
            check_every: ms(20),
            checks: 3,
            retry_after: ms(300),
            off_pause: ms(5),
        };
        let world = Arc::new(Mutex::new(World {
            manager: true,
            networks: [("Home", "secret-one"), ("Old", "secret-two"), ("Open", "")].map(|(a, b)| (a.into(), b.into())).into(),
            ..Default::default()
        }));
        let (socket, w) = (UnixDatagram::bind(&setup.control).unwrap(), world.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok((n, from)) = socket.recv_from(&mut buf) {
                let cmd = String::from_utf8_lossy(&buf[..n]).into_owned();
                let answer = supplicant(&mut w.lock().unwrap(), &cmd);
                w.lock().unwrap().log.push(cmd);
                if let Some(p) = from.as_pathname() {
                    let _ = socket.send_to(b"<3>CTRL-EVENT-SCAN-RESULTS ", p);
                    let _ = socket.send_to(answer.as_bytes(), p);
                }
            }
        });
        Self { world, setup, dir }
    }

    fn takeover(&self) -> Takeover<Fake> {
        Takeover::new(Fake(self.world.clone()), self.setup.clone())
    }

    fn w(&self) -> std::sync::MutexGuard<'_, World> {
        self.world.lock().unwrap()
    }

    /// Waits for the worker to get there.
    fn until(&self, what: &str, f: impl Fn(&World) -> bool) {
        let began = Instant::now();
        while !f(&self.w()) {
            assert!(began.elapsed() < Duration::from_secs(5), "never: {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn handed_back(&self) -> bool {
        let w = self.w();
        w.manager && !w.dhcp && !self.setup.marker.exists()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn net(ssid: &str, password: &str) -> WifiNetwork {
    WifiNetwork { ssid: ssid.into(), password: password.into() }
}

#[test]
fn takes_over_and_hands_back() {
    let r = Rig::new("take");
    let t = r.takeover();
    t.hand_back();
    assert!(r.w().log.is_empty(), "nothing to hand back yet");
    assert_eq!(t.take(&net("Home", "secret-one")).unwrap(), "10.0.0.9");
    assert!(r.setup.marker.exists() && !r.w().manager);
    assert!(r.w().enabled);
    assert!(t.healthy());
    r.w().joined = None;
    assert!(!t.healthy());
    t.hand_back();
    assert!(r.handed_back());
    assert_eq!(r.w().log.last().unwrap(), "AP_SCAN 2");
    assert!(!r.setup.reply.exists());
}

#[test]
fn networks_are_set_up_the_way_wpa_supplicant_wants() {
    let r = Rig::new("fields");
    let t = r.takeover();
    t.take(&net("Open", "")).unwrap();
    assert_eq!(r.w().fields["key_mgmt"], "NONE");
    assert!(!r.w().fields.contains_key("psk"));
    let odd = r#"a "quoted" pass"#;
    r.w().networks.insert("Café".into(), odd.into());
    t.take(&net("Café", odd)).unwrap();
    assert_eq!(r.w().fields["ssid"], "\"Café\"");
    assert_eq!(r.w().fields["psk"], r#""a "quoted" pass""#);
    r.w().networks.insert(r#"My "net""#.into(), String::new());
    t.take(&net(r#"My "net""#, "")).unwrap();
    let key = "0123456789abcdef".repeat(4);
    r.w().networks.insert("Key".into(), key.clone());
    t.take(&net("Key", &key)).unwrap();
    assert_eq!(r.w().fields["psk"], key);
    let before = r.w().log.len();
    for bad in [net("", ""), net("two\nlines", ""), net("Home", "short"), net("Home", "two\nlines!"), net(&"x".repeat(33), ""), net("Home", &"g".repeat(64))] {
        assert!(t.take(&bad).is_err());
    }
    assert_eq!(r.w().log.len(), before, "never sent");
}

#[test]
fn errors_dont_have_the_password() {
    let r = Rig::new("secret");
    let t = r.takeover();
    let e = format!("{:?}", t.take(&net("Home", "secret-bad")).unwrap_err());
    assert!(!e.contains("secret-bad"), "{e}");
    let s = Supplicant::open(&r.setup).unwrap();
    let e = format!("{:?}", s.tell("BOGUS 0 psk \"secret-bad\"").unwrap_err());
    assert!(e.contains("psk") && !e.contains("secret-bad"), "{e}");
}

#[test]
fn a_failure_gives_wifi_back() {
    let r = Rig::new("fail");
    let mut b = BoardWifi::spawn(r.takeover()).unwrap();
    b.set_network(net("Home", "wrong-password"));
    b.set_on(true);
    r.until("a try", |w| w.joins > 0);
    r.until("handed back", |w| w.manager);
    assert!(r.w().enabled, "still on, for Amazon's manager");
    // It works later on.
    r.w().networks.insert("Home".into(), "wrong-password".into());
    r.until("joined", |w| w.dhcp);
    assert!(!r.w().manager);
    drop(b);
    assert!(r.handed_back());

    for (stop_fails, dhcp_fails) in [(true, false), (false, true)] {
        let r = Rig::new("fail2");
        r.w().stop_fails = stop_fails;
        r.w().dhcp_fails = dhcp_fails;
        let t = r.takeover();
        assert!(t.take(&net("Home", "secret-one")).is_err());
        t.hand_back();
        assert!(r.handed_back());
    }
}

#[test]
fn follows_the_board_and_remembers_what_worked() {
    use std::os::unix::fs::PermissionsExt;
    let r = Rig::new("follow");
    let mut b = BoardWifi::spawn(r.takeover()).unwrap();
    b.set_network(net("Old", "secret-two"));
    std::thread::sleep(Duration::from_millis(50));
    assert!(r.w().log.is_empty(), "not until Wi-Fi is wanted");
    b.set_on(true);
    r.until("on Old", |w| w.joined.as_deref() == Some("Old") && w.dhcp);
    b.set_network(net("Home", "secret-one"));
    r.until("on Home", |w| w.joined.as_deref() == Some("Home") && w.dhcp);
    let joins = r.w().joins;
    b.set_network(net("Home", "secret-one"));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.w().joins, joins, "already there");
    assert_eq!(std::fs::metadata(&r.setup.saved).unwrap().permissions().mode() & 0o777, 0o600);
    // One that doesn't work: back to the last that did.
    b.set_network(net("Gone", "secret-three"));
    r.until("tried", |w| w.joins >= joins + 2);
    r.until("back on Home", |w| w.joined.as_deref() == Some("Home") && w.dhcp);
    // Lost: joins again.
    let joins = r.w().joins;
    b.set_network(net("Home", "secret-one"));
    r.w().joined = None;
    r.until("joined again", |w| w.joins > joins && w.dhcp);
    b.set_on(false);
    r.until("off", |w| !w.enabled && w.manager && !w.dhcp);
    drop(b);
    // The board can't say: the last that worked.
    let mut b = BoardWifi::spawn(r.takeover()).unwrap();
    b.set_on(true);
    r.until("on Home", |w| w.joined.as_deref() == Some("Home") && w.dhcp);
    drop(b);
    assert!(r.handed_back());
}

#[test]
fn a_board_without_a_network_leaves_amazons_alone() {
    let r = Rig::new("unset");
    let mut b = BoardWifi::spawn(r.takeover()).unwrap();
    b.set_on(true);
    r.until("on", |w| w.enabled);
    std::thread::sleep(Duration::from_millis(100));
    assert!(r.w().manager && r.w().log.is_empty() && !r.setup.marker.exists());
    // It's set up later.
    b.set_network(net("Home", "secret-one"));
    r.until("on Home", |w| w.joined.as_deref() == Some("Home") && w.dhcp);
}

#[test]
fn exiting_doesnt_wait_for_a_slow_network() {
    for slow_dhcp in [true, false] {
        let mut r = Rig::new(if slow_dhcp { "exit1" } else { "exit2" });
        r.setup.join_wait = Duration::from_secs(30);
        r.w().dhcp_slow = slow_dhcp;
        let mut b = BoardWifi::spawn(r.takeover()).unwrap();
        b.set_network(net("Home", if slow_dhcp { "secret-one" } else { "wrong-password" }));
        b.set_on(true);
        r.until("a try", |w| w.joins > 0);
        let began = Instant::now();
        drop(b);
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(r.handed_back());
    }
}

#[test]
fn amazons_manager_gets_its_time_after_a_failure() {
    let mut r = Rig::new("backoff");
    r.setup.retry_after = Duration::from_secs(30);
    let mut b = BoardWifi::spawn(r.takeover()).unwrap();
    b.set_network(net("Home", "wrong-password"));
    b.set_on(true);
    r.until("a try", |w| w.joins > 0);
    r.until("handed back", |w| w.manager);
    // The main loop may say so again, every minute.
    b.set_on(true);
    b.set_network(net("Home", "wrong-password"));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.w().joins, 1);
    // A new network is tried at once.
    b.set_network(net("Old", "secret-two"));
    r.until("on Old", |w| w.joined.as_deref() == Some("Old") && w.dhcp);
}

#[test]
fn a_run_that_crashed_is_cleaned_up_after() {
    let r = Rig::new("crash");
    r.takeover().take(&net("Home", "secret-one")).unwrap();
    // The process is gone; the next one finds the marker.
    assert!(!r.w().manager);
    r.takeover().hand_back();
    assert!(r.handed_back());
}

#[test]
fn without_wpa_supplicant_amazons_manager_is_left_alone() {
    let r = Rig::new("none");
    let t = Takeover::new(Fake(r.world.clone()), Setup { control: r.dir.join("missing"), ..r.setup.clone() });
    assert!(t.take(&net("Home", "secret-one")).is_err());
    assert!(r.w().manager && !r.setup.marker.exists());
}

#[test]
fn off_is_off_even_if_amazons_manager_misses_it() {
    let r = Rig::new("off");
    r.w().manager_slow = true;
    let mut b = BoardWifi::spawn(r.takeover()).unwrap();
    b.set_network(net("Home", "secret-one"));
    b.set_on(true);
    r.until("on Home", |w| w.dhcp);
    r.w().switched.clear();
    b.set_on(false);
    r.until("off again", |w| w.switched == [false, true, false] && !w.amazons);
    // Then it's left alone.
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.w().switched, [false, true, false]);
    assert!(r.handed_back());
    // Amazon's manager connects by itself later on.
    r.w().amazons = true;
    r.until("off once more", |w| w.switched.len() == 5 && !w.amazons);
    // On still works afterwards.
    b.set_on(true);
    r.until("on Home again", |w| w.enabled && w.dhcp);
}

#[test]
fn off_that_never_works_is_tried_less_often() {
    let mut r = Rig::new("offbad");
    r.setup.retry_after = Duration::from_secs(30);
    r.w().amazons = true;
    r.w().off_fails = true;
    let mut b = BoardWifi::spawn(r.takeover()).unwrap();
    // Until it's told, Wi-Fi is left as it is.
    std::thread::sleep(Duration::from_millis(60));
    assert!(r.w().switched.is_empty());
    b.set_on(false);
    let tries = 1 + 2 * r.setup.checks as usize;
    r.until("tried", |w| w.switched.len() == tries);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(r.w().switched.len(), tries);
    assert!(!r.w().enabled);
    // Turning it on doesn't wait for that.
    b.set_network(net("Home", "secret-one"));
    b.set_on(true);
    r.until("on Home", |w| w.dhcp);
}

#[test]
fn finds_an_interfaces_address() {
    let lo = if cfg!(target_os = "macos") { "lo0" } else { "lo" };
    assert_eq!(address(lo), Some(Ipv4Addr::LOCALHOST));
    assert_eq!(address("nothing0"), None);
}
