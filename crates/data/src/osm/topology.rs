//! Reverse OSM references. Index by identity even when the target is missing.
//! Parent order follows typed ID, positions follow the source list.
use super::model::{Element, Object, ObjectId, Snapshot};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// A zero-based slot in a way's nodes or a relation's members.
/// Look up the parent to read the original role, including absent and empty roles.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Occurrence {
    pub parent: ObjectId,
    pub position: usize,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct Parents(BTreeMap<ObjectId, BTreeSet<Occurrence>>);

impl Parents {
    pub(super) fn index(&mut self, object: &Object) {
        let parent = object.id();
        Self::references(object, |position, target| {
            self.0.entry(target).or_default().insert(Occurrence { parent, position });
        });
    }

    pub(super) fn remove(&mut self, object: &Object) {
        let parent = object.id();
        Self::references(object, |position, target| {
            if let Some(entries) = self.0.get_mut(&target) {
                entries.remove(&Occurrence { parent, position });
                if entries.is_empty() {
                    self.0.remove(&target);
                }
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
        self.parents.0.get(&id).into_iter().flatten().copied()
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
