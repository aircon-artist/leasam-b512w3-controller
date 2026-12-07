//! Fetches the Kindle's weather and the rooms' recent history from Home Assistant's REST
//! API, on a thread of its own so a slow HA never holds up control.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use aircon_control::ha;
use aircon_link::ForecastHour;
use anyhow::{Result, bail};
use esp_idf_svc::http::Method;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection};
use esp_idf_svc::sys;
use log::{info, warn};

use crate::Event;
use crate::secrets::{HA_TOKEN, HA_URL, WEATHER_ENTITY};

/// Largest answer read. A day of hourly forecast is ~6 KB; an hour of history for four
/// rooms ~20 KB.
const MAX_BODY: usize = 64 * 1024;

pub enum Request {
    Weather,
    /// The sensors' history since this Unix time.
    History { sensors: Vec<String>, since: i64 },
}

pub struct WeatherData {
    pub condition: String,
    pub temperature: Option<f32>,
    pub forecast: Vec<ForecastHour>,
}

/// Whether HA is configured at all.
pub fn configured() -> bool {
    !HA_URL.is_empty() && !HA_TOKEN.is_empty()
}

pub fn weather_configured() -> bool {
    configured() && !WEATHER_ENTITY.is_empty()
}

/// Starts the worker. Needs the time (for the forecast and history), so only send requests
/// once SNTP has synced.
pub fn start(events: Sender<Event>) -> Result<Sender<Request>> {
    let (tx, rx) = channel();
    std::thread::Builder::new().name("ha_rest".into()).stack_size(12 * 1024).spawn(move || worker(rx, events))?;
    Ok(tx)
}

fn worker(rx: Receiver<Request>, events: Sender<Event>) {
    for req in rx {
        let ev = match req {
            Request::Weather => match fetch_weather() {
                Ok(w) => Event::Weather(w),
                Err(e) => {
                    warn!("weather fetch failed: {e:#}");
                    Event::WeatherFailed
                }
            },
            Request::History { sensors, since } => match fetch_history(&sensors, since) {
                Ok(h) => Event::History(h),
                Err(e) => {
                    warn!("history fetch failed: {e:#}");
                    continue;
                }
            },
        };
        if events.send(ev).is_err() {
            return;
        }
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn fetch_weather() -> Result<WeatherData> {
    let body = request(Method::Get, &ha::state_path(WEATHER_ENTITY), None)?;
    let Some((condition, temperature)) = ha::parse_state(&body) else { bail!("unexpected state answer") };
    let (path, req) = ha::forecast_request(WEATHER_ENTITY);
    let body = request(Method::Post, &path, Some(&req))?;
    let Some(forecast) = ha::parse_forecast(&body, WEATHER_ENTITY, unix_now()) else { bail!("unexpected forecast answer") };
    info!("weather: {condition}, {} forecast hours", forecast.len());
    Ok(WeatherData { condition, temperature, forecast })
}

/// sensor → (Unix seconds, °C), oldest first.
fn fetch_history(sensors: &[String], since: i64) -> Result<Vec<(String, Vec<(i64, f32)>)>> {
    let body = request(Method::Get, &ha::history_path(sensors, since), None)?;
    let Some(h) = ha::parse_history(&body) else { bail!("unexpected history answer") };
    Ok(h.into_iter().collect())
}

fn request(method: Method, path: &str, body: Option<&str>) -> Result<Vec<u8>> {
    let mut conn = EspHttpConnection::new(&Configuration {
        timeout: Some(Duration::from_secs(15)),
        crt_bundle_attach: Some(sys::esp_crt_bundle_attach),
        buffer_size: Some(2048),
        ..Default::default()
    })?;
    let url = format!("{}{path}", HA_URL.trim_end_matches('/'));
    let auth = format!("Bearer {HA_TOKEN}");
    let len = body.map_or(0, str::len).to_string();
    let mut headers = vec![("Authorization", auth.as_str()), ("Accept", "application/json")];
    if body.is_some() {
        headers.push(("Content-Type", "application/json"));
        headers.push(("Content-Length", len.as_str()));
    }
    conn.initiate_request(method, &url, &headers)?;
    if let Some(b) = body {
        conn.write_all(b.as_bytes())?;
    }
    conn.initiate_response()?;
    let status = conn.status();
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = conn.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if out.len() + n > MAX_BODY {
            bail!("answer from {path} too long");
        }
        out.extend_from_slice(&buf[..n]);
    }
    if !(200..300).contains(&status) {
        bail!("HTTP {status} from {path}: {}", String::from_utf8_lossy(&out[..out.len().min(200)]));
    }
    Ok(out)
}
