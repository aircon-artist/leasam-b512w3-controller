//! The setup page a phone opens on the board's hotspot: just enough HTTP for it, the page
//! itself, and the DNS answers that make phones offer to open it.

use std::fmt::Write as _;
use std::io::{self, Read};

use crate::net::NetSettings;

/// Longest request accepted, headers and form together.
const MAX_REQUEST: usize = 8 * 1024;
/// Most networks listed.
const MAX_NETWORKS: usize = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub ssid: String,
    pub rssi: i8,
    pub secured: bool,
}

/// Strongest first, each name once, without hidden ones.
pub fn tidy(mut found: Vec<Network>) -> Vec<Network> {
    found.sort_by_key(|n| -i16::from(n.rssi));
    let mut out: Vec<Network> = Vec::new();
    for n in found {
        if !n.ssid.is_empty() && out.len() < MAX_NETWORKS && out.iter().all(|o| o.ssid != n.ssid) {
            out.push(n);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum View {
    /// With why the last attempt failed.
    Form(Option<String>),
    Trying(String),
    Done(String),
}

/// What the page needs to know.
pub struct Site {
    /// The board's address on its hotspot.
    pub host: String,
    /// In every form, so that no other page the phone has open can send one.
    pub token: String,
    pub current: NetSettings,
    pub networks: Vec<Network>,
    pub view: View,
}

#[derive(Debug, PartialEq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub host: String,
    pub body: String,
}

/// Reads one request. The stream should have a timeout.
pub fn read_request(s: &mut impl Read) -> io::Result<Request> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];
    let mut need = None;
    let (head, len) = loop {
        if let Some((head, len)) = need
            && buf.len() >= head + len
        {
            break (head, len);
        }
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(bad("cut off"));
        }
        buf.extend_from_slice(&chunk[..n]);
        if need.is_none()
            && let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let head = String::from_utf8_lossy(&buf[..end]);
            let len = header(&head, "content-length").map_or(Ok(0), |v| v.parse::<usize>().map_err(|_| bad("bad length")))?;
            need = Some((end + 4, len));
        }
        if buf.len() > MAX_REQUEST || need.is_some_and(|(_, len)| len > MAX_REQUEST) {
            return Err(bad("too long"));
        }
    };
    let text = String::from_utf8_lossy(&buf[..head]);
    let mut first = text.lines().next().unwrap_or("").split(' ');
    Ok(Request {
        method: first.next().unwrap_or("").into(),
        path: first.next().ok_or_else(|| bad("no path"))?.into(),
        host: header(&text, "host").unwrap_or("").into(),
        body: String::from_utf8_lossy(&buf[head..head + len]).into_owned(),
    })
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim())
}

/// Something the page asked for.
#[derive(Debug, PartialEq)]
pub enum Wish {
    Nothing,
    /// Look for networks again, before sending the answer.
    Scan,
    /// Settings to try. The MQTT address is empty if the board should find it.
    Try(NetSettings),
}

impl Site {
    /// What a request asks for. For `Scan`, update `networks` first; then `respond`.
    pub fn handle(&mut self, r: &Request) -> Wish {
        if !self.is_us(r) || r.method != "POST" || !["/save", "/scan"].contains(&r.path.as_str()) || !matches!(self.view, View::Form(_)) {
            return Wish::Nothing;
        }
        let form = parse_form(&r.body);
        if field(&form, "token") != self.token {
            self.view = View::Form(Some("That page was out of date. Please try again.".into()));
            return Wish::Nothing;
        }
        if r.path == "/scan" {
            self.view = View::Form(None);
            return Wish::Scan;
        }
        match self.settings(&form) {
            Ok(s) => {
                self.view = View::Trying(s.wifi_ssid.clone());
                Wish::Try(s)
            }
            Err(e) => {
                self.view = View::Form(Some(e.into()));
                Wish::Nothing
            }
        }
    }

    fn is_us(&self, r: &Request) -> bool {
        r.host.strip_suffix(":80").unwrap_or(&r.host) == self.host
    }

