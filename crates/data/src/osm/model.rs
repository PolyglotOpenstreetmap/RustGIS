//! Native OpenStreetMap snapshot for editing. See <https://wiki.openstreetmap.org/wiki/Elements>.
//! References are identities, so missing objects and cycles require no placeholder geometry.

use super::spatial::Spatial;
use super::topology::Parents;
use std::collections::{BTreeMap, btree_map::Entry};

/// Signed IDs allow local objects to use temporary negative identifiers.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub struct NodeId(pub i64);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
pub enum ObjectId {
    Node(NodeId),
    Way(i64),
    Relation(i64),
}

/// WGS84 in ten-millionths of a degree. Range checks belong to validation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Position {
    pub lon_e7: i64,
    pub lat_e7: i64,
}

/// Pending local edit, independent of server visibility.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Create,
    Modify,
    Delete,
}

/// Text many objects share, such as a user's name: one copy, held by each object that has it.
/// Equal by what it says, whether shared or not.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Text(std::sync::Arc<str>);

impl std::ops::Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for Text {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Text {
    fn from(text: &str) -> Self {
        Self(text.into())
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A timestamp exactly as written. The form OSM writes, `2024-05-01T10:11:12Z`, is held as a
/// number and written back the same; any other text is kept as it is.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Timestamp(Stamp);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Stamp {
    /// Seconds since 1970-01-01T00:00:00Z.
    Utc(i64),
    /// Boxed whole, so the rare odd timestamp doesn't widen every object's.
    #[expect(clippy::box_collection, reason = "a thin pointer keeps Timestamp at 16 bytes")]
    Other(Box<String>),
}

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar, and back.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

fn utc(seconds: i64) -> String {
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rest / 3600, rest / 60 % 60, rest % 60)
}

impl Timestamp {
    /// The moment `seconds` after 1970-01-01T00:00:00Z, as OSM writes it.
    pub(super) fn from_seconds(seconds: i64) -> Self {
        Self::new(&utc(seconds))
    }

    /// The moment `millis` thousandths of a second after 1970-01-01T00:00:00Z: a whole second as
    /// OSM writes it, any other with its fraction spelled out and no more zeros than it needs.
    pub(super) fn from_millis(millis: i64) -> Self {
        let (seconds, fraction) = (millis.div_euclid(1000), millis.rem_euclid(1000));
        if fraction == 0 {
            return Self::from_seconds(seconds);
        }
        let whole = utc(seconds);
        let fraction = format!("{fraction:03}");
        Self::new(&format!("{}.{}Z", whole.trim_end_matches('Z'), fraction.trim_end_matches('0')))
    }

    pub fn new(text: &str) -> Self {
        let b = text.as_bytes();
        let number = |at: std::ops::Range<usize>| text.get(at).and_then(|s| s.parse::<i64>().ok());
        let seconds = (|| {
            if b.len() != 20 || [b[4], b[7], b[10], b[13], b[16], b[19]] != *b"--T::Z" {
                return None;
            }
            let (y, m, d) = (number(0..4)?, number(5..7)?, number(8..10)?);
            let (h, min, s) = (number(11..13)?, number(14..16)?, number(17..19)?);
            Some(days_from_civil(y, m, d) * 86_400 + h * 3600 + min * 60 + s)
        })();
        // Only text the number writes back exactly: a 31st of February or a sign stays text.
        match seconds.filter(|s| utc(*s) == text) {
            Some(s) => Self(Stamp::Utc(s)),
            None => Self(Stamp::Other(Box::new(text.to_owned()))),
        }
    }
}

impl std::fmt::Display for Timestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.0 {
            Stamp::Utc(s) => f.write_str(&utc(*s)),
            Stamp::Other(text) => f.write_str(text),
        }
    }
}

