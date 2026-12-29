//! Puts the Kindle on the Wi-Fi network the aircon board uses, instead of the one in
//! Amazon's settings. Until the board has one, Amazon's is left alone.
//!
//! Amazon's manager (the `wifid` job) is stopped meanwhile, and `wpa_supplicant` (the `wifis`
//! job, which keeps running) is told over its control socket which network to join, so no
//! password appears in a command line. Nothing of Amazon's is changed on disk. If it doesn't
//! work, and when the controller exits, `wifid` is started again and takes over; a reboot
//! does the same.

use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use aircon_link::WifiNetwork;
use anyhow::{Context, Result, bail, ensure};
use log::{info, warn};

use crate::{lipc, tablet};

/// What it does to the Kindle, apart from talking to wpa_supplicant.
pub trait System: Send {
    /// The switch the controller has always used. It also loads the driver.
    fn enable(&self, on: bool) -> bool;
    fn manager_running(&self) -> bool;
    /// Starts it, and waits until it's listening, or stops it.
    fn manager(&self, start: bool) -> bool;
    /// Gets an address and keeps it renewed. False if there's none to be had, or on `stop`.
    fn start_dhcp(&self, stop: &AtomicBool) -> bool;
    fn stop_dhcp(&self);
    /// Whether it's on a network, whatever the switch says.
    fn connected(&self) -> bool;
}

/// The real one.
pub struct Kindle;

const MANAGER: &str = "wifid";
/// How long Amazon's manager may take to start listening. Normally under a second.
const MANAGER_READY: Duration = Duration::from_secs(5);
pub const INTERFACE: &str = "wlan0";
const DHCP_PID: &str = "/var/run/udhcpc.wlan0.pid";
const DHCP_TIMEOUT: Duration = Duration::from_secs(40);

impl System for Kindle {
    fn enable(&self, on: bool) -> bool {
        tablet::set_wifi(on)
    }

    fn manager_running(&self) -> bool {
        !lipc::job_stopped(MANAGER)
    }

    fn manager(&self, start: bool) -> bool {
        lipc::run(if start { "start" } else { "stop" }, &[MANAGER]);
        if self.manager_running() != start {
            return false;
        }
        if start {
            // The switch does nothing until it's listening: then it would connect whatever
            // the switch says.
            let began = Instant::now();
            while lipc::get_string("com.lab126.wifid", "cmState").is_none() {
                if began.elapsed() >= MANAGER_READY {
                    warn!("Wi-Fi: {MANAGER} is slow to start");
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        true
    }

    fn start_dhcp(&self, stop: &AtomicBool) -> bool {
        self.stop_dhcp();
        // As wifid runs it. It goes into the background once it has an address.
        let args = ["-R", "-n", "-S", "361", "-p", DHCP_PID, "-i", INTERFACE];
        let child = Command::new("udhcpc").args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        let Ok(mut child) = child.inspect_err(|e| warn!("can't run udhcpc: {e}")) else { return false };
        let began = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return status.success(),
                Ok(None) if began.elapsed() < DHCP_TIMEOUT && !stop.load(Ordering::SeqCst) => std::thread::sleep(Duration::from_millis(200)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
            }
        }
    }

    fn stop_dhcp(&self) {
        let Some(pid) = std::fs::read_to_string(DHCP_PID).ok().and_then(|s| s.trim().parse::<u32>().ok()) else { return };
        // The number may be another process's by now.
        if std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == "udhcpc") {
            lipc::run("kill", &[&pid.to_string()]);
        }
    }

    fn connected(&self) -> bool {
        address(INTERFACE).is_some()
    }
}

/// A network interface's IPv4 address, while it's up and has a connection.
pub fn address(interface: &str) -> Option<Ipv4Addr> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills in `list`, freed below.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        warn!("can't list the network interfaces: {}", std::io::Error::last_os_error());
        return None;
    }
    let running = (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_uint;
    let mut found = None;
    let mut next = list;
    // SAFETY: a linked list of valid entries that ends in null. An address may be null; one
    // of family AF_INET is a sockaddr_in.
    while let Some(i) = unsafe { next.as_ref() } {
        next = i.ifa_next;
        let name = unsafe { std::ffi::CStr::from_ptr(i.ifa_name) };
        if name.to_bytes() != interface.as_bytes() || i.ifa_flags & running != running {
            continue;
        }
        if unsafe { i.ifa_addr.as_ref() }.is_some_and(|a| i32::from(a.sa_family) == libc::AF_INET) {
            let a = unsafe { i.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned() };
            found = Some(Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr)));
            break;
        }
    }
    // SAFETY: from getifaddrs, and not used after this.
    unsafe { libc::freeifaddrs(list) };
    found
}

