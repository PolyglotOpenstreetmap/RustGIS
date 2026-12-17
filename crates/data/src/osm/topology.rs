//! Reverse OSM references. Index by identity even when the target is missing.
//! Parent order follows typed ID, positions follow the source list.
use super::model::{Element, Object, ObjectId, Snapshot};
use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry};

/// A zero-based slot in a way's nodes or a relation's members.
/// Look up the parent to read the original role, including absent and empty roles.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Occurrence {
    pub parent: ObjectId,
    pub position: usize,
}

/// Where one object is referenced, in parent then position order. Most nodes are in one way, once,
/// so that one visit is held in place: a set of its own would cost each of them an allocation.
#[derive(Debug, Eq, PartialEq)]
enum Visits {
    One(Occurrence),
    Many(Vec<Occurrence>),
}

impl Visits {
    fn as_slice(&self) -> &[Occurrence] {
        match self {
            Self::One(visit) => std::slice::from_ref(visit),
            Self::Many(visits) => visits,
        }
    }

    fn insert(&mut self, visit: Occurrence) {
        match self {
            Self::One(only) if *only == visit => {}
            Self::One(only) => *self = Self::Many(if *only < visit { vec![*only, visit] } else { vec![visit, *only] }),
            Self::Many(visits) => {
                // A parent's references arrive in position order, so most go at the end.
                if visits.last().is_none_or(|last| *last < visit) {
                    visits.push(visit);
                } else if let Err(at) = visits.binary_search(&visit) {
                    visits.insert(at, visit);
                }
            }
        }
    }

    /// Whether no visit is left.
    fn remove(&mut self, visit: Occurrence) -> bool {
        match self {
            Self::One(only) => *only == visit,
            Self::Many(visits) => {
                if let Ok(at) = visits.binary_search(&visit) {
                    visits.remove(at);
                }
                if let [only] = visits[..] {
                    *self = Self::One(only);
                }
                self.as_slice().is_empty()
            }
        }
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct Parents(BTreeMap<ObjectId, Visits>);

impl Parents {
    /// The references of `objects`, which are in ID order, built at once and packed closely.
    pub(super) fn of(objects: &[Object]) -> Self {
        let mut visits = Vec::new();
        for object in objects {
            let parent = object.id();
            Self::references(object, |position, target| visits.push((target, Occurrence { parent, position })));
        }
        visits.sort_unstable();
        let mut visits = visits.into_iter().peekable();
        Self(
            std::iter::from_fn(|| {
                let (target, first) = visits.next()?;
                let mut all = Visits::One(first);
                while let Some((_, visit)) = visits.next_if(|(next, _)| *next == target) {
                    all.insert(visit);
                }
                Some((target, all))
            })
            .collect(),
        )
    }

    pub(super) fn index(&mut self, object: &Object) {
        let parent = object.id();
        Self::references(object, |position, target| {
            let visit = Occurrence { parent, position };
            match self.0.entry(target) {
                Entry::Occupied(mut visits) => visits.get_mut().insert(visit),
                Entry::Vacant(place) => {
                    place.insert(Visits::One(visit));
                }
            }
        });
    }

    pub(super) fn remove(&mut self, object: &Object) {
        let parent = object.id();
        Self::references(object, |position, target| {
            if self.0.get_mut(&target).is_some_and(|visits| visits.remove(Occurrence { parent, position })) {
                self.0.remove(&target);
            }
        });
    }

    fn references(object: &Object, mut add: impl FnMut(usize, ObjectId)) {
        match &object.element {
            Element::Node { .. } => {}
            Element::Way { nodes, .. } => {
                for (i, id) in nodes.iter().enumerate() {
                    add(i, ObjectId::Node(*id));
                }
            }
            Element::Relation { members, .. } => {
                for (i, m) in members.iter().enumerate() {
                    add(i, m.target);
                }
            }
        }
    }
}

/// A breadth-first traversal excludes the starting object even through a cycle.
#[derive(Debug, Eq, PartialEq)]
pub struct Ancestors {
    pub ids: Vec<ObjectId>,
    /// True if at least one occurrence remained unchecked at the work limit.
    pub truncated: bool,
}

impl Snapshot {
    /// Direct references in typed parent ID and position order, including duplicates.
    pub fn parents(&self, id: ObjectId) -> impl Iterator<Item = Occurrence> + '_ {
        self.parents.0.get(&id).map(Visits::as_slice).unwrap_or_default().iter().copied()
    }

    /// Missing targets in typed ID order. A present node without coordinates is resolved.
    pub fn unresolved(&self) -> impl Iterator<Item = ObjectId> + '_ {
        self.parents.0.keys().copied().filter(|id| self.get(*id).is_none())
    }

