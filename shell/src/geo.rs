//! Optional local IP geolocation for Settings. A manual location overrides the estimate.

use serde_json::Value;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// The lookup service estimates the location of the caller’s public address.
const SERVICE: &str = "https://get.geojs.io/v1/ip/geo.json";

#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub lat: f32,
    pub lon: f32,
    pub label: String,
}

/// Current location and its source.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub home: Option<Place>,
    /// Whether `home` was set by the user rather than looked up.
    pub home_is_set: bool,
}

/// Reads `latitude, longitude[, name]`, as given on the command line or in the
/// configuration.
pub fn parse_location(text: &str) -> Option<Place> {
    let mut parts = text.splitn(3, ',').map(str::trim);
    let lat: f32 = parts.next()?.parse().ok()?;
    let lon: f32 = parts.next()?.parse().ok()?;
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    let label = parts.next().filter(|name| !name.is_empty()).unwrap_or("HERE");
    Some(Place {
        lat,
        lon,
        label: label.to_string(),
    })
}

/// Whether an address is one a lookup service could place: not private, local or
/// otherwise special.
pub fn is_public(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || a == 0
                // Carrier-grade NAT and the benchmarking range.
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (18..20).contains(&b)))
        }
        // Global unicast only.
        IpAddr::V6(v6) => v6.segments()[0] & 0xe000 == 0x2000,
    }
}

/// Reads the service's answer: one object, or a list of them. Entries it could not
/// place are left out.
pub fn parse_answer(json: &str) -> Vec<(String, Place)> {
    let Ok(value) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let entries = match value {
        Value::Array(entries) => entries,
        entry => vec![entry],
    };
    entries
        .iter()
        .filter_map(|entry| {
            // Coordinates arrive as text, and as "nil" when unknown.
            let number = |key: &str| -> Option<f32> {
                match entry.get(key)? {
                    Value::String(text) => text.parse().ok(),
                    Value::Number(number) => number.as_f64().map(|n| n as f32),
                    _ => None,
                }
            };
            let text = |key: &str| entry.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
            let label = match (text("city"), text("country_code"), text("country")) {
                (Some(city), Some(code), _) => format!("{city}, {code}"),
                (Some(city), None, _) => city.to_string(),
                (None, _, Some(country)) => country.to_string(),
                (None, Some(code), None) => code.to_string(),
                (None, None, None) => "UNKNOWN".to_string(),
            };
            Some((
                text("ip")?.to_string(),
                Place {
                    lat: number("latitude")?,
                    lon: number("longitude")?,
                    label,
                },
            ))
        })
        .collect()
}

fn ask() -> Option<Place> {
    let output = std::process::Command::new("curl")
        .args(["-fsS", "-m", "8", "--proto", "=https", SERVICE])
        .stderr(std::process::Stdio::null())
        .output().ok()?;
    if !output.status.success() { return None; }
    parse_answer(&String::from_utf8_lossy(&output.stdout)).into_iter().next().map(|(_, place)| place)
}

/// Keeps a [`Snapshot`] up to date from a background thread.
pub struct Geo {
    shared: Arc<Mutex<Snapshot>>,
    _stop_lookup: Option<mpsc::Sender<()>>,
}

impl Geo {
    pub fn start(lookups: bool, location: Option<Place>) -> Geo {
        let home_is_set = location.is_some();
        let shared = Arc::new(Mutex::new(Snapshot { home: location, home_is_set }));
        let stop_lookup = if lookups && !home_is_set {
            let writer = shared.clone();
            let (stop, stopped) = mpsc::channel();
            std::thread::spawn(move || loop {
                if let Some(place) = ask() {
                    if let Ok(mut snapshot) = writer.lock() {
                        snapshot.home = Some(place);
                    }
                }
                if stopped.recv_timeout(Duration::from_secs(1800)) != Err(mpsc::RecvTimeoutError::Timeout) {
                    break;
                }
            });
            Some(stop)
        } else {
            None
        };
        Geo { shared, _stop_lookup: stop_lookup }
    }

    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().map(|snapshot| snapshot.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_locations() {
        let place = parse_location("48.85, 2.35, Paris").unwrap();
        assert_eq!((place.lat, place.lon, place.label.as_str()), (48.85, 2.35, "Paris"));
        assert_eq!(parse_location("51.5,-0.12").unwrap().label, "HERE");
        assert_eq!(parse_location("1,2,Name, with comma").unwrap().label, "Name, with comma");
        for bad in ["", "north", "91,0", "0,181", "12"] {
            assert_eq!(parse_location(bad), None, "{bad}");
        }
    }

    #[test]
    fn tells_public_addresses_apart() {
        for public in ["8.8.8.8", "142.250.1.1", "2606:4700::1111"] {
            assert!(is_public(&public.parse().unwrap()), "{public}");
        }
        for special in ["127.0.0.1", "10.1.2.3", "192.168.1.20", "172.16.0.1", "169.254.1.1", "100.64.0.1", "0.0.0.0", "224.0.0.1", "::1", "fe80::1", "fd00::1"] {
            assert!(!is_public(&special.parse().unwrap()), "{special}");
        }
    }

    #[test]
    fn reads_the_service_answer() {
        let one = r#"{"ip":"8.8.8.8","latitude":"37.751","longitude":"-97.822","country":"United States","country_code":"US"}"#;
        let places = parse_answer(one);
        assert_eq!(places.len(), 1);
        assert_eq!(places[0].0, "8.8.8.8");
        assert_eq!(places[0].1.label, "United States");
        assert!((places[0].1.lon + 97.822).abs() < 1e-3);

        let many = r#"[{"ip":"1.1.1.1","latitude":"nil","longitude":"nil"},
                       {"ip":"9.9.9.9","latitude":"47.4","longitude":"8.5","city":"Zurich","country_code":"CH"}]"#;
        let places = parse_answer(many);
        assert_eq!(places.len(), 1, "an address without a position is left out");
        assert_eq!(places[0].1.label, "Zurich, CH");
        assert!(parse_answer("not json").is_empty());
    }
}
