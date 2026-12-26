//! The Kindle's weather and room history from Home Assistant: parsing what the Aircon rooms
//! blueprint sends over MQTT, and, for setups without it, the REST API's requests and
//! answers. The HTTP itself is the firmware's job.

use std::collections::HashMap;

use aircon_link::ForecastHour;
use serde::Deserialize;
use serde_json::Value;

/// How often the weather is fetched.
pub const WEATHER_INTERVAL_MS: u64 = 30 * 60_000;
/// After a failure, try again sooner.
pub const WEATHER_RETRY_MS: u64 = 2 * 60_000;
/// Forecast hours kept (the Kindle shows 24 from the current hour).
pub const FORECAST_HOURS: usize = 30;

/// How old weather from MQTT may get before the REST API is asked instead, if it's set up.
pub const WEATHER_STALE_MS: u64 = 3 * WEATHER_INTERVAL_MS;
/// Longest history taken from a message.
const HISTORY_POINTS: usize = 240;

/// Weather from HA.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherData {
    /// When it was fetched (Unix seconds).
    pub at: i64,
    pub condition: String,
    pub temperature: Option<f32>,
    pub forecast: Vec<ForecastHour>,
}

/// Parses `<base>/weather`: `{"at": unix, "condition": "sunny", "temperature": 20.1,
/// "forecast": [[unix, °C or null, mm or null, "sunny"], ...]}`.
pub fn parse_weather_message(payload: &str) -> Option<WeatherData> {
    type Hour = (i64, Option<f64>, Option<f64>, Option<String>);
    #[derive(Deserialize)]
    struct Msg {
        at: i64,
        condition: String,
        #[serde(default)]
        temperature: Option<f64>,
        #[serde(default)]
        forecast: Vec<Hour>,
    }
    let m: Msg = serde_json::from_str(payload).ok()?;
    let num = |v: Option<f64>| v.map(|v| v as f32).filter(|v| v.is_finite());
    let forecast = m
        .forecast
        .into_iter()
        .take(FORECAST_HOURS)
        .map(|(time, t, p, c)| ForecastHour { time, temperature: num(t), precipitation: num(p), condition: c.unwrap_or_default() })
        .collect();
    Some(WeatherData { at: m.at, condition: m.condition, temperature: num(m.temperature), forecast })
}

/// Parses `<base>/room/<n>/history`: `{"sensor": "sensor.x", "points": [[unix, °C], ...]}`,
/// oldest first. It names the sensor since a retained message can outlive a room's change.
pub fn parse_history_message(payload: &str) -> Option<(String, Vec<(i64, f32)>)> {
    #[derive(Deserialize)]
    struct Msg {
        sensor: String,
        points: Vec<(i64, f64)>,
    }
    let m: Msg = serde_json::from_str(payload).ok()?;
    Some((m.sensor, m.points.into_iter().take(HISTORY_POINTS).map(|(t, v)| (t, v as f32)).filter(|p| p.1.is_finite()).collect()))
}

/// `GET` path for an entity's state.
pub fn state_path(entity: &str) -> String {
    format!("/api/states/{entity}")
}

/// `POST` path and body for an hourly forecast.
pub fn forecast_request(entity: &str) -> (String, String) {
    ("/api/services/weather/get_forecasts?return_response".into(), serde_json::json!({"entity_id": entity, "type": "hourly"}).to_string())
}

/// `GET` path for the history of `entities` since `start` (Unix seconds).
pub fn history_path(entities: &[String], start: i64) -> String {
    format!(
        "/api/history/period/{}?filter_entity_id={}&minimal_response&no_attributes&significant_changes_only=0",
        iso_utc(start),
        entities.join(",")
    )
}

/// An entity's state and its `temperature` attribute (for a weather entity).
pub fn parse_state(body: &[u8]) -> Option<(String, Option<f32>)> {
    #[derive(Deserialize)]
    struct State {
        state: String,
        #[serde(default)]
        attributes: Attrs,
    }
    #[derive(Deserialize, Default)]
    struct Attrs {
        #[serde(default, deserialize_with = "crate::de_f32::option")]
        temperature: Option<f32>,
    }
    let s: State = serde_json::from_slice(body).ok()?;
    Some((s.state, s.attributes.temperature))
}