    /// The whole answer, headers included.
    pub fn respond(&self, r: &Request) -> Vec<u8> {
        // Phones ask for a page of their own to see if there's internet. Sent here instead,
        // they offer to open this page. After a form, too, so reloading doesn't send it again.
        if !self.is_us(r) || r.path != "/" || r.method == "POST" {
            return format!(
                "HTTP/1.1 303 See Other\r\nLocation: http://{}/\r\nCache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                self.host
            )
            .into_bytes();
        }
        let body = self.html();
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    /// The form's settings. What's left empty keeps its present value where that makes sense.
    fn settings(&self, form: &[(String, String)]) -> Result<NetSettings, &'static str> {
        let get = |k: &str| field(form, k).to_string();
        let other = get("other");
        let wifi_ssid = if other.trim().is_empty() { get("network") } else { other.trim().to_string() };
        let mut wifi_password = get("password");
        if wifi_password.is_empty() {
            if wifi_ssid == self.current.wifi_ssid {
                wifi_password = self.current.wifi_password.clone();
            } else if self.networks.iter().any(|n| n.ssid == wifi_ssid && n.secured) {
                return Err("Enter the Wi-Fi password");
            }
        }
        let mqtt_user = get("mqtt_user").trim().to_string();
        let mut mqtt_password = get("mqtt_password");
        if mqtt_password.is_empty() && !mqtt_user.is_empty() && mqtt_user == self.current.mqtt_user {
            mqtt_password = self.current.mqtt_password.clone();
        }
        let port = get("mqtt_port");
        let s = NetSettings {
            wifi_ssid,
            wifi_password,
            mqtt_host: get("mqtt_host").trim().to_string(),
            mqtt_port: if port.trim().is_empty() { 1883 } else { port.trim().parse().map_err(|_| "The MQTT port should be 1 to 65535")? },
            mqtt_user,
            mqtt_password,
        };
        s.check_form()?;
        Ok(s)
    }

    fn html(&self) -> String {
        let mut h = String::from(
            "<!DOCTYPE html><html lang=en><head><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Aircon setup</title><style>\
             :root{color-scheme:light dark}body{font:17px/1.45 system-ui,sans-serif;max-width:30em;margin:0 auto;padding:20px}\
             h1{font-size:1.5em;margin:.2em 0 .6em}label{display:block;margin:1em 0 .3em;font-weight:600}\
             input,select,button{font:inherit;width:100%;box-sizing:border-box;padding:.7em;border:1px solid #888;border-radius:10px}\
             button{margin-top:1.5em;background:#0b63ce;color:#fff;border:0;font-weight:600}\
             button.plain{background:none;color:inherit;border:1px solid #888;margin-top:.6em;font-weight:400}\
             summary{margin-top:1.5em;font-weight:600;padding:.4em 0}.hint{font-size:.88em;opacity:.75;margin:.3em 0}\
             .err{border:2px solid #c62828;border-radius:10px;padding:.7em .9em;margin:0 0 1em}</style>",
        );
        match &self.view {
            View::Trying(n) => {
                let _ = write!(
                    h,
                    "<meta http-equiv=refresh content=4></head><body><h1>Trying {}</h1><p>This takes up to a minute. The result also appears on the aircon's screen.</p>\
                     <p class=hint>Your phone may leave the <b>{}</b> network meanwhile. That's normal.</p>",
                    escape(n),
                    crate::setup::SSID
                );
            }
            View::Done(n) => {
                let _ = write!(h, "</head><body><h1>Connected</h1><p>The aircon now uses <b>{}</b>. You can close this page.</p>", escape(n));
            }
            View::Form(err) => self.form(&mut h, err.as_deref()),
        }
        h.push_str("</body></html>");
        h
    }

    fn form(&self, h: &mut String, err: Option<&str>) {
        h.push_str("</head><body><h1>Aircon setup</h1>");
        if let Some(e) = err {
            let _ = write!(h, "<p class=err role=alert>{}</p>", escape(e));
        }
        let token = format!("<input type=hidden name=token value=\"{}\">", escape(&self.token));
        let _ = write!(h, "<form method=post action=/save>{token}<label for=n>Wi-Fi network</label><select id=n name=network>");
        let now = &self.current.wifi_ssid;
        if !now.is_empty() && self.networks.iter().all(|n| n.ssid != *now) {
            let _ = write!(h, "<option value=\"{0}\" selected>{0} (in use now)</option>", escape(now));
        }
        for n in &self.networks {
            let used = n.ssid == *now;
            let _ = write!(
                h,
                "<option value=\"{0}\"{1}>{0}{2}{3}</option>",
                escape(&n.ssid),
                if used { " selected" } else { "" },
                if used { " (in use now)" } else { "" },
                if n.secured { "" } else { " (open)" }
            );
        }
        let _ = write!(
            h,
            "</select><label for=p>Wi-Fi password</label><input id=p name=password type=password autocomplete=off autocapitalize=none>\
             <p class=hint>Leave it empty for an open network{}.</p>\
             <details><summary>Network not listed?</summary><label for=o>Its name</label><input id=o name=other autocomplete=off autocapitalize=none>\
             <p class=hint>It has to be a 2.4 GHz network.</p></details>\
             <details{}><summary>Home Assistant (MQTT)</summary><p class=hint>Most setups only need the login, if the MQTT broker has one.</p>\
             <label for=u>Username</label><input id=u name=mqtt_user autocomplete=off autocapitalize=none value=\"{}\">\
             <label for=q>Password</label><input id=q name=mqtt_password type=password autocomplete=off{}>\
             <label for=a>Address</label><input id=a name=mqtt_host autocomplete=off autocapitalize=none placeholder=\"Found automatically\">\
             <label for=t>Port</label><input id=t name=mqtt_port inputmode=numeric value={}></details>\
             <button>Connect</button></form><form method=post action=/scan>{token}<button class=plain>Look for networks again</button></form>",
            if now.is_empty() { "" } else { ", or to keep the present one" },
            if err.is_some_and(|e| e.contains("MQTT") || e.contains("Home Assistant")) { " open" } else { "" },
            escape(&self.current.mqtt_user),
            if self.current.mqtt_password.is_empty() { "" } else { " placeholder=Unchanged" },
            self.current.mqtt_port,
        );
    }
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

fn field<'a>(form: &'a [(String, String)], name: &str) -> &'a str {
    form.iter().find(|(k, _)| k == name).map_or("", |(_, v)| v)
}

