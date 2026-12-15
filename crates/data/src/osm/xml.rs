//! Local OSM 0.6 XML snapshots, including JOSM edit markers.
//! See <https://wiki.openstreetmap.org/wiki/OSM_XML>. No GIS feature conversion.
//! Reject unsupported structure before saving could discard it.

use super::model::{Action, Element, Member, Metadata, NodeId, Object, ObjectId, Position, Snapshot};
use crate::{DataError, Result};
use roxmltree::Node;
use std::collections::BTreeMap;
use std::str::FromStr;

/// Maximum size of a native XML snapshot, in bytes.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_NODES: u32 = 500_000;

#[derive(Debug, Eq, PartialEq)]
pub struct Document {
    pub snapshot: Snapshot,
    // Preserve root policies such as upload='never' and download='never'.
    header: BTreeMap<String, String>,
    bounds: Vec<Bounds>,
}

/// Keep the original decimal strings, including precision beyond node precision.
#[derive(Debug, Eq, PartialEq)]
pub struct Bounds {
    pub minlat: String,
    pub minlon: String,
    pub maxlat: String,
    pub maxlon: String,
    pub origin: Option<String>,
}

impl Document {
    pub fn header(&self) -> &BTreeMap<String, String> {
        &self.header
    }
    pub fn bounds(&self) -> &[Bounds] {
        &self.bounds
    }
}

fn bad(message: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("OSM XML: {message}"))
}

fn required<'a>(n: Node<'a, '_>, key: &str) -> Result<&'a str> {
    n.attribute(key).ok_or_else(|| bad(format!("missing {key} on <{}>", n.tag_name().name())))
}

fn parse<T: FromStr>(s: &str, key: &str) -> Result<T> {
    s.parse().map_err(|_| bad(format!("invalid {key}")))
}

fn optional<T: FromStr>(n: Node<'_, '_>, key: &str) -> Result<Option<T>> {
    n.attribute(key).map(|s| parse(s, key)).transpose()
}

fn check(n: Node<'_, '_>, keys: &[&str], leaf: bool) -> Result<()> {
    for a in n.attributes() {
        if !keys.contains(&a.name()) {
            return Err(bad(format!("unsupported {} on <{}>", a.name(), n.tag_name().name())));
        }
    }
    if leaf && n.children().any(|c| c.is_element()) {
        return Err(bad("unexpected nested element"));
    }
    Ok(())
}

// Avoid float rounding and reject extra significant digits rather than truncating.
fn fixed(s: &str) -> Result<i64> {
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (whole, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let frac = frac.trim_end_matches('0');
    if whole.is_empty() || frac.len() > 7 || !whole.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return Err(bad("expected decimal coordinates at 1e-7 degree precision"));
    }
    let digits = format!("{}{whole}{frac:0<7}", if s.starts_with('-') { "-" } else { "" });
    parse(&digits, "coordinate")
}

fn read_object(n: Node<'_, '_>) -> Result<Object> {
    let id = parse(required(n, "id")?, "id")?;
    let mut element = match n.tag_name().name() {
        "node" => {
            let position = match (n.attribute("lon"), n.attribute("lat")) {
                (None, None) => None,
                (Some(x), Some(y)) => Some(Position { lon_e7: fixed(x)?, lat_e7: fixed(y)? }),
                _ => return Err(bad("node needs both coordinates or neither")),
            };
            Element::Node { id: NodeId(id), position }
        }
        "way" => Element::Way { id, nodes: vec![] },
        "relation" => Element::Relation { id, members: vec![] },
        _ => return Err(bad("expected node, way, relation or bounds")),
    };
    for a in n.attributes() {
        match a.name() {
            "id" | "action" | "version" | "changeset" | "timestamp" | "uid" | "user" | "visible" => {}
            "lat" | "lon" if matches!(element, Element::Node { .. }) => {}
            key => return Err(bad(format!("unsupported {key} on object {id}"))),
        }
    }
    let metadata = Metadata {
        action: match n.attribute("action") {
            None => None,
            Some("create") => Some(Action::Create),
            Some("modify") => Some(Action::Modify),
            Some("delete") => Some(Action::Delete),
            _ => return Err(bad("unknown edit action")),
        },
        version: optional(n, "version")?,
        changeset: optional(n, "changeset")?,
        timestamp: n.attribute("timestamp").map(str::to_owned),
        uid: optional(n, "uid")?,
        user: n.attribute("user").map(str::to_owned),
        visible: optional(n, "visible")?,
    };
    let mut tags = vec![];
    for child in n.children().filter(Node::is_element) {
        match (child.tag_name().name(), &mut element) {
            ("tag", _) => {
                check(child, &["k", "v"], true)?;
                tags.push((required(child, "k")?.to_owned(), required(child, "v")?.to_owned()));
            }
            ("nd", Element::Way { nodes, .. }) => {
                check(child, &["ref"], true)?;
                nodes.push(NodeId(parse(required(child, "ref")?, "ref")?));
            }
            ("member", Element::Relation { members, .. }) => {
                check(child, &["type", "ref", "role"], true)?;
                let target = parse(required(child, "ref")?, "ref")?;
                let target = match required(child, "type")? {
                    "node" => ObjectId::Node(NodeId(target)),
                    "way" => ObjectId::Way(target),
                    "relation" => ObjectId::Relation(target),
                    _ => return Err(bad("unknown member type")),
                };
                members.push(Member { target, role: child.attribute("role").map(str::to_owned) });
            }
            (name, _) => return Err(bad(format!("unexpected <{name}> on object {id}"))),
        }
    }
    Ok(Object { element, tags, metadata })
}