/// Parses `{"changed_states": [...], "service_response": {"weather.x": {"forecast": [...]}}}`,
/// keeping the first `FORECAST_HOURS` hours from the hour before `now` (Unix seconds).
pub fn parse_forecast(body: &[u8], entity: &str, now: i64) -> Option<Vec<ForecastHour>> {
    #[derive(Deserialize)]
    struct Hour {
        datetime: String,
        #[serde(default, deserialize_with = "crate::de_f32::option")]
        temperature: Option<f32>,
        #[serde(default, deserialize_with = "crate::de_f32::option")]
        precipitation: Option<f32>,
        #[serde(default)]
        condition: Option<String>,
    }
    #[derive(Deserialize)]
    struct Forecast {
        forecast: Vec<Hour>,
    }
    #[derive(Deserialize)]
    struct Response {
        service_response: HashMap<String, Forecast>,
    }
    let mut r: Response = serde_json::from_slice(body).ok()?;
    let f = r.service_response.remove(entity)?;
    Some(
        f.forecast
            .into_iter()
            .filter_map(|h| {
                Some(ForecastHour {
                    time: parse_iso(&h.datetime)?,
                    temperature: h.temperature,
                    precipitation: h.precipitation,
                    condition: h.condition.unwrap_or_default(),
                })
            })
            .filter(|h| h.time >= now - 3600)
            .take(FORECAST_HOURS)
            .collect(),
    )
}

/// Parses `/api/history/period` (minimal response): one list per entity, the first item
/// with `entity_id`. Returns entity id → (Unix seconds, value), oldest first, numbers only.
pub fn parse_history(body: &[u8]) -> Option<HashMap<String, Vec<(i64, f32)>>> {
    let lists: Vec<Vec<Value>> = serde_json::from_slice(body).ok()?;
    let mut out = HashMap::new();
    for list in lists {
        let Some(id) = list.first().and_then(|s| s.get("entity_id")).and_then(Value::as_str) else { continue };
        let points = list
            .iter()
            .filter_map(|s| {
                let v = s.get("state")?.as_str()?.parse::<f32>().ok().filter(|v| v.is_finite())?;
                let t = s.get("last_changed").or_else(|| s.get("last_updated"))?.as_str()?;
                Some((parse_iso(t)?, v))
            })
            .collect();
        out.insert(id.to_string(), points);
    }
    Some(out)
}

/// Days since 1970-01-01 for a date. Howard Hinnant's algorithm.
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `2026-11-10T03:00:00+00:00`, as HA's history API wants in its path.
pub fn iso_utc(t: i64) -> String {
    let (days, rem) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00", rem / 3600, rem / 60 % 60, rem % 60)
}

