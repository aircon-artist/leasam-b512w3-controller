//! Setting up Wi-Fi from a phone: the board's temporary hotspot, the page on it, and finding
//! the MQTT broker afterwards. The rules (when it may be on, what the Kindle shows) are in
//! `aircon_control::setup`, and the page is in `aircon_control::web`.
//!
//! Two threads: one turns the hotspot on and off and watches the supply, so that a slow
//! phone can't delay the cut-off, and one answers the phone.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use aircon_control::mdns;
use aircon_control::net::NetSettings;
use aircon_control::setup::{SSID, SupplyGuard};
use aircon_control::web::{self, Network, Site, View, Wish};
use anyhow::{Context, Result};
use esp_idf_svc::hal::task::thread::ThreadSpawnConfiguration;
use esp_idf_svc::sys::{self, esp};
use log::{info, warn};

use crate::hw::Shared;
use crate::{Event, WIFI_TX_POWER, now_ms, station_up};

/// Whether the hotspot is on. Locked while changing the Wi-Fi mode, so that turning it off
/// can't cross with the control loop setting the station up.
pub static ON: Mutex<bool> = Mutex::new(false);

/// How long a phone may take to send something...
const READ_TIMEOUT: Duration = Duration::from_millis(1500);
/// ...and its whole request, since others have to wait.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(2500);

pub enum SetupEvent {
    Open,
    CouldntOpen,
    SupplyLow,
    Try(NetSettings),
    /// It's off, for whatever reason.
    Off,
}

/// The hotspot, until it's off.
pub struct Hotspot {
    pub password: String,
    pub url: String,
    site: Arc<Mutex<Site>>,
    stop: Arc<AtomicBool>,
}

impl Hotspot {
    /// Turns it on, on threads of its own. Events carry `id`.
    pub fn start(id: u32, address: Ipv4Addr, current: NetSettings, hw: Arc<Shared>, events: Sender<Event>) -> Result<Self> {
        // Before the password: random numbers are only truly random with the radio on.
        start_radio().context("starting Wi-Fi")?;
        let site = Arc::new(Mutex::new(Site {
            host: address.to_string(),
            token: random(20),
            current,
            networks: Vec::new(),
            view: View::Form(None),
        }));
        let h = Self { password: random(12), url: format!("http://{address}"), site, stop: Arc::new(AtomicBool::new(false)) };
        let (site, stop, password) = (h.site.clone(), h.stop.clone(), h.password.clone());
        // Just below the sampler, whose VRES readings it uses.
        spawn(c"setup", 14, 6144, move || {
            let send = |e| {
                let _ = events.send(Event::Setup(id, e));
            };
            let page = run(&password, address, &site, &stop, &hw, &events, id, &send);
            stop.store(true, Ordering::SeqCst);
            turn_off();
            // It has the ports, which the next setup needs.
            if let Some(p) = page {
                let _ = p.join();
            }
            send(SetupEvent::Off);
        })?;
        Ok(h)
    }

    /// Turns it off, soon.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn show(&self, view: View) {
        self.site.lock().unwrap().view = view;
    }
}

fn spawn(name: &'static std::ffi::CStr, priority: u8, stack: usize, f: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>> {
    ThreadSpawnConfiguration { name: Some(name), priority, stack_size: stack, ..Default::default() }.set()?;
    let r = std::thread::Builder::new().stack_size(stack).spawn(f);
    // Too late to fail: the thread may be running.
    let _ = ThreadSpawnConfiguration::default().set();
    r.context("spawning a thread")
}

/// Returns the page's thread, if it got that far.
#[allow(clippy::too_many_arguments)]
fn run(
    password: &str,
    address: Ipv4Addr,
    site: &Arc<Mutex<Site>>,
    stop: &Arc<AtomicBool>,
    hw: &Shared,
    events: &Sender<Event>,
    id: u32,
    send: &dyn Fn(SetupEvent),
) -> Option<JoinHandle<()>> {
    // Look for networks first: it's quicker without the hotspot.
    site.lock().unwrap().networks = scan();
    if stop.load(Ordering::SeqCst) {
        return None;
    }
    let opened = turn_on(password).map_err(anyhow::Error::from).and_then(|()| {
        let (site, stop, events) = (site.clone(), stop.clone(), events.clone());
        spawn(c"setup_page", 5, 10 * 1024, move || {
            if let Err(e) = serve(address, &site, &stop, &events, id) {
                warn!("setup page: {e:#}");
                let _ = events.send(Event::Setup(id, SetupEvent::CouldntOpen));
            }
        })
    });
    let page = match opened {
        Ok(p) => p,
        Err(e) => {
            warn!("setup: {e:#}");
            send(SetupEvent::CouldntOpen);
            return None;
        }
    };
    info!("setup: hotspot on");
    send(SetupEvent::Open);
    let mut guard = SupplyGuard::default();
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
        if guard.low(now_ms(), hw.vres()) {
            warn!("setup: supply low");
            send(SetupEvent::SupplyLow);
            break;
        }
    }
    Some(page)
}

