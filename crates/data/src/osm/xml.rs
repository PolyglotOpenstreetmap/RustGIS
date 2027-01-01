//! Local OSM 0.6 XML snapshots, including JOSM edit markers.
//! See <https://wiki.openstreetmap.org/wiki/OSM_XML>. No GIS feature conversion.
//! Reject unsupported structure before saving could discard it.

use super::model::{Action, Element, Member, Metadata, NodeId, Object, ObjectId, Position, Snapshot, Text, Timestamp};
use super::spatial::{Area, Whereabouts};
use crate::{DataError, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, Write};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};

/// Maximum size of an inspection copy ([`read_lenient`]), an API response and a change file, in
/// bytes.
pub const MAX_BYTES: usize = 16 * 1024 * 1024;
/// Maximum size of a working copy read or written, in bytes: a city extract. The file is read as
/// a stream, so memory follows the objects kept, which have at most this much text.
pub const MAX_COPY_BYTES: usize = 1024 * 1024 * 1024;
/// Most objects an area read out of a larger file keeps ([`read_area`]): about what a file of
/// [`MAX_COPY_BYTES`] holds.
pub const MAX_AREA_OBJECTS: usize = 6_000_000;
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

#[derive(Debug, Eq)]
pub struct Document {
    pub snapshot: Snapshot,
    // Preserve root policies such as upload='never' and download='never'.
    header: BTreeMap<String, String>,
    bounds: Vec<Bounds>,
    // A lenient read that changed or left something out. Writing would make the loss permanent.
    lossy: bool,
    // Coordinates a working copy's read rounded to seven decimals. Not part of what it holds.
    rounded: usize,
}

impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        (&self.snapshot, &self.header, &self.bounds, self.lossy) == (&other.snapshot, &other.header, &other.bounds, other.lossy)
    }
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
    /// Coordinates [`read_from`] or [`read_area`] found with more than seven decimal places and
    /// rounded half away from zero to the seven OSM stores, as JOSM writes up to eleven.
    pub fn rounded(&self) -> usize {
        self.rounded
    }
}

fn bad(message: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("OSM XML: {message}"))
}

fn parse<T: FromStr>(s: &str, key: &str) -> Result<T> {
    s.parse().map_err(|_| bad(format!("invalid {key}")))
}

fn missing(key: &str, element: &str) -> DataError {
    bad(format!("missing {key} on <{element}>"))
}

fn foreign() -> DataError {
    bad("unsupported XML content or namespace")
}

// `lax` is `None` for a strict read, which refuses what a lenient read counts there.
fn extra(count: impl FnOnce(&mut Lenient), lax: &mut Option<Lenient>, refusal: impl FnOnce() -> DataError) -> Result<()> {
    match lax {
        Some(l) => count(l),
        None => return Err(refusal()),
    }
    Ok(())
}

/// Each attribute of an element with its value as the document means it (references resolved,
/// white space normalized). Prefix declarations are not attributes; a default namespace, a
/// prefixed attribute and a character OSM XML can't hold ([`attr`] refuses to write it) are refused.
fn attributes<'a>(e: &'a BytesStart<'_>, mut each: impl FnMut(&'a str, Cow<'a, str>) -> Result<()>) -> Result<()> {
    for a in e.attributes() {
        let a = a.map_err(bad)?;
        let key = a.key.0;
        if key == "xmlns" {
            if !a.value.trim().is_empty() {
                return Err(foreign());
            }
            continue;
        }
        if key.starts_with("xmlns:") {
            continue;
        }
        if key.contains(':') {
            return Err(foreign());
        }
        let value = a.normalized_value(XmlVersion::Implicit1_0).map_err(bad)?;
        if !super::tags::valid_text(&value) {
            return Err(bad("invalid XML character"));
        }
        each(key, value)?;
    }
    Ok(())
}

// Avoid float rounding. A strict read rejects extra significant digits; a lenient read, and a
// working copy's (which counts in `round`), rounds them half away from zero, as JOSM writes up
// to eleven decimals, and counts the coordinate.
fn fixed(s: &str, lax: &mut Option<Lenient>, round: &mut Option<usize>) -> Result<i64> {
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
    match (lax, round) {
        (Some(l), _) => l.rounded += 1,
        (None, Some(n)) => *n += 1,
        (None, None) => return Err(precision()),
    }
    if extra.as_bytes().first().is_some_and(|b| *b >= b'5') {
        return value.checked_add(if negative { -1 } else { 1 }).ok_or_else(precision);
    }
    Ok(value)
}

/// What an open element is to the reader.
#[derive(Clone, Copy, PartialEq)]
enum Frame {
    Root,
    Bounds,
    Object,
    /// A tag, way node or member: nothing nests in it.
    Leaf,
    /// Left out by a lenient read, with all it holds.
    Skipped,
}

const HEADER: [&str; 9] = ["version", "generator", "upload", "download", "locked", "copyright", "attribution", "license", "origin"];

/// The document as it is read, one element at a time.
struct Parser<'l> {
    lax: &'l mut Option<Lenient>,
    /// The coordinates rounded in the objects kept, when a strict read may round them.
    round: Option<usize>,
    /// `round` before the open object, which may not be kept.
    mark: Option<usize>,
    /// The open elements, and whether each one's name is one of [`KEPT`].
    open: Vec<(Frame, bool)>,
    /// Whether the root element has been seen: a document has one.
    rooted: bool,
    /// Whether the text being read has been counted: text is counted once up to the next element,
    /// comment or processing instruction, however many pieces it arrives in.
    counted: bool,
    object: Option<Object>,
    /// Every object read, in file order: the snapshot is built of them all at once.
    objects: Vec<Object>,
    /// The users' names seen so far, so objects by one user share one copy of the name.
    names: HashSet<Text>,
    /// Asked of each object read, when only some are wanted: whether to keep it.
    keep: Option<&'l mut (dyn FnMut(&Object) -> Result<bool> + 'l)>,
    /// Whether the bounds are kept. An area claims none: the file's are only checked.
    bounded: bool,
    header: BTreeMap<String, String>,
    bounds: Vec<Bounds>,
}

