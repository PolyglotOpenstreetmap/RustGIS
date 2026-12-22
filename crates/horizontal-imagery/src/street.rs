//! Read-only street photography near an explicitly requested map centre.
mod sequence;
pub use sequence::{Direction, Sequence};
use serde_json::Value;
const MAP_FIELDS: &str = "id,geometry,compass_angle,captured_at,thumb_1024_url,creator,is_pano,sequence";
use std::io::Read;

/// Recognisable Google imagery sources, including wrapped tile URLs. Match the
/// host separately so e.g. a Belgian WMTS matrix called GoogleMapsVL is usable.
pub fn google(address: &str, name: &str, credit: &str) -> bool {
    let lower = address.to_ascii_lowercase();
    let host = lower.split_once("://").map_or(lower.as_str(), |(_, s)| s).split(['/', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default().split(':').next().unwrap_or_default().trim_end_matches('.');
    let domains = [
        "googleapis.com",
        "googleusercontent.com",
        "ggpht.com",
        "gstatic.com",
        "google.cn",
        "google.com",
        "google.nl",
        "google.be",
        "goo.gl",
        "googleearth.com",
    ];
    if domains.iter().any(|d| host == *d || host.ends_with(&format!(".{d}"))) || host.contains(".google.") || host.starts_with("google.") {
        return true;
    }
    [name, credit].iter().any(|s| s.split(|c: char| !c.is_alphanumeric()).any(|w| w.eq_ignore_ascii_case("google")))
        || ["googlemaps", "googleearth", "googlesatellite", "googlestreetview"].iter().any(|word| {
            [name, credit, lower.split('?').next().unwrap_or_default()]
                .iter()
                .any(|s| s.to_ascii_lowercase().replace([' ', '-', '_'], "").contains(word))
        })
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Provider {
    #[default]
    Panoramax,
    Mapillary,
}

#[derive(Clone)]
pub struct Photo {
    provider: Provider,
    id: String,
    adjacent: [Option<String>; 2],
    pub lon: f64,
    pub lat: f64,
    pub bearing: Option<f64>,
    pub date: String,
    pub credit: String,
    pub viewer: String,
    pub preview: String,
    pub panorama: bool,
    /// Provider sequence and capture order (collection rank or Unix milliseconds).
    sequence: Option<(String, i64)>,
}

#[cfg(feature = "egui")]
impl Photo {
    pub(crate) fn panoramax_id(&self) -> Option<&str> {
        (self.provider == Provider::Panoramax).then_some(&self.id)
    }
}

/// Return the previous and next captures within this search, regardless of distance order.
pub fn neighbours(photos: &[Photo], selected: usize) -> [Option<usize>; 2] {
    let Some((id, _)) = photos.get(selected).and_then(|p| p.sequence.as_ref()) else { return [None; 2] };
    let mut group: Vec<_> = photos
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let (key, order) = p.sequence.as_ref()?;
            (key == id).then_some((*order, i))
        })
        .collect();
    group.sort_unstable();
    let Some(at) = group.iter().position(|&(_, i)| i == selected) else { return [None; 2] };
    [at.checked_sub(1).map(|i| group[i].1), group.get(at + 1).map(|v| v.1)]
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Panoramax => "Panoramax",
            Self::Mapillary => "Mapillary",
        }
    }
    pub fn viewer(self, x: f64, y: f64) -> String {
        match self {
            Self::Panoramax => format!("https://panoramax.xyz/#map=18/{y:.6}/{x:.6}"),
            Self::Mapillary => format!("https://www.mapillary.com/app/?lat={y:.6}&lng={x:.6}&z=18"),
        }
    }
    pub fn search(self, x: f64, y: f64) -> Result<Vec<Photo>, String> {
        if !(-180.0..=180.).contains(&x) || !(-90.0..=90.).contains(&y) {
            return Err("Invalid map centre".into());
        }
        let dx = (0.002 / y.to_radians().cos().max(0.25)).min(0.008);
        let bbox = format!("{:.6},{:.6},{:.6},{:.6}", (x - dx).max(-180.), (y - 0.002).max(-90.), (x + dx).min(180.), (y + 0.002).min(90.));
        let path = match self {
            Self::Panoramax => format!("search?bbox={bbox}&limit=50"),
            Self::Mapillary => format!("images?bbox={bbox}&limit=50&fields={MAP_FIELDS}"),
        };
        self.parse(&self.get(&path)?, x, y)
    }

    fn get(self, path: &str) -> Result<Vec<u8>, String> {
        let req = match self {
            Self::Panoramax => rustgis_data::http::osm_client().get(format!("https://api.panoramax.xyz/api/{path}")),
            Self::Mapillary => {
                let token = std::env::var("MAPILLARY_ACCESS_TOKEN")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
                    .ok_or("Set MAPILLARY_ACCESS_TOKEN before starting RustGIS to load Mapillary photos here.")?;
                rustgis_data::http::osm_client()
                    .get(format!("https://graph.mapillary.com/{path}"))
                    .header("Authorization", format!("OAuth {}", token.trim()))
            }
        };
        // The fixed API client refuses redirects. Never include a token or a response body in errors.
        let mut reply = req.call().map_err(|_| format!("{} request failed", self.name()))?;
        if reply.status().as_u16() != 200 {
            return Err(format!("{} HTTP {}", self.name(), reply.status().as_u16()));
        }
        let mut bytes = Vec::new();
        reply.body_mut().as_reader().take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes).map_err(|_| "Incomplete photo response")?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err("Photo response exceeds 4 MiB".into());
        }
        Ok(bytes)
    }

    pub(crate) fn parse(self, bytes: &[u8], x: f64, y: f64) -> Result<Vec<Photo>, String> {
        let root: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid photo response")?;
        let key = if self == Self::Panoramax { "features" } else { "data" };
        let rows = root[key].as_array().ok_or("Missing photo list")?;
        let mut photos: Vec<_> = rows.iter().take(50).filter_map(|f| self.photo(f)).collect();
        let distance = |p: &Photo| ((p.lon - x) * y.to_radians().cos()).hypot(p.lat - y);
        photos.sort_by(|a, b| distance(a).total_cmp(&distance(b)));
        Ok(photos)
    }

    fn photo(self, f: &Value) -> Option<Photo> {
        let id = f["id"].as_str()?;
        if id.is_empty() || id.len() > 80 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return None;
        }
        let xy = &f["geometry"]["coordinates"];
        let (lon, lat) = (xy[0].as_f64()?, xy[1].as_f64()?);
        if !(-180.0..=180.).contains(&lon) || !(-90.0..=90.).contains(&lat) {
            return None;
        }
        let p = &f["properties"];
        let (preview, bearing, date, credit, viewer) = match self {
            Self::Panoramax => {
                let url = f["assets"]["sd"]["href"].as_str().or_else(|| f["assets"]["thumb"]["href"].as_str())?;
                let creator = p["geovisio:producer"].as_str().unwrap_or("unknown contributor");
                let license = p["license"].as_str().unwrap_or("check licence");
                (
                    url,
                    p["view:azimuth"].as_f64(),
                    p["datetime"].as_str().unwrap_or_default().to_owned(),
                    format!("Panoramax · {creator} · {license}"),
                    format!("https://panoramax.xyz/#pic={id}"),
                )
            }
            Self::Mapillary => {
                let creator = f["creator"]["username"].as_str().unwrap_or("Mapillary contributor");
                let date = f["captured_at"]
                    .as_i64()
                    .and_then(|t| rustgis_data::date::Date::from_days(t.div_euclid(86_400_000)))
                    .map(|d| d.to_string())
                    .unwrap_or_default();
                (
                    f["thumb_1024_url"].as_str()?,
                    f["compass_angle"].as_f64(),
                    date,
                    format!("Mapillary · {creator} · CC BY-SA 4.0"),
                    format!("https://www.mapillary.com/app/?pKey={id}"),
                )
            }
        };
        let url = url::Url::parse(preview).ok()?;
        if url.scheme() != "https"
            || url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || google(url.as_str(), "", &credit)
        {
            return None;
        }
        let (panorama, group, order) = match self {
            Self::Panoramax => (
                p["pers:interior_orientation"]["field_of_view"].as_f64() == Some(360.),
                f["collection"].as_str(),
                p["geovisio:rank_in_collection"].as_i64(),
            ),
            Self::Mapillary => (
                f["is_pano"].as_bool() == Some(true),
                f["sequence"].as_str().or_else(|| f["sequence"]["id"].as_str()),
                f["captured_at"].as_i64(),
            ),
        };
        let sequence = group.filter(|id| !id.is_empty()).zip(order).map(|(id, n)| (id.to_owned(), n));
        Some(Photo {
            provider: self,
            id: id.to_owned(),
            adjacent: sequence::links(f),
            panorama,
            sequence,
            lon,
            lat,
            bearing,
            date,
            credit,
            viewer,
            preview: url.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sequence_navigation_uses_capture_order_within_one_sequence() -> Result<(), String> {
        let rows = Provider::Mapillary.parse(br#"{"data":[
        {"id":"1","geometry":{"coordinates":[4,51]},"sequence":"s","captured_at":20,"is_pano":true,"thumb_1024_url":"https://example.org/a"},
        {"id":"2","geometry":{"coordinates":[4.1,51]},"sequence":"other","captured_at":19,"thumb_1024_url":"https://example.org/b"},
        {"id":"3","geometry":{"coordinates":[4.2,51]},"sequence":"s","captured_at":10,"thumb_1024_url":"https://example.org/c"},
        {"id":"4","geometry":{"coordinates":[4.3,51]},"sequence":"s","captured_at":30,"thumb_1024_url":"https://example.org/d"}
        ]}"#,4.,51.)?;
        assert!(rows[0].panorama);
        assert!(!rows[1].panorama);
        assert_eq!(neighbours(&rows, 0), [Some(2), Some(3)]);
        assert_eq!(neighbours(&rows, 1), [None, None]);
        assert_eq!(neighbours(&rows, 3), [Some(0), None]);
        Ok(())
    }

    #[test]
    fn google_sources_are_excluded_but_matrix_names_are_not() {
        for u in [
            "https://mt1.google.com/vt",
            "https://maps.googleapis.com/maps/api/streetview",
            "rustgis-anonymous:https://khms.google.be./tiles",
            "https://streetviewpixels-pa.googleapis.com/",
        ] {
            assert!(google(u, "", ""));
        }
        assert!(google("", "Google Satellite", ""));
        assert!(google("", "", "© Google"));
        assert!(!google("https://geo.api.vlaanderen.be/wmts?tileMatrixSet=GoogleMapsVL", "Flanders", "Digitaal Vlaanderen"));
    }
    #[test]
    fn nearby_photos_are_sorted_and_provider_links_are_fixed() -> Result<(), String> {
        let rows=Provider::Panoramax.parse(br#"{"features":[
        {"id":"a","geometry":{"coordinates":[4.2,51]},"assets":{"sd":{"href":"https://example.org/a.jpg"}}},
        {"id":"b","geometry":{"coordinates":[4.1,51]},"assets":{"thumb":{"href":"https://example.org/b.jpg"}},"collection":"abc","properties":{"geovisio:rank_in_collection":2,"view:azimuth":45,"pers:interior_orientation":{"field_of_view":360}}},
        {"id":"c","geometry":{"coordinates":[4,51]},"assets":{"sd":{"href":"https://maps.google.com/photo"}}}
        ]}"#,4.,51.)?;
        assert_eq!(rows.len(), 2);
        assert!(rows[0].viewer.ends_with("pic=b"));
        assert_eq!(rows[0].bearing, Some(45.));
        assert!(rows[0].panorama);
        assert_eq!(rows[0].sequence, Some(("abc".to_owned(), 2)));
        assert!(!rows[1].panorama);
        let photos=Provider::Mapillary.parse(br#"{"data":[{"id":"123","geometry":{"coordinates":[4,51]},"captured_at":1609459200000,"thumb_1024_url":"https://example.org/1.jpg","creator":{"username":"Mapper"}}]}"#,4.,51.)?;
        assert_eq!(photos[0].date, "2021-01-01");
        assert!(photos[0].credit.contains("Mapper"));
        assert!(photos[0].viewer.ends_with("pKey=123"));
        Ok(())
    }
}
