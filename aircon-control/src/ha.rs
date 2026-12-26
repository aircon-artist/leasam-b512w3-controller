//! The Kindle's weather and room history from Home Assistant: parsing what the Aircon rooms
//! blueprint sends over MQTT.

use aircon_link::ForecastHour;
use serde::Deserialize;

/// Forecast hours kept (the Kindle shows 24 from the current hour).
pub const FORECAST_HOURS: usize = 30;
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