impl Parser<'_> {
    fn start(&mut self, e: &BytesStart<'_>) -> Result<()> {
        self.counted = false;
        let name = e.name().0;
        if name.contains(':') {
            return Err(foreign());
        }
        let frame = match self.open.last().map(|o| o.0) {
            None => {
                if std::mem::replace(&mut self.rooted, true) {
                    return Err(bad("expected one root element"));
                }
                self.root(name, e)?;
                Frame::Root
            }
            Some(Frame::Root) => match name {
                "bounds" => {
                    self.bound(e)?;
                    Frame::Bounds
                }
                "node" | "way" | "relation" => {
                    self.mark = self.round;
                    self.object = Some(object(name, e, self.lax, &mut self.round)?);
                    Frame::Object
                }
                _ => self.skip(e, || bad("expected node, way, relation or bounds"))?,
            },
            Some(Frame::Object) => self.child(name, e)?,
            Some(Frame::Bounds | Frame::Leaf) => self.skip(e, || bad("unexpected nested element"))?,
            // Counted with the element that holds it; still checked for what no read takes.
            Some(Frame::Skipped) => {
                attributes(e, |_, _| Ok(()))?;
                Frame::Skipped
            }
        };
        self.open.push((frame, KEPT.contains(&name)));
        Ok(())
    }

    fn end(&mut self) -> Result<()> {
        self.counted = false;
        if let Some((Frame::Object, _)) = self.open.pop()
            && let Some(mut object) = self.object.take()
        {
            let wanted = match &mut self.keep {
                Some(keep) => keep(&object)?,
                None => true,
            };
            if wanted {
                // Only a user of an object kept is remembered: a file of any size names millions.
                if let Some(user) = object.metadata.user.take() {
                    let shared = match self.names.get(&*user) {
                        Some(name) => name.clone(),
                        None => {
                            self.names.insert(user.clone());
                            user
                        }
                    };
                    object.metadata.user = Some(shared);
                }
                self.objects.push(object);
            } else {
                self.round = self.mark;
            }
        }
        Ok(())
    }

    /// An element a lenient read leaves out, counted once with what it holds.
    fn skip(&mut self, e: &BytesStart<'_>, refusal: impl FnOnce() -> DataError) -> Result<Frame> {
        attributes(e, |_, _| Ok(()))?;
        extra(|l| l.elements += 1, self.lax, refusal)?;
        Ok(Frame::Skipped)
    }

    /// Text, a character data section or a reference: `blank` is white space only.
    fn text(&mut self, blank: bool) -> Result<()> {
        if blank {
            return Ok(());
        }
        match (self.open.last(), &mut *self.lax) {
            (Some((_, kept)), Some(l)) => {
                if *kept && !std::mem::replace(&mut self.counted, true) {
                    l.text += 1;
                }
                Ok(())
            }
            _ => Err(foreign()),
        }
    }

    fn root(&mut self, name: &str, e: &BytesStart<'_>) -> Result<()> {
        if name != "osm" {
            return Err(bad("expected <osm version='0.6'>"));
        }
        let (header, lax) = (&mut self.header, &mut *self.lax);
        attributes(e, |key, value| {
            if HEADER.contains(&key) {
                header.insert(key.to_owned(), value.into_owned());
                return Ok(());
            }
            extra(|l| l.attributes += 1, lax, || bad(format!("unsupported {key} on <osm>")))
        })?;
        if self.header.get("version").map(String::as_str) != Some("0.6") {
            return Err(bad("expected <osm version='0.6'>"));
        }
        Ok(())
    }

    fn bound(&mut self, e: &BytesStart<'_>) -> Result<()> {
        let mut sides: [Option<String>; 4] = Default::default();
        let mut origin = None;
        let lax = &mut *self.lax;
        attributes(e, |key, value| {
            let Some(side) = ["minlat", "minlon", "maxlat", "maxlon"].iter().position(|k| *k == key) else {
                if key == "origin" {
                    origin = Some(value.into_owned());
                    return Ok(());
                }
                return extra(|l| l.attributes += 1, lax, || bad(format!("unsupported {key} on <bounds>")));
            };
            if !parse::<f64>(&value, key)?.is_finite() {
                return Err(bad("non-finite bounds"));
            }
            sides[side] = Some(value.into_owned());
            Ok(())
        })?;
        let [minlat, minlon, maxlat, maxlon] = sides;
        let bounds = Bounds {
            minlat: minlat.ok_or_else(|| missing("minlat", "bounds"))?,
            minlon: minlon.ok_or_else(|| missing("minlon", "bounds"))?,
            maxlat: maxlat.ok_or_else(|| missing("maxlat", "bounds"))?,
            maxlon: maxlon.ok_or_else(|| missing("maxlon", "bounds"))?,
            origin,
        };
        if self.bounded {
            self.bounds.push(bounds);
        }
        Ok(())
    }

    /// A tag, way node or member of the object being read; anything else is left out or refused.
    fn child(&mut self, name: &str, e: &BytesStart<'_>) -> Result<Frame> {
        let Some(object) = &mut self.object else { return Err(bad("unexpected nested element")) };
        let lax = &mut *self.lax;
        let unknown =
            |key: &str, lax: &mut Option<Lenient>| extra(|l| l.attributes += 1, lax, || bad(format!("unsupported {key} on <{name}>")));
        match (name, &mut object.element) {
            ("tag", _) => {
                let (mut k, mut v) = (None, None);
                attributes(e, |key, value| {
                    match key {
                        "k" => k = Some(value.into_owned()),
                        "v" => v = Some(value.into_owned()),
                        _ => unknown(key, lax)?,
                    }
                    Ok(())
                })?;
                object.tags.push((k.ok_or_else(|| missing("k", name))?, v.ok_or_else(|| missing("v", name))?));
            }
            ("nd", Element::Way { nodes, .. }) => {
                let mut target = None;
                attributes(e, |key, value| {
                    match key {
                        "ref" => target = Some(parse(&value, "ref")?),
                        _ => unknown(key, lax)?,
                    }
                    Ok(())
                })?;
                nodes.push(NodeId(target.ok_or_else(|| missing("ref", name))?));
            }
            ("member", Element::Relation { members, .. }) => {
                let (mut kind, mut target, mut role) = (None, None, None);
                attributes(e, |key, value| {
                    match key {
                        "type" => kind = Some(value.into_owned()),
                        "ref" => target = Some(parse::<i64>(&value, "ref")?),
                        "role" => role = Some(value.into_owned()),
                        _ => unknown(key, lax)?,
                    }
                    Ok(())
                })?;
                let target = target.ok_or_else(|| missing("ref", name))?;
                let target = match kind.ok_or_else(|| missing("type", name))?.as_str() {
                    "node" => ObjectId::Node(NodeId(target)),
                    "way" => ObjectId::Way(target),
                    "relation" => ObjectId::Relation(target),
                    _ => return Err(bad("unknown member type")),
                };
                members.push(Member { target, role });
            }
            _ => {
                let id = identity(object.id()).1;
                return self.skip(e, || bad(format!("unexpected <{name}> on object {id}")));
            }
        }
        Ok(Frame::Leaf)
    }
}

/// A node, way or relation as its opening tag gives it; its children follow.
fn object(name: &str, e: &BytesStart<'_>, lax: &mut Option<Lenient>, round: &mut Option<usize>) -> Result<Object> {
    let node = name == "node";
    let (mut id, mut lon, mut lat) = (None, None, None);
    let mut metadata = Metadata::default();
    attributes(e, |key, value| {
        match key {
            "id" => id = Some(parse::<i64>(&value, "id")?),
            "action" => {
                metadata.action = Some(match &*value {
                    "create" => Action::Create,
                    "modify" => Action::Modify,
                    "delete" => Action::Delete,
                    _ => return Err(bad("unknown edit action")),
                })
            }
            "version" => metadata.version = Some(parse(&value, key)?),
            "changeset" => metadata.changeset = Some(parse(&value, key)?),
            "uid" => metadata.uid = Some(parse(&value, key)?),
            "visible" => metadata.visible = Some(parse(&value, key)?),
            "timestamp" => metadata.timestamp = Some(Timestamp::new(&value)),
            "user" => metadata.user = Some(Text::from(&*value)),
            "lon" if node => lon = Some(value),
            "lat" if node => lat = Some(value),
            _ => extra(|l| l.attributes += 1, lax, || bad(format!("unsupported {key} on <{name}>")))?,
        }
        Ok(())
    })?;
    let id = id.ok_or_else(|| missing("id", name))?;
    let element = match name {
        "way" => Element::Way { id, nodes: vec![] },
        "relation" => Element::Relation { id, members: vec![] },
        _ => {
            let position = match (lon, lat) {
                (None, None) => None,
                (Some(x), Some(y)) => Some(Position { lon_e7: fixed(&x, lax, round)?, lat_e7: fixed(&y, lax, round)? }),
                _ => return Err(bad("node needs both coordinates or neither")),
            };
            Element::Node { id: NodeId(id), position }
        }
    };
    Ok(Object { element, tags: vec![], metadata })
}

