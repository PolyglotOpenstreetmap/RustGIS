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

    /// Where `parent`'s visits are in `visits`: they are together, as parents are in order.
    fn of(visits: &[Occurrence], parent: ObjectId) -> std::ops::Range<usize> {
        visits.partition_point(|v| v.parent < parent)..visits.partition_point(|v| v.parent <= parent)
    }

    /// Adds `parent`'s visits at `positions`, which rise, in one pass over the visits held: a
    /// parent that visits often costs the others one move, not one each time.
    fn add(&mut self, parent: ObjectId, positions: &[usize]) {
        let held = self.as_slice();
        let own = Self::of(held, parent);
        let mut all = Vec::with_capacity(held.len() + positions.len());
        all.extend_from_slice(&held[..own.start]);
        let (mut old, mut new) = (held[own.clone()].iter().map(|v| v.position).peekable(), positions.iter().copied().peekable());
        loop {
            let from_old = match (old.peek(), new.peek()) {
                (Some(a), Some(b)) => a <= b,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => break,
            };
            let Some(position) = (if from_old { old.next() } else { new.next() }) else { break };
            if all.last() != Some(&Occurrence { parent, position }) {
                all.push(Occurrence { parent, position });
            }
        }
        all.extend_from_slice(&held[own.end..]);
        *self = match all[..] {
            [only] => Self::One(only),
            _ => Self::Many(all),
        };
    }

    /// Takes out `parent`'s visits at `positions`, which rise, in one pass, leaving other
    /// parents' visits. Whether no visit is left.
    fn drop(&mut self, parent: ObjectId, positions: &[usize]) -> bool {
        match self {
            Self::One(only) => only.parent == parent && positions.binary_search(&only.position).is_ok(),
            Self::Many(visits) => {
                let own = Self::of(visits, parent);
                let mut at = 0;
                visits.retain(|v| {
                    let gone = own.contains(&at) && positions.binary_search(&v.position).is_ok();
                    at += 1;
                    !gone
                });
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
        Self::grouped(object, |target, positions| match self.0.entry(target) {
            Entry::Occupied(mut visits) => visits.get_mut().add(parent, positions),
            Entry::Vacant(place) => {
                let mut visits = Visits::One(Occurrence { parent, position: positions[0] });
                if positions.len() > 1 {
                    visits.add(parent, positions);
                }
                place.insert(visits);
            }
        });
    }

    pub(super) fn remove(&mut self, object: &Object) {
        let parent = object.id();
        Self::grouped(object, |target, positions| {
            if self.0.get_mut(&target).is_some_and(|visits| visits.drop(parent, positions)) {
                self.0.remove(&target);
            }
        });
    }

    /// Each target `object` references, once, with the positions it is at, which rise.
    fn grouped(object: &Object, mut each: impl FnMut(ObjectId, &[usize])) {
        let mut references = Vec::new();
        Self::references(object, |position, target| references.push((target, position)));
        references.sort_unstable();
        let mut positions = Vec::new();
        for run in references.chunk_by(|a, b| a.0 == b.0) {
            positions.clear();
            positions.extend(run.iter().map(|r| r.1));
            each(run[0].0, &positions);
        }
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

    /// A parent's visits to one target are added and taken out together, among other parents'
    /// visits, and what is left is what adding the rest alone gives: one visit held in place.
    #[test]
    fn a_parents_visits_are_added_and_removed_as_one() -> Result<(), ObjectId> {
        let node = ObjectId::Node(NodeId(1));
        let way = |id: i64, nodes: &[i64]| object(Element::Way { id, nodes: nodes.iter().map(|n| NodeId(*n)).collect() });
        let visits = |s: &Snapshot| s.parents(node).map(|v| (v.parent, v.position)).collect::<Vec<_>>();
        let mut s = Snapshot::default();
        s.insert(way(3, &[1, 9]))?;
        s.insert(way(7, &[9, 1]))?;
        // Between the two: several visits at once, sorted in with theirs untouched.
        s.insert(way(5, &[1, 2, 1, 1]))?;
        let w = ObjectId::Way;
        assert_eq!(visits(&s), [(w(3), 0), (w(5), 0), (w(5), 2), (w(5), 3), (w(7), 1)]);
        // Indexed again, nothing is held twice.
        let again = way(5, &[1, 2, 1, 1]);
        s.parents.index(&again);
        assert_eq!(visits(&s).len(), 5);
        assert_eq!(s.parents(ObjectId::Node(NodeId(2))).count(), 1);
        // The way changed to visit once less, then not at all.
        s.exchange(w(5), &mut Some(way(5, &[2, 1, 1])));
        assert_eq!(visits(&s), [(w(3), 0), (w(5), 1), (w(5), 2), (w(7), 1)]);
        s.exchange(w(5), &mut None);
        assert_eq!(visits(&s), [(w(3), 0), (w(7), 1)]);
        s.exchange(w(7), &mut None);
        assert_eq!(s.parents.0.get(&node), Some(&Visits::One(Occurrence { parent: w(3), position: 0 })));
        s.exchange(w(3), &mut None);
        assert!(s.parents.0.is_empty());
        // One parent alone, visiting twice, down to once and to nothing.
        let mut one = Parents::default();
        one.index(&way(4, &[1, 1]));
        assert_eq!(one.0[&node].as_slice().len(), 2);
        one.remove(&way(4, &[8, 1]));
        assert_eq!(one.0.get(&node), Some(&Visits::One(Occurrence { parent: w(4), position: 0 })));
        one.remove(&way(4, &[1]));
        assert!(one.0.is_empty());
        Ok(())
    }

    /// A snapshot being built stops where it is asked to, and is whole when it is not.
    #[test]
    fn a_snapshot_being_built_can_be_stopped() -> Result<(), ObjectId> {
        let objects = || {
            vec![
                object(Element::Way { id: 1, nodes: vec![NodeId(1), NodeId(2)] }),
                object(Element::Node { id: NodeId(2), position: None }),
                object(Element::Node { id: NodeId(1), position: None }),
            ]
        };
        let whole = Snapshot::from_objects(objects())?;
        let mut asked = 0u32;
        loop {
            let left = std::cell::Cell::new(asked);
            let built = Snapshot::from_objects_while(objects(), &|| left.replace(left.get().saturating_sub(1)) > 0)?;
            match built {
                None => asked += 1,
                Some(built) => {
                    assert_eq!((built, asked), (whole, 5));
                    break;
                }
            }
            assert!(asked <= 5, "never built");
        }
        // A file given twice the same object is refused before it is asked again.
        let twice = vec![object(Element::Node { id: NodeId(1), position: None }), object(Element::Node { id: NodeId(1), position: None })];
        assert_eq!(Snapshot::from_objects_while(twice, &|| true), Err(ObjectId::Node(NodeId(1))));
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
