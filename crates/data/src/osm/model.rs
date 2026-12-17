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

/// Preserve absent metadata separately from explicit zero and false values.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Metadata {
    pub action: Option<Action>,
    pub version: Option<u64>,
    pub changeset: Option<i64>,
    pub timestamp: Option<String>,
    pub uid: Option<i64>,
    pub user: Option<String>,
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

impl Object {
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

    // A missing value represents creation or removal in reversible history.
    pub(super) fn exchange(&mut self, id: ObjectId, value: &mut Option<Object>) {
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
        if let ObjectId::Node(node) = id {
            self.node_changed(node);
        }
        *value = old;
    }

    pub fn get(&self, id: ObjectId) -> Option<&Object> {
        self.objects.get(&id)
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
}