/// Parse one UTF-8 snapshot held in memory, up to [`MAX_COPY_BYTES`]. A failure returns no
/// partial document.
pub fn read(bytes: &[u8]) -> Result<Document> {
    read_with(bytes, MAX_COPY_BYTES, &mut None, None, false)
}

/// [`read`] that setting `cancel` stops with an error.
pub fn read_while(bytes: &[u8], cancel: &AtomicBool) -> Result<Document> {
    read_with(bytes, MAX_COPY_BYTES, &mut None, Some(cancel), false)
}

/// Whether `input` is `doc` as [`write_to`] writes it: each object is compared as it is read, so
/// no second document is held. Setting `cancel` stops it with an error.
pub fn matches(input: impl BufRead, doc: &Document, cancel: &AtomicBool) -> Result<bool> {
    let (mut expected, mut same) = (doc.snapshot.objects(), true);
    let mut compare = |o: &Object| {
        same &= expected.next() == Some(o);
        Ok(false)
    };
    let (_, header, bounds, _) = scan(input, MAX_COPY_BYTES as u64, &mut None, Some(cancel), Some(&mut compare), true, false)?;
    Ok(same && expected.next().is_none() && header == doc.header && bounds == doc.bounds)
}

/// Parse a snapshot as it is read from `input`, up to [`MAX_COPY_BYTES`], without holding its
/// text: a file is a working copy's source. Setting `cancel` stops the read with an error.
/// Coordinates past seven decimals are rounded and counted ([`Document::rounded`]): JOSM writes
/// them, the server stores seven, and the document is whole and can be written.
pub fn read_from(input: impl BufRead, cancel: &AtomicBool) -> Result<Document> {
    read_with(input, MAX_COPY_BYTES, &mut None, Some(cancel), true)
}

/// What a snapshot holds of an object, its place in the maps and indexes included, as measured
/// on files of a million nodes, 300,000 small ways and a million members: 340 bytes for a node,
/// 730 for a way with two nodes and a tag, 170 for a member.
fn held(o: &Object) -> usize {
    const OBJECT: usize = 400;
    const REFERENCE: usize = 170;
    let text = |s: &String| size_of::<String>() + crate::memory::allocation_block(s.len());
    let references = match &o.element {
        Element::Node { .. } => 0,
        Element::Way { nodes, .. } => nodes.len() * REFERENCE,
        Element::Relation { members, .. } => members.iter().map(|m| REFERENCE + m.role.as_ref().map_or(0, String::len)).sum(),
    };
    OBJECT + references + o.tags.iter().map(|(k, v)| text(k) + text(v)).sum::<usize>()
}

/// The objects of a file as it is read, for work that looks at them and writes nothing: lenient as
/// [`read_lenient`], up to [`MAX_COPY_BYTES`]. A file whose objects would take more memory than a
/// job may plan for ([`crate::memory::planned`], at least 256 MiB) is refused before they do.
/// Setting `cancel` stops the read with an error, and so does Cancel of the run it is part of.
pub fn read_objects_from(input: impl BufRead, cancel: &AtomicBool) -> Result<(Snapshot, Lenient)> {
    read_objects_within(input, cancel, crate::memory::planned(256 << 20, usize::MAX, 1))
}

fn read_objects_within(input: impl BufRead, cancel: &AtomicBool, budget: usize) -> Result<(Snapshot, Lenient)> {
    let mut left = budget;
    let mut keep = |o: &Object| {
        left = left.checked_sub(held(o)).ok_or_else(|| {
            DataError::Format(format!(
                "OSM XML: its objects take more than the {} MiB of memory there is for them now; use a smaller extract, or close other programs",
                budget >> 20
            ))
        })?;
        Ok(true)
    };
    let mut lax = Some(Lenient::default());
    // Every object is looked at when it is whole, so the input bounds what a single one can take.
    let limit = MAX_COPY_BYTES.min(budget);
    let (objects, ..) = scan(input, limit as u64, &mut lax, Some(cancel), Some(&mut keep), false, false)?;
    Ok((assembled(objects, Some(cancel))?, lax.unwrap_or_default()))
}

/// The snapshot of the objects read. It looks at Cancel between its steps.
fn assembled(objects: Vec<Object>, cancel: Option<&AtomicBool>) -> Result<Snapshot> {
    let go = || !cancel.is_some_and(|c| c.load(Ordering::Relaxed)) && crate::progress::check().is_ok();
    Snapshot::from_objects_while(objects, &go).map_err(|id| bad(format!("duplicate {id:?}")))?.ok_or_else(|| bad("cancelled"))
}

/// Parse a snapshot for inspection, up to [`MAX_BYTES`], keeping what [`read`] keeps and counting
/// the rest instead of refusing it: coordinates past seven decimals are rounded (JOSM), and
/// unknown elements, attributes and text are left out (Overpass `<note>` and `<meta>`, JOSM
/// `<changeset>`).
/// Still refused: a DTD, namespaces, duplicate identities, unreadable numbers and a node with
/// one coordinate. [`write`] refuses the document when any count is not zero.
pub fn read_lenient(bytes: &[u8]) -> Result<(Document, Lenient)> {
    let mut lax = Some(Lenient::default());
    let mut doc = read_with(bytes, MAX_BYTES, &mut lax, None, false)?;
    let lenient = lax.unwrap_or_default();
    doc.lossy = lenient != Lenient::default();
    Ok((doc, lenient))
}

fn read_with(input: impl BufRead, limit: usize, lax: &mut Option<Lenient>, cancel: Option<&AtomicBool>, round: bool) -> Result<Document> {
    let (objects, header, bounds, rounded) = scan(input, limit as u64, lax, cancel, None, true, round)?;
    Ok(Document { snapshot: assembled(objects, cancel)?, header, bounds, lossy: false, rounded })
}

/// Whether a node at `position` is in `area`, edges included.
fn inside(position: Option<Position>, area: &Area) -> bool {
    position.is_some_and(|p| {
        (i64::from(area.west)..=i64::from(area.east)).contains(&p.lon_e7)
            && (i64::from(area.south)..=i64::from(area.north)).contains(&p.lat_e7)
    })
}