    /// Bound work by occurrences, including repeats and back edges.
    pub fn ancestors(&self, start: ObjectId, max_occurrences: usize) -> Ancestors {
        let mut visited = BTreeSet::from([start]);
        let mut queue = VecDeque::from([start]);
        let mut ids = Vec::new();
        let mut remaining = max_occurrences;
        while let Some(id) = queue.pop_front() {
            for edge in self.parents(id) {
                if remaining == 0 {
                    return Ancestors { ids, truncated: true };
                }
                remaining -= 1;
                if visited.insert(edge.parent) {
                    queue.push_back(edge.parent);
                    ids.push(edge.parent);
                }
            }
        }
        Ancestors { ids, truncated: false }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::model::{Member, NodeId};
    fn object(element: Element) -> Object {
        Object { element, tags: vec![], metadata: Default::default() }
    }

    #[test]
    fn late_node_resolves_both_visits_and_duplicate_way_is_atomic() -> Result<(), ObjectId> {
        let mut s = Snapshot::default();
        let node = ObjectId::Node(NodeId(-1));
        s.insert(object(Element::Way { id: 5, nodes: vec![NodeId(-1), NodeId(5), NodeId(-1)] }))?;
        let conflict = s.insert(object(Element::Way { id: 5, nodes: vec![NodeId(99)] }));
        assert_eq!(conflict, Err(ObjectId::Way(5)));
        assert_eq!(s.unresolved().collect::<Vec<_>>(), [node, ObjectId::Node(NodeId(5))]);
        let visits = [Occurrence { parent: ObjectId::Way(5), position: 0 }, Occurrence { parent: ObjectId::Way(5), position: 2 }];
        assert_eq!(s.parents(node).collect::<Vec<_>>(), visits);
        s.insert(object(Element::Node { id: NodeId(-1), position: None }))?;
        assert_eq!(s.unresolved().collect::<Vec<_>>(), [ObjectId::Node(NodeId(5))]);
        assert_eq!(s.parents(node).collect::<Vec<_>>(), visits);
        Ok(())
    }

    #[test]
    fn repeated_members_and_nested_cycle_respect_budget() -> Result<(), ObjectId> {
        let mut s = Snapshot::default();
        let way = ObjectId::Way(4);
        let a = ObjectId::Relation(4);
        let b = ObjectId::Relation(5);
        for (id, targets) in [(5, vec![a]), (4, vec![way, b, way])] {
            let members = targets.into_iter().map(|target| Member { target, role: None }).collect();
            s.insert(object(Element::Relation { id, members }))?;
        }
        assert_eq!(s.parents(way).map(|p| p.position).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(s.ancestors(way, 2), Ancestors { ids: vec![a], truncated: true });
        assert_eq!(s.ancestors(way, 4), Ancestors { ids: vec![a, b], truncated: false });
        assert_eq!(s.ancestors(a, 2).ids, [b]);
        assert!(s.ancestors(way, 0).truncated);
        assert!(!s.ancestors(ObjectId::Node(NodeId(4)), 0).truncated);
        Ok(())
    }
}