/// Preserve absent metadata separately from explicit zero and false values.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Metadata {
    pub action: Option<Action>,
    pub version: Option<u64>,
    pub changeset: Option<i64>,
    pub timestamp: Option<Timestamp>,
    pub uid: Option<i64>,
    pub user: Option<Text>,
    pub visible: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    pub target: ObjectId,
    /// None preserves a missing role attribute separately from an explicit empty role.
    pub role: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Element {
    Node { id: NodeId, position: Option<Position> },
    Way { id: i64, nodes: Vec<NodeId> },
    Relation { id: i64, members: Vec<Member> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Object {
    pub element: Element,
    /// Keep source order and duplicate keys for diagnosis before editing.
    pub tags: Vec<(String, String)>,
    pub metadata: Metadata,
}

impl Position {
    /// Whether it is on the globe.
    pub fn valid(self) -> bool {
        self.lon_e7.unsigned_abs() <= 1_800_000_000 && self.lat_e7.unsigned_abs() <= 900_000_000
    }
}

impl Object {
    /// Whether it is there: neither deleted here nor hidden on the server.
    pub fn is_live(&self) -> bool {
        self.metadata.action != Some(Action::Delete) && self.metadata.visible != Some(false)
    }

    pub fn id(&self) -> ObjectId {
        match &self.element {
            Element::Node { id, .. } => ObjectId::Node(*id),
            Element::Way { id, .. } => ObjectId::Way(*id),
            Element::Relation { id, .. } => ObjectId::Relation(*id),
        }
    }
}

/// One current object per typed ID. References can resolve later, in any load order.
#[derive(Debug, Default)]
pub struct Snapshot {
    pub(super) parents: Parents,
    pub(super) spatial: Spatial,
    objects: BTreeMap<ObjectId, Object>,
}

/// Two snapshots are equal when their objects are: both indexes follow from the objects.
impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.objects == other.objects
    }
}

impl Eq for Snapshot {}

impl Snapshot {
    /// A snapshot of `objects`, in any order, or the first ID given twice. A whole file's objects
    /// built at once pack closely, where objects inserted one by one leave their storage half
    /// empty.
    pub fn from_objects(objects: Vec<Object>) -> Result<Self, ObjectId> {
        Self::from_objects_while(objects, &|| true).map(Option::unwrap_or_default)
    }

    /// [`Self::from_objects`] that gives up, with `None`, once `go` says no: it is asked between
    /// the sort, the reference index, the object map and the spatial index, each one pass over
    /// the objects, and before the snapshot is returned.
    pub fn from_objects_while(mut objects: Vec<Object>, go: &dyn Fn() -> bool) -> Result<Option<Self>, ObjectId> {
        if !go() {
            return Ok(None);
        }
        objects.sort_by_key(Object::id);
        if let Some(pair) = objects.windows(2).find(|pair| pair[0].id() == pair[1].id()) {
            return Err(pair[0].id());
        }
        if !go() {
            return Ok(None);
        }
        let parents = Parents::of(&objects);
        if !go() {
            return Ok(None);
        }
        let mut snapshot = Self { parents, spatial: Spatial::default(), objects: objects.into_iter().map(|o| (o.id(), o)).collect() };
        if !go() {
            return Ok(None);
        }
        snapshot.spatial = snapshot.respaced();
        Ok(go().then_some(snapshot))
    }

    /// Returns the conflicting ID without overwriting the first object.
    pub fn insert(&mut self, object: Object) -> Result<(), ObjectId> {
        match self.objects.entry(object.id()) {
            Entry::Occupied(entry) => Err(*entry.key()),
            Entry::Vacant(entry) => {
                self.parents.index(&object);
                let id = object.id();
                entry.insert(object);
                self.placed(id);
                Ok(())
            }
        }
    }

    /// Swap an object with its undo entry, updating topology and the spatial index.
    /// A replacement must have the same ID. A missing value represents creation or removal.
    pub fn exchange(&mut self, id: ObjectId, value: &mut Option<Object>) {
        let place = |data: &Self| if let ObjectId::Node(node) = id { data.node_place(node) } else { None };
        let before = place(self);
        self.displaced(id);
        let old = self.objects.remove(&id);
        if let Some(obj) = &old {
            self.parents.remove(obj);
        }
        if let Some(new) = value.take() {
            self.parents.index(&new);
            self.objects.insert(id, new);
            self.placed(id);
        }
        // A node that moved, came or went changes the box of each way through it.
        if let ObjectId::Node(node) = id
            && place(self) != before
        {
            self.node_changed(node);
        }
        *value = old;
    }

    pub fn get(&self, id: ObjectId) -> Option<&Object> {
        self.objects.get(&id)
    }