/// Files and timings: tests use their own.
#[derive(Clone)]
pub struct Setup {
    /// wpa_supplicant's control socket.
    pub control: PathBuf,
    /// Our end of it.
    pub reply: PathBuf,
    /// There while Amazon's manager is stopped, so that a later run can start it again.
    pub marker: PathBuf,
    /// The last network that worked, for when the board can't say.
    pub saved: PathBuf,
    /// For the driver and wpa_supplicant to start.
    pub start_wait: Duration,
    pub join_wait: Duration,
    pub poll: Duration,
    /// How often the connection is checked, or with Wi-Fi off, that there's none...
    pub check_every: Duration,
    /// ...how many failed checks in a row before joining again (or, with Wi-Fi off, before
    /// trying less often)...
    pub checks: u32,
    /// ...and how long Amazon's manager keeps Wi-Fi before the next attempt.
    pub retry_after: Duration,
    /// Between on and off, when Wi-Fi didn't go off the first time.
    pub off_pause: Duration,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            control: "/var/run/wpa_supplicant/wlan0".into(),
            reply: format!("/var/run/aircon-wpa-{}", std::process::id()).into(),
            marker: "/var/run/aircon-wifi".into(),
            saved: "/var/local/aircon/wifi.json".into(),
            start_wait: Duration::from_secs(20),
            join_wait: Duration::from_secs(30),
            poll: Duration::from_millis(500),
            check_every: Duration::from_secs(30),
            checks: 4,
            retry_after: Duration::from_secs(10 * 60),
            off_pause: Duration::from_secs(1),
        }
    }
}

// ---------- wpa_supplicant ----------

struct Supplicant {
    socket: UnixDatagram,
    reply: PathBuf,
}

impl Supplicant {
    fn open(setup: &Setup) -> Result<Self> {
        let _ = std::fs::remove_file(&setup.reply);
        let socket = UnixDatagram::bind(&setup.reply).context("binding a socket")?;
        let s = Self { socket, reply: setup.reply.clone() };
        s.socket.connect(&setup.control).context("wpa_supplicant isn't there")?;
        s.socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.socket.set_write_timeout(Some(Duration::from_secs(5)))?;
        ensure!(s.ask("PING")?.trim() == "PONG", "wpa_supplicant didn't answer");
        Ok(s)
    }

    fn ask(&self, command: &str) -> Result<String> {
        // Never the whole command in an error: it can have the password in it.
        let name = command.split(' ').next().unwrap_or_default();
        self.socket.send(command.as_bytes()).with_context(|| format!("{name}: sending"))?;
        let mut buf = [0u8; 4096];
        loop {
            let n = self.socket.recv(&mut buf).with_context(|| format!("{name}: no answer"))?;
            // Events start with their level, e.g. `<3>`.
            if buf[0] != b'<' {
                return Ok(String::from_utf8_lossy(&buf[..n]).into_owned());
            }
        }
    }

    fn tell(&self, command: &str) -> Result<()> {
        let answer = self.ask(command)?;
        // The setting's name helps, its value may be secret.
        let name = command.splitn(4, ' ').take(3).collect::<Vec<_>>().join(" ");
        ensure!(answer.trim() == "OK", "{name}: {}", answer.trim());
        Ok(())
    }

    fn join(&self, net: &WifiNetwork) -> Result<()> {
        self.tell("AP_SCAN 1")?;
        self.tell("REMOVE_NETWORK all")?;
        let id: u32 = self.ask("ADD_NETWORK")?.trim().parse().context("ADD_NETWORK")?;
        // In quotes, up to the last one. Not in hex: Amazon's version takes that as the name.
        self.tell(&format!("SET_NETWORK {id} ssid \"{}\"", net.ssid))?;
        self.tell(&format!("SET_NETWORK {id} scan_ssid 1"))?; // for hidden ones
        if net.password.is_empty() {
            self.tell(&format!("SET_NETWORK {id} key_mgmt NONE"))?;
        } else {
            self.tell(&format!("SET_NETWORK {id} key_mgmt WPA-PSK"))?;
            // 64 hex digits are the key itself; a passphrase goes in quotes, up to the last one.
            let psk = if net.password.len() == 64 { net.password.clone() } else { format!("\"{}\"", net.password) };
            self.tell(&format!("SET_NETWORK {id} psk {psk}"))?;
        }
        self.tell(&format!("SELECT_NETWORK {id}"))
    }