/// What an area read keeps, asked of each object in file order: on a first pass the nodes in the
/// area, the ways through any of them and the relations with any of those as a member; on a
/// second pass the nodes of those ways that lie outside the area.
pub(super) struct Selection {
    area: Area,
    nodes: HashSet<i64>,
    ways: HashSet<i64>,
    relations: HashSet<i64>,
    /// Nodes of the ways kept that lie outside the area.
    missing: HashSet<i64>,
    /// Those of them that the second pass has found.
    fetched: HashSet<i64>,
    kept: usize,
    /// Bytes of tags and roles in the objects kept, with what each costs to hold.
    text: usize,
    /// 0 while nodes are read, 1 for ways, 2 for relations: a way is judged by nodes already seen.
    reached: u8,
    /// The reader's own error for a file or an area it refuses.
    refuse: fn(String) -> DataError,
}

impl Selection {
    pub(super) fn new(area: Area, refuse: fn(String) -> DataError) -> Self {
        Self {
            area,
            nodes: HashSet::new(),
            ways: HashSet::new(),
            relations: HashSet::new(),
            missing: HashSet::new(),
            fetched: HashSet::new(),
            kept: 0,
            text: 0,
            reached: 0,
            refuse,
        }
    }

    fn count(&mut self, keep: bool) -> Result<bool> {
        self.kept += usize::from(keep);
        if self.kept > MAX_AREA_OBJECTS {
            return Err((self.refuse)(format!("the area holds more than {MAX_AREA_OBJECTS} objects; choose a smaller one")));
        }
        Ok(keep)
    }

    /// Counts `bytes` of a tag or a role about to be kept, before it is copied: the objects kept
    /// hold at most [`MAX_COPY_BYTES`] of them, as a working copy read whole does.
    pub(super) fn hold(&mut self, bytes: usize) -> Result<()> {
        /// What a tag or a role costs beside its text.
        const ENTRY: usize = 48;
        self.text = self.text.saturating_add(bytes).saturating_add(ENTRY);
        if self.text > MAX_COPY_BYTES {
            return Err((self.refuse)(format!(
                "the area holds more than {} MiB of tags and roles; choose a smaller one",
                MAX_COPY_BYTES >> 20
            )));
        }
        Ok(())
    }

    /// [`Self::hold`] for an object already built, which is kept.
    fn hold_all(&mut self, o: &Object) -> Result<()> {
        for (k, v) in &o.tags {
            self.hold(k.len() + v.len())?;
        }
        if let Element::Relation { members, .. } = &o.element {
            for m in members {
                self.hold(m.role.as_ref().map_or(0, String::len))?;
            }
        }
        Ok(())
    }

    fn reach(&mut self, rank: u8) -> Result<()> {
        if rank < self.reached {
            return Err((self.refuse)("an area can be read only from a file that lists nodes, then ways, then relations".into()));
        }
        self.reached = rank;
        Ok(())
    }

    /// Refuses an object that is kept and comes again: the file is a history, and the one kept is not
    /// its last version.
    fn once(&self, again: bool, id: ObjectId) -> Result<()> {
        if !again {
            return Ok(());
        }
        let (kind, id) = identity(id);
        Err((self.refuse)(format!(
            "{kind} {id} is in the file more than once, as in a history file; only a file with the current data can be edited"
        )))
    }

    /// First pass: whether to keep the node `id`, which is inside the area.
    pub(super) fn node(&mut self, id: i64, position: Option<Position>) -> Result<bool> {
        self.reach(0)?;
        self.once(self.nodes.contains(&id), ObjectId::Node(NodeId(id)))?;
        let keep = inside(position, &self.area) && self.nodes.insert(id);
        self.count(keep)
    }

    /// First pass: whether to keep the way `id` through `nodes`, any of which was kept.
    pub(super) fn way(&mut self, id: i64, nodes: impl Iterator<Item = i64> + Clone) -> Result<bool> {
        self.reach(1)?;
        self.once(self.ways.contains(&id), ObjectId::Way(id))?;
        let keep = nodes.clone().any(|n| self.nodes.contains(&n));
        if keep {
            self.ways.insert(id);
            let kept = &self.nodes;
            self.missing.extend(nodes.filter(|n| !kept.contains(n)));
        }
        self.count(keep)
    }

    /// First pass: whether to keep the relation `id`, any of whose `members` was kept.
    pub(super) fn relation(&mut self, id: i64, mut members: impl Iterator<Item = ObjectId>) -> Result<bool> {
        self.reach(2)?;
        self.once(self.relations.contains(&id), ObjectId::Relation(id))?;
        let keep = members.any(|m| match m {
            ObjectId::Node(n) => self.nodes.contains(&n.0),
            ObjectId::Way(w) => self.ways.contains(&w),
            ObjectId::Relation(r) => self.relations.contains(&r),
        });
        if keep {
            self.relations.insert(id);
        }
        self.count(keep)
    }

    /// First pass, for an object already built.
    pub(super) fn first(&mut self, o: &Object) -> Result<bool> {
        let keep = match &o.element {
            Element::Node { id, position } => self.node(id.0, *position),
            Element::Way { id, nodes } => self.way(*id, nodes.iter().map(|n| n.0)),
            Element::Relation { id, members } => self.relation(*id, members.iter().map(|m| m.target)),
        }?;
        if keep {
            self.hold_all(o)?;
        }
        Ok(keep)
    }

    /// Second pass, for an object already built.
    fn second(&mut self, o: &Object) -> Result<bool> {
        let Element::Node { id, .. } = o.element else { return Ok(false) };
        let keep = self.fetched(id.0)?;
        if keep {
            self.hold_all(o)?;
        }
        Ok(keep)
    }

    /// Whether the ways kept have nodes outside the area, which a second pass fetches.
    pub(super) fn incomplete(&self) -> bool {
        !self.missing.is_empty()
    }

    /// Second pass: whether the node `id` is one a kept way goes through outside the area.
    pub(super) fn fetched(&mut self, id: i64) -> Result<bool> {
        self.once(self.fetched.contains(&id), ObjectId::Node(NodeId(id)))?;
        let keep = self.missing.remove(&id);
        if keep {
            self.fetched.insert(id);
        }
        self.count(keep)
    }

    /// The document of the `objects` kept: no bounds, since members were left out. Setting
    /// `cancel` stops it between the passes that build it, with the error `stopped` gives.
    pub(super) fn document(
        &self,
        objects: Vec<Object>,
        header: BTreeMap<String, String>,
        cancel: &AtomicBool,
        stopped: impl FnOnce() -> DataError,
    ) -> Result<Document> {
        let snapshot = Snapshot::from_objects_while(objects, &|| !cancel.load(Ordering::Relaxed))
            .map_err(|id| (self.refuse)(format!("duplicate {id:?}")))?
            .ok_or_else(stopped)?;
        Ok(Document { snapshot, header, bounds: vec![], lossy: false, rounded: 0 })
    }
}

