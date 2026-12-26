//! Finds Home Assistant (or an MQTT broker) on the local network: a one-shot mDNS question
//! and its answers. Sent from an ordinary port, so the answers come straight back to it
//! (RFC 6762 §6.7).

use std::net::Ipv4Addr;

pub const GROUP: (Ipv4Addr, u16) = (Ipv4Addr::new(224, 0, 0, 251), 5353);
pub const DEFAULT_PORT: u16 = 1883;

const BROKER: &str = "_mqtt._tcp.local";
/// Its MQTT broker is usually on the same machine.
const HOME_ASSISTANT: &str = "_home-assistant._tcp.local";

const A: u16 = 1;
const PTR: u16 = 12;
const SRV: u16 = 33;

/// Asks for both.
pub fn question() -> Vec<u8> {
    let mut q = vec![0, 1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0];
    for name in [BROKER, HOME_ASSISTANT] {
        for label in name.split('.') {
            q.push(label.len() as u8);
            q.extend_from_slice(label.as_bytes());
        }
        q.extend_from_slice(&[0, 0, PTR as u8, 0, 1]);
    }
    q
}

/// A place to try MQTT.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub addr: Ipv4Addr,
    pub port: u16,
    /// Says it's an MQTT broker, rather than Home Assistant.
    pub broker: bool,
}

/// What an answer offers. `from` is used if it has no address of its own. Anything
/// malformed is ignored.
pub fn answer(msg: &[u8], from: Ipv4Addr) -> Vec<Found> {
    parse(msg, from).unwrap_or_default()
}

fn u16_at(m: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*m.get(at)?, *m.get(at + 1)?]))
}

/// The name at `at` in lower case, and where it ends.
fn name_at(m: &[u8], mut at: usize) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut end = None;
    // A name has at most 128 labels; the limit also stops pointer loops.
    for _ in 0..128 {
        let n = *m.get(at)? as usize;
        match n {
            0 => return Some((out, end.unwrap_or(at + 1))),
            1..=63 => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(&String::from_utf8_lossy(m.get(at + 1..at + 1 + n)?).to_lowercase());
                at += 1 + n;
            }
            _ if n >= 0xC0 => {
                end.get_or_insert(at + 2);
                at = usize::from(u16_at(m, at)? & 0x3FFF);
            }
            _ => return None,
        }
    }
    None
}

fn parse(m: &[u8], from: Ipv4Addr) -> Option<Vec<Found>> {
    if u16_at(m, 2)? & 0x8000 == 0 {
        return None; // a question
    }
    let questions = u16_at(m, 4)?;
    let records = u32::from(u16_at(m, 6)?) + u32::from(u16_at(m, 8)?) + u32::from(u16_at(m, 10)?);
    let mut at = 12;
    for _ in 0..questions {
        at = name_at(m, at)?.1 + 4;
    }
    let (mut instances, mut services, mut hosts) = (Vec::new(), Vec::new(), Vec::new());
    for _ in 0..records {
        let (name, p) = name_at(m, at)?;
        let len = usize::from(u16_at(m, p + 8)?);
        let data = p + 10;
        let bytes = m.get(data..data + len)?;
        match u16_at(m, p)? {
            PTR if name == BROKER || name == HOME_ASSISTANT => instances.push((name_at(m, data)?.0, name == BROKER)),
            SRV if len > 6 => services.push((name, u16_at(m, data + 4)?, name_at(m, data + 6)?.0)),
            A if len == 4 => hosts.push((name, Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]))),
            _ => {}
        }
        at = data + len;
    }
    Some(
        instances
            .into_iter()
            .map(|(instance, broker)| {
                let srv = services.iter().find(|(n, ..)| *n == instance);
                // Its host may have several addresses (Docker's, say): prefer the sender's.
                let mut addrs = srv.into_iter().flat_map(|(_, _, h)| hosts.iter().filter(move |(n, _)| n == h).map(|(_, a)| *a));
                let first = addrs.next();
                let addr = if first == Some(from) || addrs.any(|a| a == from) { from } else { first.unwrap_or(from) };
                // Home Assistant's own port is for its web page.
                let port = srv.filter(|_| broker).map_or(DEFAULT_PORT, |s| s.1);
                Found { addr, port, broker }
            })
            .collect(),
    )
}

