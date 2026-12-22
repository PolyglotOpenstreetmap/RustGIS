//! Local searches of the downloaded directories or a user-selected file. Never fetch an address merely because it was in the file.
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

fn ring(coords: &Value, x: f64, y: f64) -> Option<bool> {
    let points = coords.as_array()?;
    if points.len() < 4 || points.first() != points.last() {
        return None;
    }
    let mut inside = false;
    for pair in points.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let (ax, ay, bx, by) = (a[0].as_f64()?, a[1].as_f64()?, b[0].as_f64()?, b[1].as_f64()?);
        if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
            inside = !inside;
        }
    }
    Some(inside)
}

fn polygon(coords: &Value, x: f64, y: f64) -> bool {
    let Some((outer, holes)) = coords.as_array().and_then(|a| a.split_first()) else { return false };
    ring(outer, x, y) == Some(true) && holes.iter().all(|h| ring(h, x, y) == Some(false))
}

pub(super) struct Entry {
    pub params: Value,
    pub detail: String,
    pub key: String,
    geometry: Value,
    bounds: [f64; 4],
    /// The index's `permission_osm` and `license_url`, as given: worded where they are shown.
    pub permission: Option<String>,
    pub license: Option<String>,
}

fn bounds(value: &Value, b: &mut [f64; 4]) {
    if let Some(items) = value.as_array() {
        if let [x, y, ..] = items.as_slice()
            && let (Some(x), Some(y)) = (x.as_f64(), y.as_f64())
        {
            b[0] = b[0].min(x);
            b[1] = b[1].min(y);
            b[2] = b[2].max(x);
            b[3] = b[3].max(y);
        } else {
            for item in items {
                bounds(item, b);
            }
        }
    }
}

impl Entry {
    pub(super) fn covers(&self, x: f64, y: f64) -> bool {
        let [w, s, e, n] = self.bounds;
        if x < w || x > e || y < s || y > n {
            return false;
        }
        let g = &self.geometry;
        match g["type"].as_str() {
            Some("Polygon") => polygon(&g["coordinates"], x, y),
            Some("MultiPolygon") => g["coordinates"].as_array().is_some_and(|ps| ps.iter().any(|poly| polygon(poly, x, y))),
            _ => g.is_null(),
        }
    }
}

pub(super) fn local(bytes: &[u8], cancel: &AtomicBool) -> Result<Vec<Entry>, String> {
    let mut root: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid GeoJSON")?;
    let Some(Value::Array(features)) = root.get_mut("features").map(Value::take) else {
        return Err("Expected an Editor Layer Index FeatureCollection".into());
    };
    build(features, cancel)
}

pub(super) fn key(url: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    let mut key = String::with_capacity(64);
    for byte in Sha256::digest(url.as_bytes()).iter() {
        let _ = write!(key, "{byte:02x}");
    }
    key
}

pub(super) fn build(features: Vec<Value>, cancel: &AtomicBool) -> Result<Vec<Entry>, String> {
    let mut rows = vec![];
    for mut f in features {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let p = &f["properties"];
        if p["type"] != "tms" || !matches!(p["category"].as_str(), Some("photo" | "historicphoto")) || p["overlay"] == true {
            continue;
        }
        if f.get("geometry").is_none() || p["permission_osm"] == "no" || !p["custom_http_headers"].is_null() {
            continue;
        }
        let (Some(name), Some(url), Some(credit)) = (p["name"].as_str(), p["url"].as_str(), p["attribution"]["text"].as_str()) else {
            continue;
        };
        if rustgis_engine::data::osm::api::street::google(url, name, credit)
            || name.trim().is_empty()
            || name.len() > 256
            || url.len() > 4096
            || credit.trim().is_empty()
            || credit.len() > 2048
            || !url.starts_with("https://")
            || url.contains(['@', '\\'])
            || url.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            continue;
        }
        let url = url.replace("{zoom}", "{z}");
        let mut rest = url.clone();
        for token in ["{x}", "{y}", "{-y}", "{z}"] {
            rest = rest.replace(token, "");
        }
        let wms = url.contains("{bbox-epsg-3857}");
        rest = rest.replace("{bbox-epsg-3857}", "");
        if rest.contains(['{', '}'])
            || (!wms && (!url.contains("{z}") || !url.contains("{x}") || !(url.contains("{y}") || url.contains("{-y}"))))
        {
            continue;
        }
        let params = json!({"name":name,"url":url,"attribution":credit,"kind":"raster","anonymous":true,"tileSize":256,
            "minZoom":p["min_zoom"].as_u64().unwrap_or(0).min(24),"maxZoom":p["max_zoom"].as_u64().unwrap_or(19).min(24)});
        if params["minZoom"].as_u64() > params["maxZoom"].as_u64() {
            continue;
        }
        let given = |key: &str| p[key].as_str().map(str::to_owned);
        let key = key(&url);
        let mut detail = vec![given("catalogue").unwrap_or_else(|| "ELI".into()), format!("z{}–{}", params["minZoom"], params["maxZoom"])];
        for field in ["start_date", "end_date"] {
            if let Some(date) = given(field) {
                detail.push(date);
            }
        }
        if let Some(m) = p["resolution"].as_f64() {
            detail.push(format!("{m} m/px"));
        }
        let permission = given("permission_osm");
        let license = given("license_url");
        let geometry = f["geometry"].take();
        let mut bbox = [180., 90., -180., -90.];
        if geometry.is_null() {
            bbox = [-180., -90., 180., 90.];
        } else {
            bounds(&geometry["coordinates"], &mut bbox);
        }
        rows.push(Entry { params, detail: detail.join(" · "), key, permission, license, geometry, bounds: bbox });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_files_and_unsupported_sources() -> Result<(), String> {
        let flag = AtomicBool::new(false);
        for bytes in [b"[]".as_slice(), b"null", br#"{"features":42}"#] {
            assert!(local(bytes, &flag).is_err());
        }
        let feature = json!({"geometry":null,"properties":{"type":"tms","category":"photo","name":"Ortho","attribution":{"text":"Survey"},"url":"https://example.invalid/{z}/{x}/{y}"}});
        let mut denied = feature.clone();
        denied["properties"]["permission_osm"] = json!("no");
        let mut token = feature.clone();
        token["properties"]["url"] = json!("https://example.invalid/{z}/{x}/{y}?key={apikey}");
        let mut google = feature.clone();
        google["properties"]["url"] = json!("https://mt0.google.com/{z}/{x}/{y}");
        let rows = build(vec![denied, token, google, feature], &flag)?;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].covers(4.4, 51.2));
        assert_eq!(rows[0].params["anonymous"], true);
        Ok(())
    }

    #[test]
    fn coverage_excludes_holes_and_translates_zoom() -> Result<(), String> {
        let bytes=br#"{"features":[{"properties":{"type":"tms","category":"photo","name":"Example","url":"https://example.invalid/{zoom}/{x}/{y}","attribution":{"text":"Credit"}},"geometry":{"type":"Polygon","coordinates":[[[0,0],[4,0],[4,4],[0,4],[0,0]],[[1,1],[3,1],[3,3],[1,3],[1,1]]]}}]}"#;
        let flag = AtomicBool::new(false);
        let rows = local(bytes, &flag)?;
        assert!(rows[0].covers(0.5, 0.5));
        assert_eq!(rows[0].params["url"], "https://example.invalid/{z}/{x}/{y}");
        assert_eq!(rows[0].params["attribution"], "Credit");
        assert!(!rows[0].covers(2., 2.));
        assert!(!rows[0].covers(5., 5.));
        Ok(())
    }
}