    fn status(&self) -> Result<Status> {
        let s = self.ask("STATUS")?;
        let get = |key: &str| s.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='));
        Ok(Status { joined: get("wpa_state") == Some("COMPLETED"), address: get("ip_address").map(str::to_string) })
    }
}

impl Drop for Supplicant {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.reply);
    }
}

struct Status {
    joined: bool,
    address: Option<String>,
}

/// Only what wpa_supplicant would take, and nothing that could be another command.
fn check(net: &WifiNetwork) -> Result<()> {
    let p = &net.password;
    ensure!((1..=32).contains(&net.ssid.len()) && !net.ssid.contains(char::is_control), "bad network name");
    let ok = match p.len() {
        0 => true,
        8..=63 => p.bytes().all(|b| (0x20..0x7F).contains(&b)),
        64 => p.bytes().all(|b| b.is_ascii_hexdigit()),
        _ => false,
    };
    ensure!(ok, "bad password");
    Ok(())
}

// ---------- taking over and handing back ----------

pub struct Takeover<S: System> {
    sys: S,
    setup: Setup,
    /// Give up on whatever it's doing: the controller is exiting, and has to hand back in time.
    stop: Arc<AtomicBool>,
}

impl<S: System> Takeover<S> {
    pub fn new(sys: S, setup: Setup) -> Self {
        Self { sys, setup, stop: Arc::default() }
    }

    /// Joins `net` in place of Amazon's manager. On an error, `hand_back` is still needed.
    pub fn take(&self, net: &WifiNetwork) -> Result<String> {
        check(net)?;
        // wpa_supplicant only runs with Wi-Fi on.
        self.sys.enable(true);
        self.wait(self.setup.start_wait, || Supplicant::open(&self.setup).map(Some))?;
        // First, so that whatever happens next, someone knows to start it again.
        std::fs::write(&self.setup.marker, "").context("writing the marker")?;
        if self.sys.manager_running() && !self.sys.manager(false) {
            bail!("couldn't stop {MANAGER}");
        }
        self.sys.stop_dhcp();
        let wpa = Supplicant::open(&self.setup)?;
        wpa.join(net)?;
        self.wait(self.setup.join_wait, || Ok(wpa.status()?.joined.then_some(()))).context("couldn't join")?;
        ensure!(self.sys.start_dhcp(&self.stop), "no address from the network");
        wpa.status()?.address.context("no address")
    }

    /// Tries until there's an answer. Errors count as not yet.
    fn wait<T>(&self, limit: Duration, f: impl Fn() -> Result<Option<T>>) -> Result<T> {
        let began = Instant::now();
        loop {
            ensure!(!self.stop.load(Ordering::SeqCst), "stopping");
            let r = f();
            if let Ok(Some(t)) = r {
                return Ok(t);
            }
            if began.elapsed() >= limit {
                return Err(r.err().unwrap_or_else(|| anyhow::anyhow!("took too long")));
            }
            std::thread::sleep(self.setup.poll);
        }
    }

    /// Whether we have Wi-Fi, and it works.
    pub fn healthy(&self) -> bool {
        !self.sys.manager_running()
            && Supplicant::open(&self.setup).and_then(|w| w.status()).is_ok_and(|s| s.joined && s.address.is_some())
    }

    /// Gives Wi-Fi back to Amazon's manager, if we, or a run before this one, took it.
    pub fn hand_back(&self) {
        if !self.setup.marker.exists() {
            return;
        }
        self.sys.stop_dhcp();
        // Best effort: Wi-Fi may be off.
        if let Ok(w) = Supplicant::open(&self.setup) {
            let _ = w.tell("REMOVE_NETWORK all");
            let _ = w.tell("AP_SCAN 2"); // as in Amazon's configuration
        }
        if self.sys.manager_running() || self.sys.manager(true) {
            info!("Wi-Fi: handed back to {MANAGER}");
            let _ = std::fs::remove_file(&self.setup.marker);
        } else {
            warn!("Wi-Fi: couldn't start {MANAGER}");
        }
    }