/// Parse the part of a snapshot that lies in `area`, out of a file of any size: the nodes in it,
/// the ways through any of them with all their nodes, and the relations with any of those as a
/// member. `open` gives the file from its start, and is asked twice: a way's nodes outside the
/// area are fetched on a second pass. The file must list nodes, then ways, then relations, as
/// extracts do. Members left out stay unresolved references; the result claims no bounds.
/// Refused when the area holds more than [`MAX_AREA_OBJECTS`].
pub fn read_area<R: BufRead>(open: impl Fn() -> std::io::Result<R>, area: Area, cancel: &AtomicBool) -> Result<Document> {
    let mut selection = Selection::new(area, bad);
    let mut first = |o: &Object| selection.first(o);
    let (mut objects, header, _, mut rounded) = scan(open()?, u64::MAX - 1, &mut None, Some(cancel), Some(&mut first), false, true)?;
    if selection.incomplete() {
        let mut second = |o: &Object| selection.second(o);
        let (more, _, _, also) = scan(open()?, u64::MAX - 1, &mut None, Some(cancel), Some(&mut second), false, true)?;
        objects.extend(more);
        rounded += also;
    }
    let mut doc = selection.document(objects, header, cancel, || bad("cancelled"))?;
    doc.rounded = rounded;
    Ok(doc)
}

/// How much of a file [`whereabouts`] reads before it gives up.
const MAX_LOCATE_BYTES: u64 = 64 * 1024;

/// Where the data of an OSM XML file is, from its first 64 KiB at most: the union of the
/// `<bounds>` before its first object, and with none the first node that has a position (past
/// seven decimals rounded, as [`read_from`] rounds). `None` when that much of the file gives
/// neither. Only a read that fails is an error: what is not OSM XML is the reader's to refuse.
pub fn whereabouts(input: impl BufRead) -> Result<Option<Whereabouts>> {
    let mut reader = Reader::from_reader(input.take(MAX_LOCATE_BYTES));
    let mut buf = Vec::new();
    let mut extent: Option<[f64; 4]> = None;
    loop {
        buf.clear();
        let e = match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) => e,
            Ok(Event::Eof) => break,
            Ok(_) => continue,
            Err(quick_xml::Error::Io(e)) => return Err(DataError::Io(std::io::Error::new(e.kind(), e.to_string()))),
            // Cut off at the limit, or not XML at all.
            Err(_) => break,
        };
        match e.name().0 {
            "bounds" => {
                let mut sides = [None; 4];
                let read = attributes(&e, |key, value| {
                    if let Some(side) = ["minlon", "minlat", "maxlon", "maxlat"].iter().position(|k| *k == key) {
                        sides[side] = value.trim().parse::<f64>().ok().filter(|n| n.is_finite());
                    }
                    Ok(())
                });
                if let (Ok(()), [Some(west), Some(south), Some(east), Some(north)]) = (read, sides)
                    && west <= east
                    && south <= north
                {
                    let all = extent.get_or_insert([west, south, east, north]);
                    *all = [all[0].min(west), all[1].min(south), all[2].max(east), all[3].max(north)];
                }
            }
            "node" if extent.is_none() => {
                let (mut lat, mut lon) = (None, None);
                let mut rounded = Some(0);
                let read = attributes(&e, |key, value| {
                    match key {
                        "lat" => lat = Some(fixed(&value, &mut None, &mut rounded)?),
                        "lon" => lon = Some(fixed(&value, &mut None, &mut rounded)?),
                        _ => {}
                    }
                    Ok(())
                });
                match (read, lat, lon) {
                    (Ok(()), Some(lat_e7), Some(lon_e7)) => return Ok(Some(Whereabouts::Near(Position { lon_e7, lat_e7 }))),
                    // A node that is nowhere (a deleted one): the next may have a place.
                    (Ok(()), ..) => {}
                    (Err(_), ..) => break,
                }
            }
            "node" | "way" | "relation" => break,
            _ => {}
        }
    }
    Ok(extent.and_then(Area::from_degrees).map(Whereabouts::Extent))
}

type Scanned = (Vec<Object>, BTreeMap<String, String>, Vec<Bounds>, usize);

/// Reads up to `limit` bytes of `input`, keeping the objects `keep` asks for (all without one), and
/// its bounds with `bounded`.
fn scan<'a>(
    input: impl BufRead,
    limit: u64,
    lax: &'a mut Option<Lenient>,
    cancel: Option<&AtomicBool>,
    keep: Option<&'a mut (dyn FnMut(&Object) -> Result<bool> + 'a)>,
    bounded: bool,
    round: bool,
) -> Result<Scanned> {
    // One byte past the limit says the input is longer, without reading the rest of it.
    let mut reader = Reader::from_reader(input.take(limit + 1));
    reader.config_mut().check_comments = true;
    let mut parser = Parser {
        lax,
        round: round.then_some(0),
        mark: None,
        open: vec![],
        rooted: false,
        counted: false,
        object: None,
        objects: vec![],
        names: HashSet::new(),
        keep,
        bounded,
        header: BTreeMap::new(),
        bounds: vec![],
    };
    let mut buf = Vec::new();
    // Checked at once and then every few thousand events, so a small read asked to stop does too.
    let mut events = 4095u32;
    let mut begun = false;
    let read = loop {
        buf.clear();
        events = events.wrapping_add(1);
        if events.is_multiple_of(4096) && cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err(bad("cancelled"));
        }
        let event = reader.read_event_into(&mut buf).map_err(bad);
        // An XML declaration opens a document or is not one: after other markup it is refused.
        let late = begun;
        begun |= !matches!(event, Ok(Event::Text(_)) | Err(_));
        let step = match event {
            Ok(Event::Eof) => break Ok(()),
            Ok(Event::Start(e)) => parser.start(&e),
            Ok(Event::Empty(e)) => parser.start(&e).and_then(|()| parser.end()),
            Ok(Event::End(_)) => parser.end(),
            Ok(Event::Text(t)) => parser.text(t.trim().is_empty()),
            Ok(Event::CData(t)) => parser.text(t.trim().is_empty()),
            Ok(Event::GeneralRef(r)) => match r.resolve_char_ref().map_err(bad) {
                Ok(Some(c)) => parser.text(c.is_whitespace()),
                Ok(None) if ["lt", "gt", "amp", "apos", "quot"].contains(&&*r) => parser.text(false),
                Ok(None) => Err(bad("unknown entity")),
                Err(e) => Err(e),
            },
            Ok(Event::Comment(_)) => {
                parser.counted = false;
                Ok(())
            }
            Ok(Event::PI(_)) => {
                parser.counted = false;
                extra(|l| l.elements += 1, parser.lax, foreign)
            }
            Ok(Event::Decl(_)) if late => Err(foreign()),
            Ok(Event::Decl(_)) => Ok(()),
            Ok(Event::DocType(_)) => Err(foreign()),
            Err(e) => Err(e),
        };
        if step.is_err() {
            break step;
        }
    };
    // A document cut off at the limit fails wherever the cut falls: the limit is the reason.
    if reader.into_inner().limit() == 0 {
        return Err(bad(format!("input exceeds {} MiB; an area of it can still be opened", limit >> 20)));
    }
    read?;
    if !parser.open.is_empty() || !parser.rooted {
        return Err(bad("expected <osm version='0.6'>"));
    }
    Ok((parser.objects, parser.header, parser.bounds, parser.round.unwrap_or(0)))
}

fn decimal(v: i64) -> String {
    let mag = v.unsigned_abs();
    format!("{}{}.{:07}", if v < 0 { "-" } else { "" }, mag / 10_000_000, mag % 10_000_000)
}

