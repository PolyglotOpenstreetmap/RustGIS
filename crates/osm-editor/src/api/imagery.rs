//! Public imagery directories. Only these two fixed endpoints are requested.
//! Keep the validated body and its HTTP validators in one atomic cache entry.
use serde_json::{Value, json};
use std::{
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const MAX: usize = 24 * 1024 * 1024;
const WEEK: u64 = 7 * 86400;
const JOSM: &str = "https://josm.openstreetmap.de/maps";
const ELI: &str = "https://osmlab.github.io/editor-layer-index/imagery.geojson";

fn coverage(bounds: roxmltree::Node<'_, '_>) -> Option<Value> {
    let mut polygons = Vec::new();
    for shape in bounds.children().filter(|n| n.has_tag_name("shape")) {
        let mut points = Vec::new();
        for p in shape.children().filter(|n| n.has_tag_name("point")) {
            let lon = p.attribute("lon")?.parse::<f64>().ok()?;
            let lat = p.attribute("lat")?.parse::<f64>().ok()?;
            if !lon.is_finite() || !lat.is_finite() {
                return None;
            }
            points.push([lon, lat]);
        }
        if points.len() < 3 {
            return None;
        }
        if points.first() != points.last() {
            points.push(points[0]);
        }
        polygons.push([points]);
    }
    if polygons.is_empty() {
        let get = |key: &str| bounds.attribute(key)?.parse::<f64>().ok();
        let (w, s, e, n) = (get("min-lon")?, get("min-lat")?, get("max-lon")?, get("max-lat")?);
        if w >= e || s >= n {
            return None;
        }
        polygons.push([vec![[w, s], [e, s], [e, n], [w, n], [w, s]]]);
    }
    Some(json!({"type":"MultiPolygon","coordinates":polygons}))
}

fn josm(bytes: &[u8]) -> Result<Vec<Value>, String> {
    let doc = roxmltree::Document::parse_with_options(
        std::str::from_utf8(bytes).map_err(|_| "Invalid catalogue encoding")?,
        roxmltree::ParsingOptions { nodes_limit: 1_000_000, ..Default::default() },
    )
    .map_err(|e| e.to_string())?;
    let root = doc.root_element();
    if !root.has_tag_name("imagery") {
        return Err("Expected JOSM imagery".into());
    }
    let mut rows = Vec::new();
    for e in root.children().filter(|n| n.has_tag_name("entry")) {
        let child = |key: &str| e.children().find(|c| c.has_tag_name(key) && !c.has_attribute("lang"));
        let field = |key: &str| child(key).and_then(|n| n.text()).map(str::trim);
        if !matches!(field("category"), Some("photo" | "historicphoto"))
            || ["eula", "custom-http-header", "terms-of-use-text"].iter().any(|k| child(k).is_some())
        {
            continue;
        }
        let Some(url) = field("url") else { continue };
        let url = match field("type") {
            Some("tms") => url.to_owned(),
            Some("wms")
                if child("projections").is_some_and(|p| p.children().any(|n| n.has_tag_name("code") && n.text() == Some("EPSG:3857")))
                    && url.contains("{proj}")
                    && url.contains("{bbox}") =>
            {
                url.replace("{proj}", "EPSG:3857")
                    .replace("{bbox}", "{bbox-epsg-3857}")
                    .replace("{width}", "256")
                    .replace("{height}", "256")
            }
            _ => continue,
        };
        let geometry = match child("bounds") {
            Some(b) => match coverage(b) {
                Some(g) => g,
                None => continue,
            },
            None => Value::Null,
        };
        let zoom = |key: &str| field(key).and_then(|s| s.parse::<u8>().ok());
        rows.push(json!({"geometry":geometry,"properties":{"type":"tms","category":field("category"),"name":field("name"),"url":url,
            "attribution":{"text":field("attribution-text")},"license_url":field("terms-of-use-url").or_else(||field("permission-ref")),
            "start_date":field("date"),"min_zoom":zoom("min-zoom"),"max_zoom":zoom("max-zoom"),"catalogue":"JOSM"}}));
    }
    Ok(rows)
}

pub(super) fn parse(endpoint: &str, bytes: &[u8]) -> Result<Vec<Value>, String> {
    let features = if endpoint == JOSM {
        josm(bytes)?
    } else {
        let mut root: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if root["type"] != "FeatureCollection" {
            return Err("Expected Editor Layer Index".into());
        }
        let Value::Array(features) = root["features"].take() else { return Err("Missing features".into()) };
        features
    };
    if !features.iter().any(|f| {
        f["properties"]["url"].is_string()
            && f["properties"]["name"].is_string()
            && matches!(f["properties"]["category"].as_str(), Some("photo" | "historicphoto"))
    }) {
        return Err("Empty imagery directory".into());
    }
    Ok(features)
}

fn cached(path: &Path, endpoint: &str) -> Option<(Value, Vec<u8>, Vec<Value>)> {
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take((MAX + 8193) as u64).read_to_end(&mut bytes).ok()?;
    let i = bytes.iter().take(8192).position(|&b| b == b'\n')?;
    let header: Value = serde_json::from_slice(&bytes[..i]).ok()?;
    if header["url"] != endpoint {
        return None;
    }
    bytes.drain(..=i);
    if bytes.len() > MAX {
        return None;
    }
    let features = parse(endpoint, &bytes).ok()?;
    Some((header, bytes, features))
}

enum Reply {
    Unchanged,
    New(Value, Vec<u8>),
}

fn request(endpoint: &str, old: &Value, cancel: &AtomicBool) -> Result<Reply, String> {
    let mut req = super::client().get(endpoint);
    for (field, key) in [("etag", "If-None-Match"), ("modified", "If-Modified-Since")] {
        if let Some(v) = old[field].as_str() {
            req = req.header(key, v);
        }
    }
    let mut reply = req.call().map_err(|e| e.to_string())?;
    match reply.status().as_u16() {
        304 => return Ok(Reply::Unchanged),
        200 => {}
        status => return Err(format!("HTTP {status}")),
    }
    let header = |key: &str| reply.headers().get(key).and_then(|v| v.to_str().ok()).filter(|v| v.len() < 1024);
    let meta = json!({"url":endpoint,"etag":header("etag"),"modified":header("last-modified")});
    let mut bytes = Vec::new();
    let mut reader = reply.body_mut().with_config().limit(MAX as u64 + 2).reader();
    let mut chunk = [0; 16384];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let n = reader.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > MAX {
            return Err("Catalogue exceeds 24 MiB".into());
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(Reply::New(meta, bytes))
}

fn directory(
    path: &Path,
    endpoint: &str,
    now: u64,
    refresh: bool,
    fetch: impl FnOnce(&Value) -> Result<Reply, String>,
) -> Result<(Vec<Value>, String), String> {
    let old = cached(path, endpoint);
    let meta = old.as_ref().map_or(&Value::Null, |o| &o.0);
    if !refresh
        && meta["checked"].as_u64().is_some_and(|t| t <= now && now - t < WEEK)
        && let Some((_, _, features)) = old
    {
        return Ok((features, "cached".into()));
    }
    let result = fetch(meta).and_then(|reply| match reply {
        Reply::Unchanged => Ok(None),
        Reply::New(header, bytes) => parse(endpoint, &bytes).map(|features| Some((header, bytes, features))),
    });
    let (mut header, body, features) = match result {
        Ok(Some(new)) => new,
        Ok(None) => old.ok_or("No valid local copy for HTTP 304")?,
        Err(e) => return old.map(|(_, _, f)| (f, format!("using previous copy ({e})"))).ok_or(e),
    };
    header["checked"] = json!(now);
    let mut bytes = header.to_string().into_bytes();
    bytes.push(b'\n');
    bytes.extend_from_slice(&body);
    let status = match rustgis_data::io::replace_atomic(path, &bytes) {
        Ok(()) => "checked".to_owned(),
        Err(e) => format!("not saved ({e})"),
    };
    Ok((features, status))
}

/// Load both independent catalogues. A failed refresh never discards a usable copy.
pub fn load(refresh: bool, cancel: &AtomicBool) -> Result<(Vec<Value>, String), String> {
    let dir = rustgis_data::dirs::cache_dir().ok_or("No cache directory")?.join("osm-imagery");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
    let mut rows = Vec::new();
    let mut status = Vec::new();
    for (name, url) in [("ELI", ELI), ("JOSM", JOSM)] {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        match directory(&dir.join(name), url, now, refresh, |meta| request(url, meta, cancel)) {
            Ok((features, msg)) => {
                rows.extend(features);
                status.push(format!("{name}: {msg}"));
            }
            Err(e) => status.push(format!("{name}: {e}")),
        }
    }
    let message = status.join(" · ");
    if rows.is_empty() { Err(message) } else { Ok((rows, message)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &[u8]=br#"<imagery><entry><type>wms</type><name>Ortho</name><category>photo</category><attribution-text>Survey</attribution-text><projections><code>EPSG:3857</code></projections><url>https://example.invalid/?crs={proj}&amp;bbox={bbox}</url><bounds min-lon="3" max-lon="6" min-lat="49" max-lat="52"/></entry></imagery>"#;

    #[test]
    fn fresh_cache_skips_network_and_failed_refresh_preserves_validated_copy() -> Result<(), String> {
        let path = std::env::temp_dir().join(format!(
            "rustgis-imagery-{}-{}.test",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos()
        ));
        let (rows, _) = directory(&path, JOSM, 1, false, |_| Ok(Reply::New(json!({"url":JOSM,"etag":"v1"}), SAMPLE.to_vec())))?;
        assert_eq!(rows[0]["properties"]["url"], "https://example.invalid/?crs=EPSG:3857&bbox={bbox-epsg-3857}");
        assert_eq!(directory(&path, JOSM, WEEK, false, |_| panic!("fresh cache"))?.0, rows);
        directory(&path, JOSM, WEEK + 1, false, |old| {
            assert_eq!(old["etag"], "v1");
            Ok(Reply::Unchanged)
        })?;
        assert_eq!(directory(&path, JOSM, WEEK + 2, false, |_| panic!("revalidated"))?.0, rows);
        let before = std::fs::read(&path).map_err(|e| e.to_string())?;
        assert_eq!(directory(&path, JOSM, WEEK + 3, true, |_| Ok(Reply::New(json!({}), b"<imagery/>".to_vec())))?.0, rows);
        assert_eq!(directory(&path, JOSM, WEEK + 3, true, |_| Err("offline".into()))?.0, rows);
        assert_eq!(std::fs::read(&path).map_err(|e| e.to_string())?, before);
        std::fs::remove_file(path).map_err(|e| e.to_string())
    }
}