/// The order to try them in: brokers first, without repeats.
pub fn order(mut found: Vec<Found>) -> Vec<(Ipv4Addr, u16)> {
    found.sort_by_key(|f| !f.broker);
    let mut out = Vec::new();
    for f in found {
        if !out.contains(&(f.addr, f.port)) {
            out.push((f.addr, f.port));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const HA: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 5);

    fn name(n: &str) -> Vec<u8> {
        let mut o = Vec::new();
        for l in n.split('.') {
            o.push(l.len() as u8);
            o.extend_from_slice(l.as_bytes());
        }
        o.push(0);
        o
    }

    fn record(n: &[u8], kind: u16, data: &[u8]) -> Vec<u8> {
        let mut r = n.to_vec();
        r.extend_from_slice(&kind.to_be_bytes());
        r.extend_from_slice(&[0, 1, 0, 0, 0, 10]);
        r.extend_from_slice(&(data.len() as u16).to_be_bytes());
        r.extend_from_slice(data);
        r
    }

    /// An answer that repeats the question, as Home Assistant's does, with a compressed name.
    fn message(service: &str, port: u16, addrs: &[Ipv4Addr]) -> Vec<u8> {
        let mut m = vec![0, 1, 0x84, 0, 0, 1, 0, 1, 0, 0, 0, 1 + addrs.len() as u8];
        m.extend(name(service));
        m.extend_from_slice(&[0, 12, 0, 1]);
        let mut inst = vec![4];
        inst.extend_from_slice(b"Home");
        inst.extend_from_slice(&[0xC0, 12]);
        m.extend(record(&[0xC0, 12], PTR, &inst));
        let mut srv = vec![0, 0, 0, 0];
        srv.extend_from_slice(&port.to_be_bytes());
        srv.extend(name("box.local"));
        m.extend(record(&inst, SRV, &srv));
        for a in addrs {
            m.extend(record(&name("box.local"), A, &a.octets()));
        }
        m
    }

    #[test]
    fn finds_home_assistant_and_brokers() {
        let ha = message(HOME_ASSISTANT, 8123, &[HA]);
        assert_eq!(answer(&ha, HA), [Found { addr: HA, port: 1883, broker: false }]);
        let broker = message(BROKER, 1884, &[HA]);
        assert_eq!(answer(&broker, HA), [Found { addr: HA, port: 1884, broker: true }]);
        let docker = Ipv4Addr::new(172, 17, 0, 1);
        assert_eq!(answer(&message(HOME_ASSISTANT, 8123, &[docker, HA]), HA)[0].addr, HA);
        assert_eq!(answer(&message(HOME_ASSISTANT, 8123, &[]), HA)[0].addr, HA);
        assert!(answer(&message("_printer._tcp.local", 9100, &[HA]), HA).is_empty());
    }

    #[test]
    fn brokers_come_first() {
        let f = |port, broker| Found { addr: HA, port, broker };
        assert_eq!(order(vec![f(1883, false), f(1884, true), f(1883, false)]), [(HA, 1884), (HA, 1883)]);
    }

    #[test]
    fn rubbish_is_ignored() {
        let good = message(HOME_ASSISTANT, 8123, &[HA]);
        for n in 0..good.len() {
            answer(&good[..n], HA);
            for v in [0, 0x3F, 0xC0, 0xFF] {
                let mut bad = good.clone();
                bad[n] = v;
                answer(&bad, HA);
            }
        }
        assert!(answer(&question(), HA).is_empty());
    }
}