    /// The object unless it is deleted, which it stays here for, or hidden.
    pub fn live(&self, id: ObjectId) -> Option<&Object> {
        self.get(id).filter(|o| o.is_live())
    }

    /// The nodes of a way, and none of one that isn't there.
    pub fn way_nodes(&self, way: i64) -> &[NodeId] {
        match self.live(ObjectId::Way(way)).map(|o| &o.element) {
            Some(Element::Way { nodes, .. }) => nodes,
            _ => &[],
        }
    }

    /// Where a node is, when it is there and its position is known and on the globe.
    pub fn position(&self, node: NodeId) -> Option<Position> {
        match self.live(ObjectId::Node(node))?.element {
            Element::Node { position, .. } => position.filter(|p| p.valid()),
            _ => None,
        }
    }

    /// Deterministic typed ID order. Member and node order stay inside each object.
    pub fn objects(&self) -> impl ExactSizeIterator<Item = &Object> {
        self.objects.values()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(element: Element) -> Object {
        Object { element, tags: vec![], metadata: Metadata::default() }
    }

    #[test]
    fn what_is_deleted_or_hidden_is_not_there() -> Result<(), ObjectId> {
        let at = |lat_e7| Some(Position { lon_e7: 1_800_000_000, lat_e7 });
        let node = |id, position| object(Element::Node { id: NodeId(id), position });
        let mut data = Snapshot::default();
        data.insert(node(1, at(900_000_000)))?;
        data.insert(node(2, at(900_000_001)))?;
        data.insert(node(3, None))?;
        data.insert(Object { metadata: Metadata { visible: Some(false), ..Default::default() }, ..node(4, at(0)) })?;
        data.insert(Object { metadata: Metadata { action: Some(Action::Delete), ..Default::default() }, ..node(5, at(0)) })?;
        assert_eq!((1..=6).map(|n| data.position(NodeId(n)).is_some()).collect::<Vec<_>>(), [true, false, false, false, false, false]);
        assert_eq!((1..=6).filter(|n| data.live(ObjectId::Node(NodeId(*n))).is_some()).collect::<Vec<_>>(), [1, 2, 3]);
        let way = object(Element::Way { id: 7, nodes: vec![NodeId(1)] });
        data.insert(way.clone())?;
        data.insert(Object {
            element: Element::Way { id: 8, nodes: vec![NodeId(1)] },
            metadata: Metadata { action: Some(Action::Delete), ..Default::default() },
            ..way
        })?;
        assert_eq!([7, 8, 9].map(|w| data.way_nodes(w).len()), [1, 0, 0]);
        Ok(())
    }

    #[test]
    fn separate_namespaces_and_duplicate_conflict() -> Result<(), ObjectId> {
        let mut data = Snapshot::default();
        let node = object(Element::Node { id: NodeId(7), position: None });
        data.insert(node.clone())?;
        data.insert(object(Element::Way { id: 7, nodes: vec![] }))?;
        data.insert(object(Element::Relation { id: 7, members: vec![] }))?;
        let mut conflict = node.clone();
        conflict.metadata.version = Some(2);
        assert_eq!(data.insert(conflict), Err(ObjectId::Node(NodeId(7))));
        assert_eq!(data.get(node.id()), Some(&node));
        assert_eq!(data.objects().len(), 3);
        Ok(())
    }

    #[test]
    fn closed_way_keeps_coincident_nodes_and_missing_reference() -> Result<(), ObjectId> {
        let mut data = Snapshot::default();
        let way = object(Element::Way { id: -1, nodes: vec![NodeId(-1), NodeId(2), NodeId(3), NodeId(-1)] });
        data.insert(way.clone())?;
        let position = Some(Position { lon_e7: 43_500_001, lat_e7: 508_500_000 });
        for id in [NodeId(-1), NodeId(2)] {
            data.insert(object(Element::Node { id, position }))?;
            assert!(data.get(ObjectId::Node(id)).is_some());
        }
        assert!(data.get(ObjectId::Node(NodeId(3))).is_none());
        assert_eq!(data.get(ObjectId::Way(-1)), Some(&way));
        Ok(())
    }

    #[test]
    fn cyclic_relation_preserves_occurrences_roles_and_invalid_tags() -> Result<(), ObjectId> {
        let mut data = Snapshot::default();
        let member = Member { target: ObjectId::Way(8), role: Some(String::new()) };
        let mut route = object(Element::Relation {
            id: 4,
            members: vec![
                member.clone(),
                Member { target: ObjectId::Relation(4), role: None },
                member,
                Member { target: ObjectId::Node(NodeId(1)), role: Some("stop".into()) },
            ],
        });
        route.tags = vec![("name".into(), "Liège".into()), ("name".into(), "Luik".into())];
        route.metadata.visible = Some(false);
        data.insert(route.clone())?;
        assert_eq!(data.get(ObjectId::Relation(4)), Some(&route));
        assert!(data.get(ObjectId::Way(8)).is_none());
        Ok(())
    }
    /// Built at once or an object at a time, a snapshot is the same, indexes included; and the
    /// first ID given twice is named.
    #[test]
    fn built_at_once_is_built_one_by_one() {
        let member = |target| Member { target, role: None };
        let objects = vec![
            object(Element::Relation {
                id: 2,
                members: vec![member(ObjectId::Way(5)), member(ObjectId::Node(NodeId(9))), member(ObjectId::Way(5))],
            }),
            object(Element::Way { id: 5, nodes: vec![NodeId(3), NodeId(1), NodeId(3), NodeId(77)] }),
            object(Element::Way { id: 4, nodes: vec![NodeId(1)] }),
            object(Element::Node { id: NodeId(3), position: Some(Position { lon_e7: 40_000_000, lat_e7: 500_000_000 }) }),
            object(Element::Node { id: NodeId(1), position: Some(Position { lon_e7: 41_000_000, lat_e7: 501_000_000 }) }),
            object(Element::Node { id: NodeId(9), position: None }),
        ];
        let mut stepwise = Snapshot::default();
        for o in objects.iter().cloned() {
            stepwise.insert(o).unwrap();
        }
        let at_once = Snapshot::from_objects(objects.clone()).unwrap();
        assert_eq!(at_once, stepwise);
        assert!(at_once.parents == stepwise.parents && at_once.spatial == stepwise.spatial);
        assert_eq!(at_once.objects().map(Object::id).collect::<Vec<_>>(), stepwise.objects().map(Object::id).collect::<Vec<_>>());
        let mut twice = objects;
        twice.push(object(Element::Way { id: 4, nodes: vec![] }));
        assert_eq!(Snapshot::from_objects(twice).err(), Some(ObjectId::Way(4)));
        assert_eq!(Snapshot::from_objects(vec![]).unwrap().objects().len(), 0);
    }

    /// A timestamp is written back as it was read, whichever way it is held.
    #[test]
    fn timestamps_and_shared_text_say_what_they_were_given() {
        for text in [
            "2024-05-01T10:11:12Z",
            "1970-01-01T00:00:00Z",
            "1969-12-31T23:59:59Z",
            "2000-02-29T00:00:00Z",
            "0001-01-01T00:00:00Z",
            "9999-12-31T23:59:59Z",
            // Not the usual form, or not a real moment: kept as text.
            "2023-02-29T00:00:00Z",
            "2024-05-01T24:00:00Z",
            "2024-05-01T10:11:60Z",
            "2024-05-01T10:11:12+02:00",
            "2024-05-01T10:11:12.5Z",
            "+024-05-01T10:11:12Z",
            "2024-5-01T10:11:12Z ",
            "2024-05-01 10:11:12Z",
            "yesterday",
            "",
            "2024‑05‑01T10:11:12Z",
        ] {
            assert_eq!(Timestamp::new(text).to_string(), text);
        }
        assert!(matches!(Timestamp::new("2024-05-01T10:11:12Z").0, Stamp::Utc(1_714_558_272)));
        assert!(matches!(Timestamp::new("2023-02-29T00:00:00Z").0, Stamp::Other(_)));
        let name = Text::from("Liège mapper");
        assert_eq!((&*name, name.to_string().as_str(), name.clone() == Text::from("Liège mapper")), ("Liège mapper", "Liège mapper", true));
        // The parts an object is made of stay small: each is paid for millions of times.
        assert!(std::mem::size_of::<Option<Timestamp>>() <= 16 && std::mem::size_of::<Option<Text>>() <= 16);
    }
}
