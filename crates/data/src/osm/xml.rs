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
/// A lenient read never writes its tree back, so indentation need not fit the writer's budget.
/// The byte limit still bounds the tree.
const MAX_LENIENT_NODES: u32 = 2_000_000;
/// Elements whose text a lenient read counts as left out. Text inside a skipped element goes with it.
const KEPT: [&str; 8] = ["osm", "bounds", "node", "way", "relation", "tag", "nd", "member"];

/// What [`read_lenient`] changed or left out, as counts. All zero for a file [`read`] also accepts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Lenient {
    /// Coordinates with more than seven decimal places, rounded half away from zero.
    pub rounded: usize,
    /// Unknown elements and processing instructions, each counted once with what it holds.
    pub elements: usize,
    /// Unknown attributes on kept elements.
    pub attributes: usize,
    /// Text directly inside kept elements.
    pub text: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Document {
    pub snapshot: Snapshot,
    // Preserve root policies such as upload='never' and download='never'.
    header: BTreeMap<String, String>,
    bounds: Vec<Bounds>,
    // A lenient read that changed or left something out. Writing would make the loss permanent.
    lossy: bool,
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
    /// Whether [`read_lenient`] changed or left out content. [`write`] refuses such a document.
    pub fn lossy(&self) -> bool {
        self.lossy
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

// `lax` is `None` for a strict read, which refuses what a lenient read counts there.
fn check(n: Node<'_, '_>, keys: &[&str], leaf: bool, lax: &mut Option<Lenient>) -> Result<()> {
    for a in n.attributes() {
        if !keys.contains(&a.name()) {
            match lax {
                Some(l) => l.attributes += 1,
                None => return Err(bad(format!("unsupported {} on <{}>", a.name(), n.tag_name().name()))),
            }
        }
    }
    let nested = if leaf { n.children().filter(Node::is_element).count() } else { 0 };
    match lax {
        Some(l) => l.elements += nested,
        None if nested > 0 => return Err(bad("unexpected nested element")),
        None => {}
    }
    Ok(())
}

// Avoid float rounding. A strict read rejects extra significant digits; a lenient read rounds
// them half away from zero, as JOSM writes up to eleven decimals, and counts the coordinate.
fn fixed(s: &str, lax: &mut Option<Lenient>) -> Result<i64> {
    let precision = || bad("expected decimal coordinates at 1e-7 degree precision");
    let negative = s.starts_with('-');
    let unsigned = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (whole, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let frac = frac.trim_end_matches('0');
    if whole.is_empty() || !whole.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return Err(precision());
    }
    // All ASCII digits, so any byte offset is a character boundary.
    let (kept, extra) = frac.split_at_checked(7).unwrap_or((frac, ""));
    let value: i64 = parse(&format!("{}{whole}{kept:0<7}", if negative { "-" } else { "" }), "coordinate")?;
    if extra.is_empty() {
        return Ok(value);
    }
    let Some(l) = lax else { return Err(precision()) };
    l.rounded += 1;
    if extra.as_bytes().first().is_some_and(|b| *b >= b'5') {
        return value.checked_add(if negative { -1 } else { 1 }).ok_or_else(precision);
    }
    Ok(value)
}

fn read_object(n: Node<'_, '_>, lax: &mut Option<Lenient>) -> Result<Object> {
    let id = parse(required(n, "id")?, "id")?;
    let mut element = match n.tag_name().name() {
        "node" => {
            let position = match (n.attribute("lon"), n.attribute("lat")) {
                (None, None) => None,
                (Some(x), Some(y)) => Some(Position { lon_e7: fixed(x, lax)?, lat_e7: fixed(y, lax)? }),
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
            key => match lax {
                Some(l) => l.attributes += 1,
                None => return Err(bad(format!("unsupported {key} on object {id}"))),
            },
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
                check(child, &["k", "v"], true, lax)?;
                tags.push((required(child, "k")?.to_owned(), required(child, "v")?.to_owned()));
            }
            ("nd", Element::Way { nodes, .. }) => {
                check(child, &["ref"], true, lax)?;
                nodes.push(NodeId(parse(required(child, "ref")?, "ref")?));
            }
            ("member", Element::Relation { members, .. }) => {
                check(child, &["type", "ref", "role"], true, lax)?;
                let target = parse(required(child, "ref")?, "ref")?;
                let target = match required(child, "type")? {
                    "node" => ObjectId::Node(NodeId(target)),
                    "way" => ObjectId::Way(target),
                    "relation" => ObjectId::Relation(target),
                    _ => return Err(bad("unknown member type")),
                };
                members.push(Member { target, role: child.attribute("role").map(str::to_owned) });
            }
            (name, _) => match lax {
                Some(l) => l.elements += 1,
                None => return Err(bad(format!("unexpected <{name}> on object {id}"))),
            },
        }
    }
    Ok(Object { element, tags, metadata })
}

/// Parse one bounded UTF-8 snapshot. A failure returns no partial document.
pub fn read(bytes: &[u8]) -> Result<Document> {
    read_with(bytes, &mut None)
}

/// Parse a snapshot for inspection, keeping what [`read`] keeps and counting the rest instead of
/// refusing it: coordinates past seven decimals are rounded (JOSM), and unknown elements,
/// attributes and text are left out (Overpass `<note>` and `<meta>`, JOSM `<changeset>`).
/// Still refused: a DTD, namespaces, duplicate identities, unreadable numbers and a node with
/// one coordinate. [`write`] refuses the document when any count is not zero.
pub fn read_lenient(bytes: &[u8]) -> Result<(Document, Lenient)> {
    let mut lax = Some(Lenient::default());
    let mut doc = read_with(bytes, &mut lax)?;
    let lenient = lax.unwrap_or_default();
    doc.lossy = lenient != Lenient::default();
    Ok((doc, lenient))
}

fn read_with(bytes: &[u8], lax: &mut Option<Lenient>) -> Result<Document> {
    if bytes.len() > MAX_BYTES {
        return Err(bad("input exceeds 16 MiB"));
    }
    let input = std::str::from_utf8(bytes).map_err(|_| bad("expected UTF-8"))?;
    let nodes_limit = if lax.is_some() { MAX_LENIENT_NODES } else { MAX_NODES };
    // roxmltree reserves a node for each `<` and an attribute for each `=` in the input before it
    // applies `nodes_limit`, so a small file of those bytes (in a comment or an attribute value)
    // could ask for over a gigabyte. Each element has at most two `<`, and no OSM file averages
    // under eight bytes an attribute.
    let (mut tags, mut equals) = (0usize, 0usize);
    for b in input.bytes() {
        tags += usize::from(b == b'<');
        equals += usize::from(b == b'=');
    }
    if tags > 2 * nodes_limit as usize || equals > MAX_BYTES / 8 {
        return Err(bad("more markup than an OSM snapshot of this size holds"));
    }
    let tree =
        roxmltree::Document::parse_with_options(input, roxmltree::ParsingOptions { nodes_limit, ..Default::default() }).map_err(bad)?;
    for n in tree.descendants() {
        let text = n.is_text() && n.text().is_some_and(|s| !s.trim().is_empty());
        if n.tag_name().namespace().is_some() || n.attributes().any(|a| a.namespace().is_some()) {
            return Err(bad("unsupported XML content or namespace"));
        }
        match lax {
            Some(l) if n.is_pi() => l.elements += 1,
            Some(l) if text && n.parent().is_some_and(|p| KEPT.contains(&p.tag_name().name())) => l.text += 1,
            None if n.is_pi() || text => return Err(bad("unsupported XML content or namespace")),
            _ => {}
        }
    }
    let root = tree.root_element();
    if !root.has_tag_name("osm") || root.attribute("version") != Some("0.6") {
        return Err(bad("expected <osm version='0.6'>"));
    }
    const HEADER: [&str; 9] = ["version", "generator", "upload", "download", "locked", "copyright", "attribution", "license", "origin"];
    check(root, &HEADER, false, lax)?;
    let header = root.attributes().filter(|a| HEADER.contains(&a.name())).map(|a| (a.name().to_owned(), a.value().to_owned())).collect();
    let mut snapshot = Snapshot::default();
    let mut bounds = vec![];
    for n in root.children().filter(Node::is_element) {
        if n.has_tag_name("bounds") {
            check(n, &["minlat", "minlon", "maxlat", "maxlon", "origin"], true, lax)?;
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
        } else if let Some(l) = lax.as_mut().filter(|_| !["node", "way", "relation"].contains(&n.tag_name().name())) {
            l.elements += 1;
        } else {
            snapshot.insert(read_object(n, lax)?).map_err(|id| bad(format!("duplicate {id:?}")))?;
        }
    }
    Ok(Document { snapshot, header, bounds, lossy: false })
}

fn decimal(v: i64) -> String {
    let mag = v.unsigned_abs();
    format!("{}{}.{:07}", if v < 0 { "-" } else { "" }, mag / 10_000_000, mag % 10_000_000)
}

pub(super) fn attr(out: &mut String, key: &str, value: &str) -> Result<()> {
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

pub(super) fn identity(id: ObjectId) -> (&'static str, i64) {
    match id {
        ObjectId::Node(NodeId(i)) => ("node", i),
        ObjectId::Way(i) => ("way", i),
        ObjectId::Relation(i) => ("relation", i),
    }
}

/// Serialize to memory only. Never opens or replaces a source file.
/// Compact output avoids consuming the parser's node budget with indentation.
pub fn write(doc: &Document) -> Result<Vec<u8>> {
    if doc.lossy {
        return Err(bad("a lenient read left out or rounded content, so the document is not written"));
    }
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
        write_object(&mut out, obj, true)?;
    }
    out.push_str("</osm>");
    if out.len() > MAX_BYTES {
        return Err(bad("output exceeds 16 MiB"));
    }
    Ok(out.into_bytes())
}

pub(super) fn write_object(out: &mut String, obj: &Object, snapshot: bool) -> Result<()> {
    let (kind, id) = identity(obj.id());
    out.push('<');
    out.push_str(kind);
    attr(out, "id", &id.to_string())?;
    let m = &obj.metadata;
    if snapshot && let Some(action) = m.action {
        attr(
            out,
            "action",
            match action {
                Action::Create => "create",
                Action::Modify => "modify",
                Action::Delete => "delete",
            },
        )?;
    }
    if !snapshot && id < 0 {
        attr(out, "version", "0")?;
    } else if let Some(v) = m.version {
        attr(out, "version", &v.to_string())?;
    }
    if snapshot {
        if let Some(v) = m.changeset {
            attr(out, "changeset", &v.to_string())?;
        }
        if let Some(v) = m.uid {
            attr(out, "uid", &v.to_string())?;
        }
        if let Some(v) = m.visible {
            attr(out, "visible", &v.to_string())?;
        }
        if let Some(v) = &m.user {
            attr(out, "user", v)?;
        }
        if let Some(v) = &m.timestamp {
            attr(out, "timestamp", v)?;
        }
    }
    if let Element::Node { position: Some(p), .. } = &obj.element {
        attr(out, "lat", &decimal(p.lat_e7))?;
        attr(out, "lon", &decimal(p.lon_e7))?;
    }
    out.push('>');
    match &obj.element {
        Element::Node { .. } => {}
        Element::Way { nodes, .. } => {
            for node in nodes {
                out.push_str("<nd");
                attr(out, "ref", &node.0.to_string())?;
                out.push_str("/>");
            }
        }
        Element::Relation { members, .. } => {
            for member in members {
                let (ty, target) = identity(member.target);
                out.push_str("<member");
                attr(out, "type", ty)?;
                attr(out, "ref", &target.to_string())?;
                if let Some(role) = &member.role {
                    attr(out, "role", role)?;
                }
                out.push_str("/>");
            }
        }
    }
    for (key, value) in &obj.tags {
        out.push_str("<tag");
        attr(out, "k", key)?;
        attr(out, "v", value)?;
        out.push_str("/>");
    }
    out.push_str("</");
    out.push_str(kind);
    out.push('>');
    if out.len() > MAX_BYTES {
        return Err(bad("output exceeds 16 MiB"));
    }
    Ok(())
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
    fn lenient_reads_what_josm_and_overpass_write() -> Result<()> {
        // JOSM: up to eleven decimals, and a changeset element. Overpass: note, meta, `out center`
        // and `out geom` additions.
        let input = br#"<?xml version="1.0"?><?style x?><osm version="0.6" generator="Overpass API" future="1">
          <note>The data included in this document is from www.openstreetmap.org.</note>
          <meta osm_base="2026-12-15T00:00:00Z"/>
          <changeset id="1" open="false"/>
          <node id="-1" action="modify" lat="50.84780125" lon="-4.35030984999" extra="1"/>
          <node id="2" lat="1.5" lon="-0.00000005">stray</node>
          <way id="1"><center lat="50.1" lon="4.1"/><nd ref="-1" lat="50.8" lon="4.3"/><nd ref="2"/></way>
          <relation id="1"><member type="way" ref="1" role="x"><nd lat="1" lon="2"/></member></relation>
        </osm>"#;
        assert!(read(input).is_err());
        let (doc, lenient) = read_lenient(input)?;
        assert_eq!(lenient, Lenient { rounded: 3, elements: 6, attributes: 4, text: 1 });
        assert!(doc.lossy() && write(&doc).is_err());
        assert!(!doc.header().contains_key("future"));
        let position = |id| match doc.snapshot.get(ObjectId::Node(NodeId(id))).map(|o| &o.element) {
            Some(Element::Node { position, .. }) => *position,
            _ => None,
        };
        assert_eq!(position(-1), Some(Position { lat_e7: 508478013, lon_e7: -43503098 }));
        assert_eq!(position(2), Some(Position { lat_e7: 15000000, lon_e7: -1 }));
        let way = doc.snapshot.get(ObjectId::Way(1)).ok_or_else(|| bad("missing way"))?;
        assert_eq!(way.element, Element::Way { id: 1, nodes: vec![NodeId(-1), NodeId(2)] });
        // A file the strict reader takes reads the same, with nothing counted, and can be written.
        let clean = include_bytes!("partial.osm");
        let (doc, lenient) = read_lenient(clean)?;
        assert_eq!((lenient, &doc), (Lenient::default(), &read(clean)?));
        write(&doc)?;
        // Still refused: what can't be read as OSM at all.
        for body in
            ["<node id='1'/><node id='1'/>", "<node id='2' lat='0'/>", "<node id='1' lat='x' lon='0'/>", "<way id='1' action='unknown'/>"]
        {
            assert!(read_lenient(format!("<osm version='0.6'>{body}</osm>").as_bytes()).is_err(), "{body}");
        }
        assert!(read_lenient(b"<!DOCTYPE osm [<!ENTITY x 'test'>]><osm version='0.6'/>").is_err());
        Ok(())
    }

    #[test]
    fn limits_and_numeric_edges() -> Result<()> {
        assert!(read(&vec![b' '; MAX_BYTES + 1]).is_err());
        // Bytes the parser would reserve memory for without their being nodes or attributes.
        for flood in [
            format!("<osm version='0.6' generator='{}'/>", "=".repeat(MAX_BYTES / 2)),
            format!("<osm version='0.6'><!--{}--></osm>", "<".repeat(MAX_BYTES / 2)),
        ] {
            assert!(read(flood.as_bytes()).is_err_and(|e| e.to_string().contains("more markup")));
            assert!(read_lenient(flood.as_bytes()).is_err_and(|e| e.to_string().contains("more markup")));
        }
        for v in [i64::MIN, -1, 0, 1, i64::MAX] {
            assert_eq!(fixed(&decimal(v), &mut None)?, v);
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