    /// Turns Wi-Fi off again when it's still connected. The switch already says off, so it
    /// has to go on first for Amazon's manager to see a change.
    fn off_again(&self) {
        self.sys.enable(true);
        std::thread::sleep(self.setup.off_pause);
        self.sys.enable(false);
    }

    fn load(&self) -> Option<WifiNetwork> {
        serde_json::from_slice(&std::fs::read(&self.setup.saved).ok()?).ok()
    }

    /// Replaces the file in one go, readable only by root.
    fn save(&self, net: &WifiNetwork) -> Result<()> {
        if self.load().as_ref() == Some(net) {
            return Ok(());
        }
        let new = self.setup.saved.with_extension("new");
        if let Some(dir) = new.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let _ = std::fs::remove_file(&new);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&new)?;
        f.write_all(&serde_json::to_vec(net)?)?;
        f.sync_all()?;
        std::fs::rename(&new, &self.setup.saved)?;
        Ok(())
    }
}

// ---------- the worker ----------

#[derive(Clone, PartialEq)]
struct Want {
    on: bool,
    /// None if the board hasn't said.
    net: Option<WifiNetwork>,
}

/// Does it all on a thread of its own, since joining takes a while. Hands back when dropped.
pub struct BoardWifi {
    tx: Option<Sender<Want>>,
    want: Want,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl BoardWifi {
    pub fn spawn<S: System + 'static>(t: Takeover<S>) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let stop = t.stop.clone();
        let thread = std::thread::Builder::new().name("wifi".into()).spawn(move || work(&t, &rx))?;
        Ok(Self { tx: Some(tx), want: Want { on: false, net: None }, stop, thread: Some(thread) })
    }

    pub fn set_on(&mut self, on: bool) {
        // Once on, the worker keeps it so, and asking again would cut its waits short.
        if on && self.want.on {
            return;
        }
        self.want.on = on;
        self.send();
    }

    pub fn set_network(&mut self, net: WifiNetwork) {
        if self.want.net.as_ref() != Some(&net) {
            self.want.net = Some(net);
            // Until the first `set_on`, Wi-Fi is left as it is.
            if self.want.on {
                self.send();
            }
        }
    }

    fn send(&self) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(self.want.clone());
        }
    }
}