/// Parse one bounded UTF-8 snapshot. A failure returns no partial document.
pub fn read(bytes: &[u8]) -> Result<Document> {
    if bytes.len() > MAX_BYTES {
        return Err(bad("input exceeds 16 MiB"));
    }
    let input = std::str::from_utf8(bytes).map_err(|_| bad("expected UTF-8"))?;
    let tree = roxmltree::Document::parse_with_options(input, roxmltree::ParsingOptions { nodes_limit: MAX_NODES, ..Default::default() })
        .map_err(bad)?;
    for n in tree.descendants() {
        if n.is_pi()
            || (n.is_text() && n.text().is_some_and(|s| !s.trim().is_empty()))
            || n.tag_name().namespace().is_some()
            || n.attributes().any(|a| a.namespace().is_some())
        {
            return Err(bad("unsupported XML content or namespace"));
        }
    }
    let root = tree.root_element();
    if !root.has_tag_name("osm") || root.attribute("version") != Some("0.6") {
        return Err(bad("expected <osm version='0.6'>"));
    }
    check(root, &["version", "generator", "upload", "download", "locked", "copyright", "attribution", "license", "origin"], false)?;
    let header = root.attributes().map(|a| (a.name().to_owned(), a.value().to_owned())).collect();
    let mut snapshot = Snapshot::default();
    let mut bounds = vec![];
    for n in root.children().filter(Node::is_element) {
        if n.has_tag_name("bounds") {
            check(n, &["minlat", "minlon", "maxlat", "maxlon", "origin"], true)?;
            let coord = |key: &str| -> Result<String> {
                let value = required(n, key)?;
                if !parse::<f64>(value, key)?.is_finite() {
                    return Err(bad("non-finite bounds"));
                }
                Ok(value.to_owned())
            };
            bounds.push(Bounds {
                minlat: coord("minlat")?,
                minlon: coord("minlon")?,
                maxlat: coord("maxlat")?,
                maxlon: coord("maxlon")?,
                origin: n.attribute("origin").map(str::to_owned),
            });
        } else {
            snapshot.insert(read_object(n)?).map_err(|id| bad(format!("duplicate {id:?}")))?;
        }
    }
    Ok(Document { snapshot, header, bounds })
}

fn decimal(v: i64) -> String {
    let mag = v.unsigned_abs();
    format!("{}{}.{:07}", if v < 0 { "-" } else { "" }, mag / 10_000_000, mag % 10_000_000)
}

fn attr(out: &mut String, key: &str, value: &str) -> Result<()> {
    out.push(' ');
    out.push_str(key);
    out.push_str("=\"");
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => return Err(bad("invalid XML character")),
            _ => out.push(c),
        }
        if out.len() > MAX_BYTES {
            return Err(bad("output exceeds 16 MiB"));
        }
    }
    out.push('"');
    Ok(())
}

fn identity(id: ObjectId) -> (&'static str, i64) {
    match id {
        ObjectId::Node(NodeId(i)) => ("node", i),
        ObjectId::Way(i) => ("way", i),
        ObjectId::Relation(i) => ("relation", i),
    }
}