/// Parses `YYYY-MM-DDTHH:MM[:SS[.fff]]` with `Z`, `±HH:MM` or no zone (taken as UTC), to
/// whole Unix seconds.
pub fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    let (h, mi) = (num(11, 13)?, num(14, 16)?);
    let mut rest = s.get(16..)?;
    let mut sec = 0;
    if let Some(r) = rest.strip_prefix(':') {
        let end = r.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(r.len());
        sec = r[..end].parse::<f64>().ok()?.floor() as i64;
        rest = &r[end..];
    }
    let offset = match rest {
        "" | "Z" => 0,
        r if r.len() >= 6 && (r.starts_with('+') || r.starts_with('-')) => {
            let sign = if r.starts_with('-') { -1 } else { 1 };
            sign * (r.get(1..3)?.parse::<i64>().ok()? * 3600 + r.get(4..6)?.parse::<i64>().ok()? * 60)
        }
        _ => return None,
    };
    Some(days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + sec - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trips() {
        let t = 1_794_284_000;
        assert_eq!(parse_iso(&iso_utc(t)), Some(t));
        assert_eq!(parse_iso("2026-11-10T03:00:00+00:00"), parse_iso("2026-11-10T14:00:00+11:00"));
        assert_eq!(parse_iso("2026-11-10T03:00:00.734Z"), parse_iso("2026-11-10T03:00:00Z"));
        assert_eq!(parse_iso("nonsense"), None);
    }

    #[test]
    fn parses_weather_messages() {
        let w = parse_weather_message(
            r#"{"at":1800000000,"condition":"rainy","temperature":9.4,"forecast":[[1800000000,9.5,0.4,"rainy"],[1800003600,null,null,null],[1800007200,9,0,"sunny"]]}"#,
        )
        .unwrap();
        assert_eq!((w.at, w.condition.as_str(), w.temperature, w.forecast.len()), (1_800_000_000, "rainy", Some(9.4), 3));
        assert_eq!((w.forecast[0].temperature, w.forecast[0].precipitation), (Some(9.5), Some(0.4)));
        assert_eq!((w.forecast[1].temperature, w.forecast[1].condition.as_str()), (None, ""));
        assert_eq!(w.forecast[2].temperature, Some(9.0), "whole numbers too");
        assert!(parse_weather_message(r#"{"at":1,"condition":"sunny","temperature":null}"#).unwrap().forecast.is_empty());
        for bad in ["", "{}", "[]", "null", r#"{"at":"x","condition":"sunny"}"#, r#"{"at":1,"condition":"sunny","forecast":[[1]]}"#] {
            assert_eq!(parse_weather_message(bad), None, "{bad}");
        }
    }

    #[test]
    fn parses_history_messages() {
        let h = parse_history_message(r#"{"sensor":"sensor.lounge","points":[[1800000000,19.25],[1800000300,20]]}"#).unwrap();
        assert_eq!(h, ("sensor.lounge".into(), vec![(1_800_000_000, 19.25), (1_800_000_300, 20.0)]));
        for bad in ["", "[]", r#"{"points":[]}"#, r#"{"sensor":"s","points":[[1,"unknown"]]}"#] {
            assert_eq!(parse_history_message(bad), None, "{bad}");
        }
    }

    #[test]
    fn parses_a_forecast_response() {
        let body = br#"{"changed_states":[],"service_response":{"weather.home":{"forecast":[
            {"datetime":"2026-12-07T00:00:00+00:00","temperature":20.1,"precipitation":0.0,"condition":"sunny"},
            {"datetime":"2026-12-07T02:00:00+00:00","temperature":21.0,"precipitation":1.2,"condition":"rainy","humidity":80},
            {"datetime":"2026-12-07T03:00:00+00:00","condition":"cloudy"}
        ]}}}"#;
        let now = parse_iso("2026-12-07T02:30:00Z").unwrap();
        let f = parse_forecast(body, "weather.home", now).unwrap();
        assert_eq!(f.len(), 2, "the hour before now onwards");
        assert_eq!(f[0].precipitation, Some(1.2));
        assert_eq!(f[1].temperature, None);
        assert!(parse_forecast(body, "weather.other", now).is_none());
    }

    #[test]
    fn parses_state_and_history() {
        let (state, temp) = parse_state(br#"{"entity_id":"weather.home","state":"rainy","attributes":{"temperature":9.4}}"#).unwrap();
        assert_eq!((state.as_str(), temp), ("rainy", Some(9.4)));
        let h = parse_history(
            br#"[[{"entity_id":"sensor.a","state":"19.5","last_changed":"2026-12-07T01:00:00Z"},
                 {"state":"unavailable","last_changed":"2026-12-07T01:10:00Z"},
                 {"state":"19.9","last_changed":"2026-12-07T01:20:00Z"}],
                [{"entity_id":"sensor.b","state":"21","last_changed":"2026-12-07T01:00:00Z"}]]"#,
        )
        .unwrap();
        assert_eq!(h["sensor.a"].iter().map(|p| p.1).collect::<Vec<_>>(), vec![19.5, 19.9]);
        assert_eq!(h["sensor.b"].len(), 1);
    }

    #[test]
    fn request_paths() {
        assert_eq!(
            history_path(&["sensor.a".into(), "sensor.b".into()], 0),
            "/api/history/period/1970-01-01T00:00:00+00:00?filter_entity_id=sensor.a,sensor.b&minimal_response&no_attributes&significant_changes_only=0"
        );
        assert_eq!(forecast_request("weather.home").1, r#"{"entity_id":"weather.home","type":"hourly"}"#);
    }
}