/// Append a trusted attribute name and an escaped XML value.
pub fn attr(out: &mut String, key: &str, value: &str) -> Result<()> {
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
        if out.len() > MAX_COPY_BYTES {
            return Err(bad("output exceeds its size limit"));
        }
    }
    out.push('"');
    Ok(())
}

/// OSM element name and signed ID for XML and API paths.
pub fn identity(id: ObjectId) -> (&'static str, i64) {
    match id {
        ObjectId::Node(NodeId(i)) => ("node", i),
        ObjectId::Way(i) => ("way", i),
        ObjectId::Relation(i) => ("relation", i),
    }
}

/// Serialize to memory only. Never opens or replaces a source file.
pub fn write(doc: &Document) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_to(doc, &mut out, &AtomicBool::new(false))?;
    Ok(out)
}

/// What comes before the objects.
fn start(doc: &Document) -> Result<String> {
    let mut text = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><osm");
    for (key, value) in &doc.header {
        attr(&mut text, key, value)?;
    }
    text.push('>');
    for b in &doc.bounds {
        text.push_str("<bounds");
        for (k, v) in [("minlat", &b.minlat), ("minlon", &b.minlon), ("maxlat", &b.maxlat), ("maxlon", &b.maxlon)] {
            attr(&mut text, k, v)?;
        }
        if let Some(origin) = &b.origin {
            attr(&mut text, "origin", origin)?;
        }
        text.push_str("/>");
    }
    Ok(text)
}

/// What comes after them.
const END: &str = "</osm>";

/// How many bytes [`write_to`] writes besides the objects.
pub fn envelope(doc: &Document) -> Result<usize> {
    Ok(start(doc)?.len() + END.len())
}

/// Serialize into `out` an object at a time, up to [`MAX_COPY_BYTES`], as [`write`] does. Compact
/// output: no indentation. Setting `cancel` stops it with an error.
pub fn write_to(doc: &Document, out: &mut impl Write, cancel: &AtomicBool) -> Result<()> {
    if doc.lossy {
        return Err(bad("a lenient read left out or rounded content, so the document is not written"));
    }
    let mut written = 0usize;
    let mut flush = |text: &mut String| -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Err(bad("cancelled"));
        }
        written += text.len();
        if written > MAX_COPY_BYTES {
            return Err(bad(format!("output exceeds {} MiB", MAX_COPY_BYTES >> 20)));
        }
        out.write_all(text.as_bytes())?;
        text.clear();
        Ok(())
    };
    let mut text = start(doc)?;
    for obj in doc.snapshot.objects() {
        write_object(&mut text, obj, true)?;
        if text.len() >= 64 * 1024 {
            flush(&mut text)?;
        }
    }
    text.push_str(END);
    flush(&mut text)
}

