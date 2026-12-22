//! OSM API 0.6 downloads. No recursive fetches.
mod account;
pub mod imagery;
pub mod street;
mod upload;
use super::{model::ObjectId, xml};
pub use account::{Account, Authorization};
use std::{
    io::Read,
    sync::{
        LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
pub use upload::{Preview, Receipt};

fn url(id: ObjectId) -> Result<String, String> {
    let (kind, raw) = xml::identity(id);
    if raw <= 0 {
        return Err("Enter a positive OSM ID".into());
    }
    let suffix = if matches!(id, ObjectId::Node(_)) { "" } else { "/full" };
    Ok(format!("https://api.openstreetmap.org/api/0.6/{kind}/{raw}{suffix}"))
}

fn response(id: Option<ObjectId>, status: u16, mut body: impl Read, cancel: &AtomicBool) -> Result<xml::Document, String> {
    match status {
        200 => {}
        404 => return Err("OSM object not found".into()),
        410 => return Err("OSM object was deleted".into()),
        429 | 509 => return Err("OSM download limit reached. Try again later.".into()),
        _ => return Err(format!("OSM download failed (HTTP {status})")),
    }
    let mut bytes = Vec::new();
    let mut buf = [0; 16384];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let count = body.read(&mut buf).map_err(|e| format!("OSM download interrupted: {e}"))?;
        if count == 0 {
            break;
        }
        if bytes.len() + count > xml::MAX_BYTES {
            return Err("OSM response exceeds 16 MiB".into());
        }
        bytes.extend_from_slice(&buf[..count]);
    }
    let doc = xml::read(&bytes).map_err(|e| e.to_string())?;
    if doc.snapshot.objects().len() == 0 || id.is_some_and(|id| doc.snapshot.get(id).is_none()) {
        return Err("Requested object missing from OSM response".into());
    }
    for o in doc.snapshot.objects() {
        if xml::identity(o.id()).1 <= 0
            || o.metadata.version.unwrap_or_default() == 0
            || o.metadata.action.is_some()
            || o.metadata.visible == Some(false)
        {
            return Err("Expected live, versioned OSM objects without local actions".into());
        }
    }
    Ok(doc)
}

/// Download a node or a way/relation with the dependencies supplied by OSM.
/// A relation may still have missing descendants. Call on a worker thread.
pub fn download(id: ObjectId, cancel: &AtomicBool) -> Result<xml::Document, String> {
    fetch(client(), &url(id)?, Some(id), cancel)
}

/// The largest box the API's map call answers, in square degrees.
pub const MAX_AREA: f64 = 0.25;

/// Why the API's map call would refuse the box (west, south, east and north in degrees), which a
/// form says before asking: it is out of the world, empty, across the date line or over [`MAX_AREA`].
pub fn check_area([w, s, e, n]: [f64; 4]) -> Result<(), String> {
    if !((-180.0..=180.0).contains(&w)
        && (-90.0..=90.0).contains(&s)
        && w < e
        && e <= 180.0
        && s < n
        && n <= 90.0
        && (e - w) * (n - s) <= MAX_AREA)
    {
        return Err("Choose a WGS84 area up to 0.25 square degrees without crossing the date line".into());
    }
    Ok(())
}

fn map_url(bounds: [f64; 4]) -> Result<String, String> {
    check_area(bounds)?;
    let [w, s, e, n] = bounds;
    Ok(format!("https://api.openstreetmap.org/api/0.6/map?bbox={w},{s},{e},{n}"))
}

pub fn area(bounds: [f64; 4], cancel: &AtomicBool) -> Result<xml::Document, String> {
    fetch(client(), &map_url(bounds)?, None, cancel)
}

fn client() -> &'static ureq::Agent {
    static CLIENT: LazyLock<ureq::Agent> = LazyLock::new(|| {
        ureq::Agent::config_builder()
            .tls_config(crate::http::tls_config())
            .user_agent(concat!("RustGIS/", env!("CARGO_PKG_VERSION"), " (https://github.com/PolyglotOpenstreetmap/RustGIS)"))
            .timeout_global(Some(Duration::from_secs(30)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into()
    });
    &CLIENT
}

fn fetch(client: &ureq::Agent, endpoint: &str, id: Option<ObjectId>, cancel: &AtomicBool) -> Result<xml::Document, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let mut reply = client.get(endpoint).header("Accept", "application/xml").call().map_err(|e| format!("OSM download failed: {e}"))?;
    response(id, reply.status().as_u16(), reply.body_mut().as_reader(), cancel)
}

#[cfg(test)]
mod tests {
    use super::super::edit::{Edit, Editor};
    use super::*;
    use crate::osm::model::{Element, NodeId};

    #[test]
    fn public_endpoints_are_typed_and_positive() -> Result<(), String> {
        assert_eq!(url(ObjectId::Node(NodeId(1)))?, "https://api.openstreetmap.org/api/0.6/node/1");
        assert!(url(ObjectId::Way(2))?.ends_with("/way/2/full"));
        assert!(url(ObjectId::Relation(3))?.ends_with("/relation/3/full"));
        assert!(url(ObjectId::Way(-1)).is_err());
        assert!(url(ObjectId::Relation(0)).is_err());
        assert!(map_url([4., 50., 4.1, 50.1])?.ends_with("bbox=4,50,4.1,50.1"));
        for b in [[0., 0., 1., 1.], [1., 0., 0., 1.], [0., 0., f64::NAN, 1.], [0., 90., 1., 91.]] {
            assert!(map_url(b).is_err());
        }
        Ok(())
    }

    #[test]
    fn partial_relation_retains_order_and_version() -> Result<(), Box<dyn std::error::Error>> {
        use std::{
            io::{BufRead, BufReader, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let endpoint = format!("http://{}/api/0.6/relation/3/full", listener.local_addr()?);
        let server = std::thread::Builder::new().spawn(move || -> std::io::Result<()> {
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            assert_eq!(line, "GET /api/0.6/relation/3/full HTTP/1.1\r\n");
            for header in reader.lines() {
                if header?.is_empty() {
                    break;
                }
            }
            let body = r#"<osm version="0.6"><relation id="3" version="9">
                <member type="way" ref="7" role="forward"/>
                <member type="way" ref="7" role="backward"/>
            </relation></osm>"#;
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
        })?;
        let client = ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(5))).build().into();
        let id = ObjectId::Relation(3);
        let doc = fetch(&client, &endpoint, Some(id), &AtomicBool::new(false))?;
        server.join().map_err(|_| "mock server failed")??;
        let o = doc.snapshot.get(id).ok_or("missing relation")?;
        assert_eq!(o.metadata.version, Some(9));
        let Element::Relation { members, .. } = &o.element else { return Err("wrong type".into()) };
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].target, members[1].target);
        assert_eq!(members[0].role.as_deref(), Some("forward"));
        assert_eq!(members[1].role.as_deref(), Some("backward"));
        let mut editor = Editor::new(doc)?;
        assert!(editor.changes().len() == 0);
        editor.apply([Edit::Tag(id, "ref".into(), Some("R3".into()))])?;
        let change = String::from_utf8(editor.osm_change()?)?;
        assert!(change.contains(r#"<modify><relation id="3" version="9""#));
        assert_eq!(change.matches(r#"<member type="way" ref="7""#).count(), 2);
        assert!(editor.undo() && editor.changes().len() == 0);
        Ok(())
    }

    #[test]
    fn reject_failed_incomplete_and_untrusted_downloads() {
        let id = ObjectId::Way(1);
        let cancel = AtomicBool::new(false);
        let good = br#"<osm version="0.6"><way id="1" version="5"/></osm>"#;
        for code in [301, 404, 410, 429, 500, 509] {
            assert!(response(Some(id), code, &good[..], &cancel).is_err());
        }
        assert!(response(Some(id), 200, &good[..], &AtomicBool::new(true)).is_err());
        assert!(response(Some(id), 200, &good[..30], &cancel).is_err());
        assert!(response(Some(ObjectId::Relation(1)), 200, &good[..], &cancel).is_err());
        for attrs in ["", "version='0'", "version='1' action='modify'", "version='2' visible='false'"] {
            let xml = format!("<osm version='0.6'><way id='1' {attrs}/></osm>");
            assert!(response(Some(id), 200, xml.as_bytes(), &cancel).is_err());
        }
        assert!(response(Some(id), 200, std::io::repeat(0), &cancel).is_err());
    }
}
