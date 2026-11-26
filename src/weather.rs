//! Current weather for the clock page: location from the IP (ipwho.is), forecast from Open-Meteo. No keys.
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::core::HSTRING;
use windows::Foundation::Uri;
use windows::Web::Http::HttpClient;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[derive(Clone, Debug, PartialEq)]
pub struct Weather {
    pub temp: f32,
    pub max: f32,
    pub min: f32,
    pub sky: Sky,
    pub day: bool,
    pub city: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sky {
    Clear,
    Partly,
    Cloudy,
    Rain,
    Storm,
}

/// WMO weather code (Open-Meteo) to the few skies the notch draws.
fn sky(code: u64) -> Sky {
    match code {
        0 | 1 => Sky::Clear,
        2 => Sky::Partly,
        51..=67 | 80..=82 => Sky::Rain,
        95..=99 => Sky::Storm,
        _ => Sky::Cloudy, // overcast, fog, snow
    }
}

fn get(client: &HttpClient, url: &str) -> Option<serde_json::Value> {
    let body = client.GetStringAsync(&Uri::CreateUri(&HSTRING::from(url)).ok()?).ok()?.join().ok()?;
    serde_json::from_str(&body.to_string()).ok()
}

fn fetch() -> Option<Weather> {
    let client = HttpClient::new().ok()?;
    let loc = get(&client, "https://ipwho.is/?fields=latitude,longitude,city")?;
    let (lat, lon) = (loc["latitude"].as_f64()?, loc["longitude"].as_f64()?);
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.3}&longitude={lon:.3}&current=temperature_2m,weather_code,is_day&daily=temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=1"
    );
    let f = get(&client, &url)?;
    let (c, d) = (&f["current"], &f["daily"]);
    Some(Weather {
        temp: c["temperature_2m"].as_f64()? as f32,
        max: d["temperature_2m_max"][0].as_f64()? as f32,
        min: d["temperature_2m_min"][0].as_f64()? as f32,
        sky: sky(c["weather_code"].as_u64()?),
        day: c["is_day"].as_u64() != Some(0),
        city: loc["city"].as_str().unwrap_or("").to_string(),
    })
}

/// Refreshes every 30 minutes (2 minutes after a failure, e.g. offline at startup).
pub fn spawn(shared: Arc<Mutex<Option<Weather>>>) {
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        loop {
            let w = fetch();
            let ok = w.is_some();
            if ok {
                *shared.lock().unwrap() = w;
            }
            std::thread::sleep(Duration::from_secs(if ok { 30 * 60 } else { 120 }));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        assert_eq!(sky(0), Sky::Clear);
        assert_eq!(sky(3), Sky::Cloudy);
        assert_eq!(sky(61), Sky::Rain);
        assert_eq!(sky(95), Sky::Storm);
    }
}