/// Append an object with snapshot metadata or in OSMChange form.
pub fn write_object(out: &mut String, obj: &Object, snapshot: bool) -> Result<()> {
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
            attr(out, "timestamp", &v.to_string())?;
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
    if out.len() > MAX_COPY_BYTES {
        return Err(bad("output exceeds its size limit"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_written_is_compared_with_the_document() -> Result<()> {
        let doc = read(include_bytes!("partial.osm"))?;
        let go = AtomicBool::new(false);
        let text = String::from_utf8(write(&doc)?).map_err(bad)?;
        assert!(matches(text.as_bytes(), &doc, &go)?);
        let last = text.rfind("<relation").ok_or_else(|| bad("no relation"))?;
        for other in [
            text.replacen("upload=\"never\"", "upload=\"false\"", 1),
            text.replacen("minlat=\"", "minlat=\"0", 1),
            text.replacen(" lat=\"", " lat=\"1", 1),
            format!("{}</osm>", &text[..last]),
            text.replace("</osm>", "<node id=\"999\"/></osm>"),
        ] {
            assert!(other != text && !matches(other.as_bytes(), &doc, &go)?, "{other}");
        }
        go.store(true, Ordering::Relaxed);
        assert!(matches(text.as_bytes(), &doc, &go).is_err() && write_to(&doc, &mut Vec::new(), &go).is_err());
        assert!(read_while(text.as_bytes(), &go).is_err());
        Ok(())
    }

    #[test]
    fn partial_edit_round_trip() -> Result<()> {
        let input = include_bytes!("partial.osm");
        let doc = read(input)?;
        assert_eq!(doc.header()["upload"], "never");
        assert_eq!(doc.bounds().len(), 2);
        assert_eq!(doc.snapshot.objects().len(), 4);
        let mut objects = String::new();
        for object in doc.snapshot.objects() {
            write_object(&mut objects, object, true)?;
        }
        assert_eq!(envelope(&doc)? + objects.len(), write(&doc)?.len());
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
        // The limit is on the input, wherever the cut falls and however the read is asked for.
        let small = b"<osm version='0.6'><node id='1'/><node id='2'/></osm>";
        assert_eq!(read_with(&small[..], small.len(), &mut None, None, false)?.snapshot.objects().len(), 2);
        for limit in [0, 10, 25, small.len() - 1] {
            assert!(
                read_with(&small[..], limit, &mut None, None, false).is_err_and(|e| e.to_string().contains("input exceeds")),
                "{limit}"
            );
        }
        assert!(read_lenient(&vec![b' '; MAX_BYTES + 1]).is_err_and(|e| e.to_string().contains("input exceeds 16 MiB")));
        // Markup that is neither an object nor an attribute costs its own bytes and no more.
        for flood in [
            format!("<osm version='0.6' generator='{}'/>", "=".repeat(MAX_BYTES / 2)),
            format!("<osm version='0.6'><!--{}--></osm>", "<".repeat(MAX_BYTES / 2)),
        ] {
            assert_eq!(read(flood.as_bytes())?.snapshot.objects().len(), 0);
        }
        for v in [i64::MIN, -1, 0, 1, i64::MAX] {
            assert_eq!(fixed(&decimal(v), &mut None, &mut None)?, v);
        }
        Ok(())
    }

    /// A read from a stream is the read of the same bytes in memory, a write to a stream the same
    /// bytes, and a read asked to stop does.
    #[test]
    fn streams_read_and_write_as_memory_does() -> Result<()> {
        let mut body = String::from("<osm version='0.6'>");
        for id in 1..=20_000 {
            body.push_str(&format!("<node id='{id}' lat='50.{id:05}' lon='4.1'><tag k='n' v='&amp; {id}'/></node>"));
        }
        body.push_str("<way id='1'><nd ref='1'/><nd ref='20000'/><nd ref='99'/></way></osm>");
        let doc = read(body.as_bytes())?;
        assert_eq!(doc.snapshot.objects().len(), 20_001);
        let never = AtomicBool::new(false);
        // A reader that hands over a few bytes at a time splits every element across reads.
        assert_eq!(read_from(std::io::BufReader::with_capacity(7, body.as_bytes()), &never)?, doc);
        let bytes = write(&doc)?;
        let mut streamed = Vec::new();
        write_to(&doc, &mut streamed, &never)?;
        assert!(bytes == streamed && read(&bytes)? == doc);
        assert!(read_from(body.as_bytes(), &AtomicBool::new(true)).is_err_and(|e| e.to_string().contains("cancelled")));
        Ok(())
    }

    /// What the tree parser refused and a stream of events would let by unless asked.
    #[test]
    fn refuses_what_is_not_one_well_formed_document() {
        for input in [
            &b"<osm version='0.6'/><osm version='0.6'/>"[..],
            b"<osm version='0.6'>",
            b"<osm version='0.6'><node id='1'>",
            b"<osm version='0.6'></node></osm>",
            b"<osm version='0.6'><node id='1' id='2'/></osm>",
            b"<osm version='0.6'><node id='1'><tag k='a' v='&unknown;'/></node></osm>",
            b"<osm version='0.6'><node id='1'><tag k='a' v='&#1;'/></node></osm>",
            b"<osm version='0.6'><node id='1'><tag k='a' v='\xff'/></node></osm>",
            b"<osm version='0.6'><node id='1'><tag k='a' v='\x01'/></node></osm>",
            b"<osm version='0.6' xmlns='http://example.org'/>",
            b"<osm version='0.6'><x:node id='1' xmlns:x='http://example.org'/></osm>",
            b"<osm version='0.6'><node id='1' xml:lang='en'/></osm>",
            b"<osm version='0.6'><!-- a -- b --></osm>",
            b"stray<osm version='0.6'/>",
            b"<osm version='0.6'/>stray",
            b"",
        ] {
            let said = String::from_utf8_lossy(input);
            assert!(read(input).is_err(), "strict: {said}");
            assert!(read_lenient(input).is_err(), "lenient: {said}");
            assert!(read_from(input, &AtomicBool::new(false)).is_err(), "stream: {said}");
        }
        // A prefix declared and never used names nothing, as before.
        assert!(read(b"<osm version='0.6' xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'/>").is_ok());
        // Text counts once however it is written, and only where it is not white space.
        let text = b"<osm version='0.6'><node id='1'>a &amp; <![CDATA[b]]> c</node><node id='2'> &#32; </node><node id='3'>a<!-- -->b</node></osm>";
        assert!(read(text).is_err());
        assert_eq!(read_lenient(text).map(|(_, l)| l).ok(), Some(Lenient { text: 3, ..Default::default() }));
    }
    /// Read only for its objects, a file is refused before they take more than their share, and
    /// Cancel stops it in the steps after reading too.
    #[test]
    fn objects_stay_within_their_memory_and_stop_for_cancel() -> Result<()> {
        use crate::progress::{install, tests::Counted};
        let go = AtomicBool::new(false);
        let text = "<osm version='0.6'><note>x</note><node id='1' lat='0' lon='0'/><way id='2'><nd ref='1'/><tag k='a' v='b'/></way></osm>";
        let (data, lenient) = read_objects_from(text.as_bytes(), &go)?;
        assert_eq!((data.objects().len(), lenient.elements), (2, 1));
        let need: usize = data.objects().map(held).sum();
        assert!(read_objects_within(text.as_bytes(), &go, need).is_ok());
        assert!(read_objects_within(text.as_bytes(), &go, need - 1).is_err_and(|e| e.to_string().contains("smaller extract")));
        // Its five looks: before sorting, and before and after each of the indexes.
        for n in 0..5 {
            let probe = std::sync::Arc::new(Counted { after_checks: Some(n), ..Default::default() });
            let _run = install(Some(probe.clone()));
            assert!(read_objects_from(text.as_bytes(), &go).is_err_and(|e| e.to_string().contains("cancelled")), "{n}");
            assert_eq!(probe.checks.load(Ordering::Relaxed), n + 1);
        }
        Ok(())
    }

    /// A file as JOSM saves it opens as a working copy: its coordinates past seven decimals are
    /// rounded and counted, only in what is kept, and the copy is whole and can be written.
    #[test]
    fn a_working_copy_rounds_the_coordinates_josm_writes() -> Result<()> {
        let file = br#"<?xml version='1.0' encoding='UTF-8'?>
<osm version='0.6' generator='JOSM' upload='never' download='never'>
  <bounds minlat='50.8' minlon='4.3' maxlat='50.9' maxlon='4.4' origin='CGImap 0.9.3 (1234 spike-08.openstreetmap.org)' />
  <node id='-101' action='modify' visible='true' lat='50.84812345678' lon='4.35012344321' />
  <node id='-102' action='modify' visible='true' lat='-10.00000005' lon='179.99999994999' />
  <node id='123' timestamp='2020-01-01T00:00:00Z' uid='1' user='mapper' visible='true' version='2' changeset='5' lat='50.85' lon='4.35'>
    <tag k='name' v='Corner' />
  </node>
  <way id='-5' action='modify' visible='true'>
    <nd ref='-101' />
    <nd ref='123' />
  </way>
</osm>"#;
        let never = AtomicBool::new(false);
        assert!(read(file).is_err_and(|e| e.to_string().contains("1e-7 degree precision")));
        let doc = read_from(&file[..], &never)?;
        assert_eq!((doc.rounded(), doc.lossy()), (4, false));
        let place = |doc: &Document, id: i64| match doc.snapshot.get(ObjectId::Node(NodeId(id))).map(|o| &o.element) {
            Some(Element::Node { position: Some(p), .. }) => (p.lat_e7, p.lon_e7),
            _ => (0, 0),
        };
        assert_eq!(place(&doc, -101), (508_481_235, 43_501_234));
        assert_eq!(place(&doc, -102), (-100_000_001, 1_799_999_999));
        // Written with seven decimals, which every reader takes, and nothing else changed.
        let again = read(&write(&doc)?)?;
        assert_eq!((again.rounded(), &again), (0, &doc));
        // An area counts only the coordinates of what it keeps.
        let west = Area { west: 40_000_000, south: 500_000_000, east: 50_000_000, north: 510_000_000 };
        let part = read_area(|| Ok(&file[..]), west, &never)?;
        assert_eq!((part.rounded(), place(&part, -101), part.snapshot.objects().len()), (2, (508_481_235, 43_501_234), 3));
        Ok(())
    }

    /// Where a file's data is, read off its start: its bounds, or else its first placed node.
    #[test]
    fn the_start_of_a_file_says_where_its_data_is() -> Result<()> {
        let extent = |west, south, east, north| Some(Whereabouts::Extent(Area { west, south, east, north }));
        // Two bounds are one extent; the nodes after them are not read.
        let bounded = br#"<?xml version='1.0'?><osm version='0.6'>
            <bounds minlat='50.8' minlon='4.3' maxlat='50.9' maxlon='4.4'/>
            <bounds minlat='50.85' minlon='4.35' maxlat='51' maxlon='4.5' origin='x'/>
            <node id='1' lat='10' lon='20'/><node id='2' lat='not a number' lon='20'/></osm>"#;
        assert_eq!(whereabouts(&bounded[..])?, extent(43_000_000, 508_000_000, 45_000_000, 510_000_000));
        // No bounds: the first node that is somewhere, past one that is not.
        let bare = br#"<osm version='0.6'><node id='1' visible='false'/><node id='2' lat='-10.5' lon='179.25'/>
            <node id='3' lat='1' lon='2'/></osm>"#;
        assert_eq!(whereabouts(&bare[..])?, Some(Whereabouts::Near(Position { lon_e7: 1_792_500_000, lat_e7: -105_000_000 })));
        // JOSM's longer decimals are rounded, in a node and in bounds (outwards there).
        let josm =
            br#"<osm version='0.6' generator='JOSM'><node id='-101' action='modify' lat='50.84812345678' lon='4.35012344321'/></osm>"#;
        assert_eq!(whereabouts(&josm[..])?, Some(Whereabouts::Near(Position { lon_e7: 43_501_234, lat_e7: 508_481_235 })));
        let long = br#"<osm version='0.6'><bounds minlat='50.80000001234' minlon='4.3' maxlat='50.9' maxlon='4.40000001234'/></osm>"#;
        assert_eq!(whereabouts(&long[..])?, extent(43_000_000, 508_000_000, 44_000_001, 509_000_000));
        // Nothing said: no nodes, ways first, bounds that are no box, or what is not XML.
        for nowhere in [
            &b"<osm version='0.6'/>"[..],
            b"<osm version='0.6'><way id='1'><nd ref='1'/></way><node id='1' lat='1' lon='2'/></osm>",
            b"<osm version='0.6'><bounds minlat='5' minlon='4' maxlat='1' maxlon='9'/><way id='1'/></osm>",
            b"\x0a\x09OSMHeader",
        ] {
            assert_eq!(whereabouts(nowhere)?, None);
        }
        // Only the start is read: a node past the first 64 KiB is not looked for.
        let mut far = b"<osm version='0.6'>".to_vec();
        far.extend(std::iter::repeat_n(&b"<node id='1' visible='false'/>"[..], 3000).flatten());
        far.extend(b"<node id='2' lat='1' lon='2'/></osm>");
        assert!(far.len() as u64 > MAX_LOCATE_BYTES);
        assert_eq!(whereabouts(&far[..])?, None);
        Ok(())
    }

    /// An area out of a larger file: its nodes, the ways through them whole, the relations that
    /// name either, and nothing else.
    #[test]
    fn an_area_is_read_out_of_a_larger_file() -> Result<()> {
        let file = br#"<osm version='0.6' generator='test' upload='never'>
            <bounds minlat='0' minlon='0' maxlat='60' maxlon='10'/>
            <node id='1' version='2' lat='50.0' lon='4.0'><tag k='name' v='in'/></node>
            <node id='2' version='1' lat='50.001' lon='4.001'/>
            <node id='3' version='1' lat='51.0' lon='5.0'/>
            <node id='4' version='1' lat='52.0' lon='6.0'/>
            <node id='5' version='1' lat='10.0' lon='1.0'/>
            <node id='6' version='1'/>
            <way id='1' version='1'><nd ref='1'/><nd ref='2'/></way>
            <way id='2' version='1'><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='99'/></way>
            <way id='3' version='1'><nd ref='4'/><nd ref='5'/></way>
            <relation id='1' version='1'><member type='way' ref='2' role='outer'/><member type='way' ref='3' role=''/></relation>
            <relation id='2' version='1'><member type='way' ref='3'/></relation>
            <relation id='3' version='1'><member type='relation' ref='1'/><member type='node' ref='5'/></relation>
        </osm>"#;
        let area = |west: f64, south: f64, east: f64, north: f64| Area {
            west: (west * 1e7) as i32,
            south: (south * 1e7) as i32,
            east: (east * 1e7) as i32,
            north: (north * 1e7) as i32,
        };
        let never = AtomicBool::new(false);
        let ids = |doc: &Document| {
            doc.snapshot.objects().map(|o| identity(o.id())).map(|(kind, id)| format!("{}{id}", &kind[..1])).collect::<Vec<_>>().join(" ")
        };
        let doc = read_area(|| Ok(&file[..]), area(3.9, 49.9, 4.1, 50.1), &never)?;
        // Way 2 leaves the area: its nodes 3 and 4 come with it, way 3 through node 4 does not.
        assert_eq!(ids(&doc), "n1 n2 n3 n4 w1 w2 r1 r3");
        assert_eq!(
            doc.snapshot.unresolved().collect::<Vec<_>>(),
            [ObjectId::Node(NodeId(5)), ObjectId::Node(NodeId(99)), ObjectId::Way(3)]
        );
        assert_eq!((doc.header()["upload"].as_str(), doc.bounds().len()), ("never", 0));
        // What is kept is whole, and written and read again like any snapshot.
        assert_eq!(doc.snapshot.get(ObjectId::Node(NodeId(1))), read(file)?.snapshot.get(ObjectId::Node(NodeId(1))));
        assert_eq!(read(&write(&doc)?)?, doc);
        // A later version of what is kept is refused: in the area, moved out of it, deleted, a node outside
        // that a way needs, a way and a relation.
        let node = "<node id='1' version='2' lat='50.0' lon='4.0'/>";
        for (before, more, told) in [
            ("<node id='4'", node, "node 1"),
            ("<node id='4'", "<node id='1' version='2' lat='0' lon='0'/>", "node 1"),
            ("<node id='4'", "<node id='1' version='2' visible='false'/>", "node 1"),
            ("<node id='5'", "<node id='4' version='2' lat='52.0' lon='6.1'/>", "node 4"),
            ("<way id='2'", "<way id='1' version='2'/>", "way 1"),
            ("<relation id='2'", "<relation id='1' version='2'/>", "relation 1"),
        ] {
            let text = String::from_utf8_lossy(file).replacen(before, &format!("{more}{before}"), 1);
            let read = read_area(|| Ok(text.as_bytes()), area(3.9, 49.9, 4.1, 50.1), &never);
            assert!(read.is_err_and(|e| e.to_string().contains(&format!("{told} is in the file more than once"))), "{more}");
        }
        // The whole world is the whole file, less the node that is nowhere.
        assert_eq!(ids(&read_area(|| Ok(&file[..]), Area::WORLD, &never)?), "n1 n2 n3 n4 n5 w1 w2 w3 r1 r2 r3");
        assert_eq!(ids(&read_area(|| Ok(&file[..]), area(100.0, 0.0, 101.0, 1.0), &never)?), "");
        // A file in another order can't be judged a way at a time, and says so.
        let unsorted = b"<osm version='0.6'><way id='1'><nd ref='1'/></way><node id='1' lat='50' lon='4'/></osm>";
        assert!(read_area(|| Ok(&unsorted[..]), Area::WORLD, &never).is_err_and(|e| e.to_string().contains("nodes, then ways")));
        assert!(read_area(|| Ok(&file[..]), Area::WORLD, &AtomicBool::new(true)).is_err());
        // An XML declaration opens a document: after other markup no read takes it.
        let late = b"<osm version='0.6'/><?xml version='1.0'?>";
        assert!(read(late).is_err() && read_lenient(late).is_err());
        assert!(read(b"<?xml version='1.0'?><osm version='0.6'/>").is_ok());
        assert!(read_area(|| Err::<&[u8], _>(std::io::Error::other("gone")), Area::WORLD, &never).is_err());
        Ok(())
    }
}