/// Serialize to memory only. Never opens or replaces a source file.
/// Compact output avoids consuming the parser's node budget with indentation.
pub fn write(doc: &Document) -> Result<Vec<u8>> {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><osm");
    for (key, value) in &doc.header {
        attr(&mut out, key, value)?;
    }
    out.push('>');
    let mut count = 2 + doc.bounds.len();
    for b in &doc.bounds {
        out.push_str("<bounds");
        for (k, v) in [("minlat", &b.minlat), ("minlon", &b.minlon), ("maxlat", &b.maxlat), ("maxlon", &b.maxlon)] {
            attr(&mut out, k, v)?;
        }
        if let Some(origin) = &b.origin {
            attr(&mut out, "origin", origin)?;
        }
        out.push_str("/>");
    }
    for obj in doc.snapshot.objects() {
        count += 1
            + obj.tags.len()
            + match &obj.element {
                Element::Node { .. } => 0,
                Element::Way { nodes, .. } => nodes.len(),
                Element::Relation { members, .. } => members.len(),
            };
        if count > MAX_NODES as usize {
            return Err(bad("output exceeds XML node limit"));
        }
        let (kind, id) = identity(obj.id());
        out.push('<');
        out.push_str(kind);
        attr(&mut out, "id", &id.to_string())?;
        let m = &obj.metadata;
        if let Some(action) = m.action {
            attr(
                &mut out,
                "action",
                match action {
                    Action::Create => "create",
                    Action::Modify => "modify",
                    Action::Delete => "delete",
                },
            )?;
        }
        if let Some(v) = m.version {
            attr(&mut out, "version", &v.to_string())?;
        }
        if let Some(v) = m.changeset {
            attr(&mut out, "changeset", &v.to_string())?;
        }
        if let Some(v) = m.uid {
            attr(&mut out, "uid", &v.to_string())?;
        }
        if let Some(v) = m.visible {
            attr(&mut out, "visible", &v.to_string())?;
        }
        if let Some(v) = &m.user {
            attr(&mut out, "user", v)?;
        }
        if let Some(v) = &m.timestamp {
            attr(&mut out, "timestamp", v)?;
        }
        if let Element::Node { position: Some(p), .. } = &obj.element {
            attr(&mut out, "lat", &decimal(p.lat_e7))?;
            attr(&mut out, "lon", &decimal(p.lon_e7))?;
        }
        out.push('>');
        match &obj.element {
            Element::Node { .. } => {}
            Element::Way { nodes, .. } => {
                for node in nodes {
                    out.push_str("<nd");
                    attr(&mut out, "ref", &node.0.to_string())?;
                    out.push_str("/>");
                }
            }
            Element::Relation { members, .. } => {
                for member in members {
                    let (ty, target) = identity(member.target);
                    out.push_str("<member");
                    attr(&mut out, "type", ty)?;
                    attr(&mut out, "ref", &target.to_string())?;
                    if let Some(role) = &member.role {
                        attr(&mut out, "role", role)?;
                    }
                    out.push_str("/>");
                }
            }
        }
        for (key, value) in &obj.tags {
            out.push_str("<tag");
            attr(&mut out, "k", key)?;
            attr(&mut out, "v", value)?;
            out.push_str("/>");
        }
        out.push_str("</");
        out.push_str(kind);
        out.push('>');
    }
    out.push_str("</osm>");
    if out.len() > MAX_BYTES {
        return Err(bad("output exceeds 16 MiB"));
    }
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_edit_round_trip() -> Result<()> {
        let input = include_bytes!("partial.osm");
        let doc = read(input)?;
        assert_eq!(doc.header()["upload"], "never");
        assert_eq!(doc.bounds().len(), 2);
        assert_eq!(doc.snapshot.objects().len(), 4);
        let point = doc.snapshot.get(ObjectId::Node(NodeId(-1))).ok_or_else(|| bad("missing node"))?;
        assert_eq!(point.element, Element::Node { id: NodeId(-1), position: Some(Position { lat_e7: 508500001, lon_e7: -1 }) });
        assert_eq!(point.tags[0].1, "Liège & \"Nord\"\n\t\r<");
        let deleted = doc.snapshot.get(ObjectId::Node(NodeId(8))).ok_or_else(|| bad("missing tombstone"))?;
        assert_eq!(deleted.metadata.action, Some(Action::Delete));
        assert_eq!(deleted.metadata.visible, Some(false));
        let relation = doc.snapshot.get(ObjectId::Relation(7)).ok_or_else(|| bad("missing relation"))?;
        assert_eq!(relation.metadata.action, Some(Action::Modify));
        assert_eq!(relation.metadata.version, Some(3));
        let Element::Relation { members, .. } = &relation.element else {
            return Err(bad("wrong type"));
        };
        assert_eq!(members.len(), 4);
        assert_eq!(members[0].role.as_deref(), Some(""));
        assert_eq!(members[2].role, None);
        assert_eq!(members[0].target, members[2].target);
        let bytes = write(&doc)?;
        assert_eq!(read(&bytes)?, doc);
        Ok(())
    }

    #[test]
    fn refuse_loss_or_malformed_structure() {
        for body in [
            "<node id='1'/><node id='1'/>",
            "<node id='2' lat='0'/>",
            "<node id='1' lon='1.00000001' lat='0'/>",
            "<way id='1' action='unknown'/>",
            "<node id='1'><nd ref='1'/></node>",
            "<way id='1' future='1'/>",
            "<future/>",
            "<relation id='1'><member type='other' ref='7'/></relation>",
            "<node>",
            "text",
        ] {
            assert!(read(format!("<osm version='0.6'>{body}</osm>").as_bytes()).is_err(), "{body}");
        }
        assert!(read(b"<osm version='0.7'/>").is_err());
        assert!(read(b"<!DOCTYPE osm [<!ENTITY x 'test'>]><osm version='0.6'/>").is_err());
        assert!(read(&[0xff]).is_err());
    }

    #[test]
    fn limits_and_numeric_edges() -> Result<()> {
        assert!(read(&vec![b' '; MAX_BYTES + 1]).is_err());
        for v in [i64::MIN, -1, 0, 1, i64::MAX] {
            assert_eq!(fixed(&decimal(v))?, v);
        }
        let mut doc = read(b"<osm version='0.6'/>")?;
        doc.snapshot
            .insert(Object {
                element: Element::Way { id: 1, nodes: vec![NodeId(1); MAX_NODES as usize] },
                metadata: Metadata::default(),
                tags: vec![],
            })
            .map_err(|_| bad("duplicate"))?;
        assert!(write(&doc).is_err());
        Ok(())
    }
}