impl Drop for BoardWifi {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.tx = None; // ends the thread
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn work<S: System>(t: &Takeover<S>, rx: &mpsc::Receiver<Want>) {
    let mut want: Option<Want> = None;
    // The network we're on, if we have Wi-Fi.
    let mut current: Option<WifiNetwork> = None;
    // In a row: not connected with Wi-Fi on, or still connected with it off.
    let mut bad_checks = 0;
    let mut retry_at: Option<Instant> = None;
    loop {
        let wait = match retry_at {
            Some(at) => at.saturating_duration_since(Instant::now()),
            None => t.setup.check_every,
        };
        let mut news = match rx.recv_timeout(wait) {
            Ok(w) => Some(w),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        // Only the latest matters.
        while let Ok(w) = rx.try_recv() {
            news = Some(w);
        }
        let told = news.is_some();
        if told {
            want = news;
            retry_at = None;
        }
        let Some(w) = &want else { continue };
        if !w.on {
            current = None;
            retry_at = None;
            if told {
                bad_checks = 0;
                t.hand_back();
                t.sys.enable(false);
            } else if t.sys.connected() {
                // Amazon's manager may have missed the switch, and can connect some
                // seconds later. So this is checked for as long as Wi-Fi is off.
                bad_checks += 1;
                warn!("Wi-Fi: still connected, turning it off again");
                t.off_again();
                if bad_checks >= t.setup.checks {
                    retry_at = Some(Instant::now() + t.setup.retry_after);
                }
            } else {
                bad_checks = 0;
            }
            continue;
        }
        let saved = t.load();
        let wanted = w.net.clone().or_else(|| saved.clone());
        if current.is_some() && current == wanted {
            bad_checks = if t.healthy() { 0 } else { bad_checks + 1 };
            if bad_checks < t.setup.checks {
                continue;
            }
            warn!("Wi-Fi: connection lost, joining again");
        }
        bad_checks = 0;
        // The board's, or else the last one that worked.
        let mut tries: Vec<WifiNetwork> = wanted.into_iter().chain(saved).collect();
        tries.dedup();
        current = None;
        for net in tries {
            if t.stop.load(Ordering::SeqCst) {
                break;
            }
            match t.take(&net) {
                Ok(address) => {
                    info!("Wi-Fi: on {:?} as {address}", net.ssid);
                    if let Err(e) = t.save(&net) {
                        warn!("Wi-Fi: saving the network: {e}");
                    }
                    current = Some(net);
                    break;
                }
                Err(e) => warn!("Wi-Fi: {:?}: {e:#}", net.ssid),
            }
        }
        retry_at = None;
        if current.is_none() {
            t.hand_back();
            t.sys.enable(true);
            retry_at = Some(Instant::now() + t.setup.retry_after);
        } else if w.net.is_some() && current != w.net {
            // On the old network: try the board's again later.
            retry_at = Some(Instant::now() + t.setup.retry_after);
        }
    }
    t.hand_back();
}

/// After a crash.
pub fn recover() {
    let t = Takeover::new(Kindle, Setup::default());
    t.hand_back();
    if !t.setup.marker.exists() {
        disarm_guard();
    }
}

// ---------- trying it out ----------

/// How long `--wifi-test` keeps the network.
const TEST_HOLD: Duration = Duration::from_secs(60);
/// Then another process puts everything back, if this one hasn't...
const GUARD_AFTER: u32 = 200;
/// ...and restarts the Kindle if that hasn't brought an address either.
const GUARD_REBOOT_AFTER: u32 = 120;

/// Takes over with the network read from standard input (`{"ssid": "...", "password": "..."}`)
/// for a minute, then hands back. SSH over Wi-Fi drops meanwhile, so run it in the background
/// with its output in a file.
pub fn test() -> Result<()> {
    let mut json = String::new();
    std::io::stdin().read_to_string(&mut json)?;
    let net: WifiNetwork = serde_json::from_str(&json).map_err(|_| anyhow::anyhow!("expected {{\"ssid\": ..., \"password\": ...}}"))?;
    check(&net)?;
    let setup = Setup::default();
    ensure!(!setup.marker.exists(), "a takeover is already running, or one was cut short");
    start_guard(&setup.marker)?;
    let t = Takeover::new(Kindle, setup);
    let began = Instant::now();
    let r = t.take(&net);
    match &r {
        Ok(a) => info!("test: joined as {a} after {:.1} s", began.elapsed().as_secs_f32()),
        Err(e) => warn!("test: failed after {:.1} s: {e:#}", began.elapsed().as_secs_f32()),
    }
    if r.is_ok() {
        let until = Instant::now() + TEST_HOLD;
        while Instant::now() < until {
            std::thread::sleep(Duration::from_secs(10));
            info!("test: {}", if t.healthy() { "still connected" } else { "NOT connected" });
        }
    }
    t.hand_back();
    if !t.setup.marker.exists() {
        disarm_guard();
    }
    info!("test: over");
    r.map(|_| ())
}

/// There while the guard is needed.
const GUARD_FILE: &str = "/var/run/aircon-wifi-test";

/// Once Wi-Fi has been handed back, the guard mustn't meet a later takeover.
fn disarm_guard() {
    let _ = std::fs::remove_file(GUARD_FILE);
}

/// In a session of its own, so it outlives this process and its terminal.
fn start_guard(marker: &Path) -> Result<()> {
    let m = marker.display();
    let id = std::process::id();
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(GUARD_FILE)
        .and_then(|mut f| f.write_all(id.to_string().as_bytes()))
        .context("another test is still running, or was cut short")?;
    let script = format!(
        "sleep {GUARD_AFTER}; [ \"$(cat {GUARD_FILE})\" = {id} ] || exit 0; \
         p=$(cat {DHCP_PID}); [ \"$(cat /proc/$p/comm)\" = udhcpc ] && kill $p; \
         start {MANAGER}; rm -f {m} {GUARD_FILE}; \
         sleep {GUARD_REBOOT_AFTER}; ifconfig wlan0 | grep -q 'inet addr' || reboot"
    );
    let mut guard = Command::new("setsid")
        .args(["sh", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .inspect_err(|_| disarm_guard())
        .context("starting the guard")?;
    std::thread::sleep(Duration::from_millis(500));
    match guard.try_wait() {
        Ok(None) => Ok(()),
        r => {
            disarm_guard();
            bail!("the guard didn't keep running: {r:?}")
        }
    }
}

#[cfg(test)]
#[path = "wifi_tests.rs"]
mod tests;
