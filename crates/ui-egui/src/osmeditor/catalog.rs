//! Offline Editor Layer Index search. Never fetch an address merely because it was in the file.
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
    /// The index's `permission_osm` and `license_url`, as given: worded where they are shown.
    pub permission: Option<String>,
    pub license: Option<String>,
}

pub(super) fn search(bytes: &[u8], x: f64, y: f64, cancel: &AtomicBool) -> Result<Vec<Entry>, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid GeoJSON")?;
    let features = root["features"].as_array().ok_or("Expected an Editor Layer Index FeatureCollection")?;
    let mut rows = vec![];
    for f in features {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let p = &f["properties"];
        if p["type"] != "tms" || !matches!(p["category"].as_str(), Some("photo" | "historicphoto")) || p["overlay"] == true {
            continue;
        }
        let g = &f["geometry"];
        let covers = match g["type"].as_str() {
            Some("Polygon") => polygon(&g["coordinates"], x, y),
            Some("MultiPolygon") => g["coordinates"].as_array().is_some_and(|ps| ps.iter().any(|poly| polygon(poly, x, y))),
            _ => f.get("geometry").is_some_and(Value::is_null),
        };
        if !covers {
            continue;
        }
        let (Some(name), Some(url), Some(credit)) = (p["name"].as_str(), p["url"].as_str(), p["attribution"]["text"].as_str()) else {
            continue;
        };
        if name.len() > 256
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
        if rest.contains(['{', '}']) || !url.contains("{z}") || !url.contains("{x}") || !(url.contains("{y}") || url.contains("{-y}")) {
            continue;
        }
        let params = json!({"name":name,"url":url,"attribution":credit,"kind":"raster","anonymous":true,
            "minZoom":p["min_zoom"].as_u64().unwrap_or(0).min(24),"maxZoom":p["max_zoom"].as_u64().unwrap_or(19).min(24)});
        let given = |key: &str| p[key].as_str().map(str::to_owned);
        rows.push(Entry { params, permission: given("permission_osm"), license: given("license_url") });
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coverage_excludes_holes_and_translates_zoom() -> Result<(), String> {
        let bytes=br#"{"features":[{"properties":{"type":"tms","category":"photo","name":"Example","url":"https://example.invalid/{zoom}/{x}/{y}","attribution":{"text":"Credit"}},"geometry":{"type":"Polygon","coordinates":[[[0,0],[4,0],[4,4],[0,4],[0,0]],[[1,1],[3,1],[3,3],[1,3],[1,1]]]}}]}"#;
        let flag = AtomicBool::new(false);
        let rows = search(bytes, 0.5, 0.5, &flag)?;
        assert_eq!(rows[0].params["url"], "https://example.invalid/{z}/{x}/{y}");
        assert_eq!(rows[0].params["attribution"], "Credit");
        assert!(search(bytes, 2., 2., &flag)?.is_empty());
        assert!(search(bytes, 5., 5., &flag)?.is_empty());
        Ok(())
    }
}