/// Starts Wi-Fi if it isn't running: a board without settings leaves it off.
fn start_radio() -> Result<(), sys::EspError> {
    let _on = ON.lock().unwrap();
    let mut mode = 0;
    unsafe {
        esp!(sys::esp_wifi_get_mode(&mut mode))?;
        if mode == sys::wifi_mode_t_WIFI_MODE_NULL {
            esp!(sys::esp_wifi_set_mode(sys::wifi_mode_t_WIFI_MODE_STA))?;
        }
        esp!(sys::esp_wifi_start())?; // does nothing if it's running
        esp!(sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER))
    }
}

/// Adds the hotspot to the running station. Raw calls: the wrapper's `set_configuration`
/// would also set the station up again and drop the connection.
fn turn_on(password: &str) -> Result<(), sys::EspError> {
    let mut on = ON.lock().unwrap();
    let mut ap = sys::wifi_ap_config_t {
        ssid_len: SSID.len() as u8,
        authmode: sys::wifi_auth_mode_t_WIFI_AUTH_WPA2_PSK,
        max_connection: 2,
        beacon_interval: 100,
        ..Default::default()
    };
    ap.ssid[..SSID.len()].copy_from_slice(SSID.as_bytes());
    ap.password[..password.len()].copy_from_slice(password.as_bytes());
    let mut conf = sys::wifi_config_t { ap };
    *on = true; // even if only part of this works, `turn_off` has to undo it
    unsafe {
        esp!(sys::esp_wifi_set_mode(sys::wifi_mode_t_WIFI_MODE_APSTA))?;
        esp!(sys::esp_wifi_set_config(sys::wifi_interface_t_WIFI_IF_AP, &mut conf))?;
        esp!(sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER))
    }
}

/// Keeps trying until it's off.
fn turn_off() {
    let mut on = ON.lock().unwrap();
    while *on {
        match esp!(unsafe { sys::esp_wifi_set_mode(sys::wifi_mode_t_WIFI_MODE_STA) }) {
            Ok(()) => *on = false,
            Err(e) => {
                warn!("setup: couldn't turn the hotspot off: {e}");
                drop(on);
                std::thread::sleep(Duration::from_secs(1));
                on = ON.lock().unwrap();
            }
        }
    }
    unsafe { sys::esp_wifi_set_max_tx_power(WIFI_TX_POWER) };
    info!("setup: hotspot off");
}

/// Phones on the hotspot.
pub fn phones() -> usize {
    let mut l = sys::wifi_sta_list_t::default();
    match esp!(unsafe { sys::esp_wifi_ap_get_sta_list(&mut l) }) {
        Ok(()) => l.num.max(0) as usize,
        Err(_) => 0,
    }
}

/// The networks in range. Takes a couple of seconds.
fn scan() -> Vec<Network> {
    let mut n = 0u16;
    if !station_up() {
        // It can't look around while it's trying to join a network.
        let _ = esp!(unsafe { sys::esp_wifi_disconnect() });
    }
    let r = unsafe { esp!(sys::esp_wifi_scan_start(std::ptr::null(), true)).and_then(|()| esp!(sys::esp_wifi_scan_get_ap_num(&mut n))) };
    if let Err(e) = r {
        warn!("setup: looking for networks: {e}");
        return Vec::new();
    }
    let mut n = n.min(40);
    let mut list = vec![sys::wifi_ap_record_t::default(); usize::from(n)];
    if let Err(e) = esp!(unsafe { sys::esp_wifi_scan_get_ap_records(&mut n, list.as_mut_ptr()) }) {
        warn!("setup: looking for networks: {e}");
        return Vec::new();
    }
    list.truncate(usize::from(n));
    web::tidy(
        list.iter()
            .map(|a| {
                let ssid: Vec<u8> = a.ssid.iter().copied().take_while(|b| *b != 0).collect();
                // A name that isn't text couldn't be sent back by the form.
                Network {
                    ssid: String::from_utf8(ssid).unwrap_or_default(),
                    rssi: a.rssi,
                    secured: a.authmode != sys::wifi_auth_mode_t_WIFI_AUTH_OPEN,
                }
            })
            .collect(),
    )
}

/// Letters and digits without look-alikes.
fn random(n: usize) -> String {
    const CHARS: &[u8; 31] = b"abcdefghjkmnpqrstuvwxyz23456789";
    // Drawing again for a 32nd keeps them equally likely.
    let mut draws = std::iter::repeat_with(|| (unsafe { sys::esp_random() } % 32) as usize);
    (0..n).map(|_| CHARS[draws.find(|i| *i < CHARS.len()).unwrap()] as char).collect()
}