/// `a=1&b=two+words%21`
fn parse_form(body: &str) -> Vec<(String, String)> {
    body.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (decode(k), decode(v))).collect()
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 2;
            }
            (b'+', ..) => out.push(b' '),
            (c, ..) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Answers any question for an address with `ip`, so whatever page a phone asks for ends up
/// here. None for anything that isn't a plain question.
pub fn dns_answer(q: &[u8], ip: [u8; 4]) -> Option<Vec<u8>> {
    if q.len() < 17 || q[2] & 0xF8 != 0 || q[4..6] != [0, 1] {
        return None;
    }
    let mut at = 12;
    while *q.get(at)? != 0 {
        if q[at] > 63 {
            return None;
        }
        at += 1 + usize::from(q[at]);
    }
    let question = q.get(12..at + 5)?;
    let is_a = question[question.len() - 4..question.len() - 2] == [0, 1];
    let mut r = q[..2].to_vec();
    r.extend_from_slice(&[0x84 | (q[2] & 1), 0, 0, 1, 0, u8::from(is_a), 0, 0, 0, 0]);
    r.extend_from_slice(question);
    if is_a {
        r.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 5, 0, 4]);
        r.extend_from_slice(&ip);
    }
    Some(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> Site {
        let n = |ssid: &str, rssi, secured| Network { ssid: ssid.into(), rssi, secured };
        Site {
            host: "192.168.71.1".into(),
            token: "tok".into(),
            current: NetSettings {
                wifi_ssid: "Old".into(),
                wifi_password: "old password".into(),
                mqtt_host: "10.0.0.2".into(),
                mqtt_user: "me".into(),
                mqtt_password: "mqtt secret".into(),
                ..Default::default()
            },
            networks: vec![n("Home & \"Garden\" <1>", -50, true), n("Cafe", -70, false)],
            view: View::Form(None),
        }
    }

    fn post(path: &str, body: &str) -> Request {
        Request { method: "POST".into(), path: path.into(), host: "192.168.71.1".into(), body: body.into() }
    }

    fn get(host: &str, path: &str) -> Request {
        Request { method: "GET".into(), path: path.into(), host: host.into(), body: String::new() }
    }

    fn text(s: &Site) -> String {
        String::from_utf8(s.respond(&get("192.168.71.1", "/"))).unwrap()
    }

    #[test]
    fn reads_requests_in_pieces() {
        struct Slow<'a>(&'a [u8]);
        impl Read for Slow<'_> {
            fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
                let n = self.0.len().min(3);
                b[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let r = read_request(&mut Slow(b"POST /save HTTP/1.1\r\nHost: x\r\ncontent-length: 5\r\n\r\na=b+c")).unwrap();
        assert_eq!((r.method.as_str(), r.path.as_str(), r.host.as_str(), r.body.as_str()), ("POST", "/save", "x", "a=b+c"));
        assert!(read_request(&mut Slow(b"GET / HTTP/1.1\r\n")).is_err());
        assert!(read_request(&mut Slow(b"GET / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n")).is_err());
        assert!(read_request(&mut std::io::repeat(b'x')).is_err());
    }

    #[test]
    fn a_form_becomes_settings() {
        let mut s = site();
        let w = s.handle(&post("/save", "token=tok&network=Home+%26+%22Garden%22+%3C1%3E&password=p%C3%A4ss%2Bword1&mqtt_user=me&mqtt_password=&mqtt_host=&mqtt_port="));
        assert_eq!(w, Wish::Nothing, "a Wi-Fi password is plain ASCII");
        let w = s.handle(&post("/save", "token=tok&network=Home+%26+%22Garden%22+%3C1%3E&password=pass%2Bword1&mqtt_user=me&mqtt_password=&mqtt_host=&mqtt_port="));
        let Wish::Try(n) = w else { panic!("{w:?}") };
        assert_eq!((n.wifi_ssid.as_str(), n.wifi_password.as_str()), ("Home & \"Garden\" <1>", "pass+word1"));
        assert_eq!((n.mqtt_host.as_str(), n.mqtt_port, n.mqtt_password.as_str()), ("", 1883, "mqtt secret"));
        assert!(matches!(s.view, View::Trying(_)));
        assert_eq!(s.handle(&post("/save", "token=tok&network=Cafe")), Wish::Nothing, "one at a time");
    }

    #[test]
    fn empty_passwords() {
        let password = |body: &str| match site().handle(&post("/save", body)) {
            Wish::Try(n) => Some(n.wifi_password),
            _ => None,
        };
        assert_eq!(password("token=tok&network=Old").as_deref(), Some("old password"));
        assert_eq!(password("token=tok&network=Cafe").as_deref(), Some(""));
        assert_eq!(password("token=tok&network=Home+%26+%22Garden%22+%3C1%3E"), None);
        assert_eq!(password("token=tok&network=Old&other=+Hidden+&password=12345678").as_deref(), Some("12345678"));
        // A different login doesn't get the old password.
        let Wish::Try(n) = site().handle(&post("/save", "token=tok&network=Cafe&mqtt_user=you")) else { panic!() };
        assert_eq!(n.mqtt_password, "");
    }

    #[test]
    fn only_its_own_forms_count() {
        for (path, body, host) in [("/save", "token=no&network=Cafe", "192.168.71.1"), ("/save", "network=Cafe", "192.168.71.1"), ("/save", "token=tok&network=Cafe", "evil.example")] {
            let mut r = post(path, body);
            r.host = host.into();
            assert_eq!(site().handle(&r), Wish::Nothing);
        }
        assert_eq!(site().handle(&post("/scan", "token=tok")), Wish::Scan);
    }

    #[test]
    fn the_page_never_shows_passwords_and_escapes_names() {
        let mut s = site();
        for v in [View::Form(None), View::Form(Some("<b>".into())), View::Trying("<i>".into()), View::Done("<i>".into())] {
            s.view = v;
            let t = text(&s);
            assert!(t.starts_with("HTTP/1.1 200"));
            assert!(!t.contains("old password") && !t.contains("mqtt secret"));
            assert!(!t.contains("<1>") && !t.contains("<i>") && !t.contains("<b><"));
        }
        s.view = View::Form(None);
        assert!(text(&s).contains("Home &amp; &quot;Garden&quot; &lt;1&gt;"));
        assert!(text(&s).contains("Old (in use now)"));
    }

    #[test]
    fn everything_else_is_sent_to_the_page() {
        for r in [get("captive.apple.com", "/hotspot-detect.html"), get("192.168.71.1", "/favicon.ico"), post("/save", "")] {
            assert!(String::from_utf8(site().respond(&r)).unwrap().contains("303 See Other\r\nLocation: http://192.168.71.1/\r\n"));
        }
        assert!(site().respond(&get("192.168.71.1:80", "/")).starts_with(b"HTTP/1.1 200"));
    }

    #[test]
    fn networks_are_tidied() {
        let n = |s: &str, rssi| Network { ssid: s.into(), rssi, secured: true };
        let t = tidy(vec![n("a", -80), n("", -10), n("b", -60), n("a", -40)]);
        assert_eq!(t.iter().map(|n| (n.ssid.as_str(), n.rssi)).collect::<Vec<_>>(), [("a", -40), ("b", -60)]);
    }

    #[test]
    fn dns() {
        let q = b"\x12\x34\x01\0\0\x01\0\0\0\0\0\0\x05apple\x03com\0\0\x01\0\x01";
        let a = dns_answer(q, [192, 168, 71, 1]).unwrap();
        assert_eq!((&a[..4], &a[6..8], &a[a.len() - 4..]), (&b"\x12\x34\x85\0"[..], &[0, 1][..], &[192, 168, 71, 1][..]));
        let mut aaaa = q.to_vec();
        aaaa[q.len() - 3] = 28;
        assert_eq!(dns_answer(&aaaa, [1; 4]).unwrap()[6..8], [0, 0]);
        for n in 0..q.len() {
            assert_eq!(dns_answer(&q[..n], [1; 4]), None);
        }
    }
}