/// Answers phones until `stop`. Only on the hotspot's address, so not on the home network.
fn serve(address: Ipv4Addr, site: &Mutex<Site>, stop: &AtomicBool, events: &Sender<Event>, id: u32) -> Result<()> {
    let page = TcpListener::bind((address, 80)).context("port 80")?;
    page.set_nonblocking(true)?;
    // Without this, phones have to use the QR code or type the address.
    let dns = UdpSocket::bind((address, 53)).and_then(|d| d.set_nonblocking(true).map(|()| d)).map_err(|e| warn!("setup: DNS: {e}")).ok();
    let mut buf = [0u8; 512];
    while !stop.load(Ordering::SeqCst) {
        if let Some(d) = &dns {
            // Only a few, or a flood of them would hold up everything else.
            for _ in 0..8 {
                let Ok((n, from)) = d.recv_from(&mut buf) else { break };
                if let Some(a) = web::dns_answer(&buf[..n], address.octets()) {
                    let _ = d.send_to(&a, from);
                }
            }
        }
        match page.accept() {
            Ok((c, _)) => {
                if let Err(e) = answer(c, site, stop, events, id) {
                    info!("setup page: {e}");
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                warn!("setup page: {e}");
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
    Ok(())
}

/// A phone's request, for as long as it may take.
struct Limited<'a> {
    from: &'a TcpStream,
    began: Instant,
    stop: &'a AtomicBool,
}

impl Read for Limited<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = REQUEST_TIMEOUT.saturating_sub(self.began.elapsed());
        if left.is_zero() || self.stop.load(Ordering::SeqCst) {
            return Err(ErrorKind::TimedOut.into());
        }
        self.from.set_read_timeout(Some(left.min(READ_TIMEOUT)))?;
        self.from.read(buf)
    }
}

fn answer(mut c: TcpStream, site: &Mutex<Site>, stop: &AtomicBool, events: &Sender<Event>, id: u32) -> std::io::Result<()> {
    c.set_nonblocking(false)?;
    c.set_write_timeout(Some(READ_TIMEOUT))?;
    let r = web::read_request(&mut Limited { from: &c, began: Instant::now(), stop })?;
    let wish = site.lock().unwrap().handle(&r);
    match wish {
        Wish::Nothing => {}
        Wish::Scan => {
            let found = scan();
            if !found.is_empty() {
                site.lock().unwrap().networks = found;
            }
        }
        Wish::Try(_) => {}
    }
    let reply = site.lock().unwrap().respond(&r);
    let sent = c.write_all(&reply);
    drop(c);
    // After the answer: changing networks may cut the phone off.
    if let Wish::Try(s) = wish {
        let _ = events.send(Event::Setup(id, SetupEvent::Try(s)));
    }
    sent
}

// ---------- finding the broker ----------

const LISTEN: Duration = Duration::from_millis(2500);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const MAX_TRIES: usize = 4;

/// Looks for something that answers on an MQTT port, on a thread of its own: the present
/// broker, then what the network offers. `address` is ours on that network, so that nothing
/// on the hotspot can answer. Sends `Event::Broker` with `id`.
pub fn find_broker(id: u32, address: Ipv4Addr, present: Option<String>, port: u16, events: Sender<Event>) -> Result<()> {
    spawn(c"find_broker", 5, 6144, move || {
        let found = search(address, present, port).map_err(|e| warn!("looking for the MQTT broker: {e}")).ok().flatten();
        info!("MQTT broker: {found:?}");
        let _ = events.send(Event::Broker(id, found));
    })
    .map(drop)
}

fn search(address: Ipv4Addr, present: Option<String>, port: u16) -> std::io::Result<Option<(String, u16)>> {
    use std::net::ToSocketAddrs;
    let answers = |a: SocketAddr| TcpStream::connect_timeout(&a, CONNECT_TIMEOUT).is_ok();
    if let Some(host) = present
        && let Ok(mut addrs) = (host.as_str(), port).to_socket_addrs()
        && addrs.next().is_some_and(answers)
    {
        return Ok(Some((host, port)));
    }
    let s = UdpSocket::bind((address, 0))?;
    s.set_read_timeout(Some(Duration::from_millis(250)))?;
    let (began, mut asked, mut found, mut buf) = (Instant::now(), 0, Vec::new(), vec![0u8; 1500]);
    while began.elapsed() < LISTEN {
        // Twice, since multicast over Wi-Fi often gets lost.
        if asked == 0 || (asked == 1 && began.elapsed() > LISTEN / 2) {
            asked += 1;
            s.send_to(&mdns::question(), mdns::GROUP)?;
        }
        if let Ok((n, SocketAddr::V4(from))) = s.recv_from(&mut buf) {
            found.extend(mdns::answer(&buf[..n], *from.ip()));
        }
    }
    for (addr, offered) in mdns::order(found).into_iter().take(MAX_TRIES) {
        // A port typed into the form wins.
        let port = if port == mdns::DEFAULT_PORT { offered } else { port };
        if answers((addr, port).into()) {
            return Ok(Some((addr.to_string(), port)));
        }
    }
    Ok(None)
}
