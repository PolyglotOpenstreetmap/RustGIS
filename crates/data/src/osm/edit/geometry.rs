//! Geometry transactions. Validate the entire plan before exchanging any objects.
#[path = "route.rs"]
mod route;
use super::{Action, Batch, Editor, Element, NodeId, Object, ObjectId, Position};
use crate::osm::model::{Metadata, Snapshot};
pub use route::Visit;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Vertex {
    Existing(NodeId),
    New(Position),
}

pub enum Operation {
    Point(Position),
    Draw(Vec<Vertex>),
    Disconnect { way: i64, at: usize },
    Merge { source: NodeId, keep: NodeId },
    Split { way: i64, at: usize },
    RouteSplit { way: i64, at: usize, visits: Vec<Visit> },
    Join { way: i64, other: i64 },
    Reverse(i64),
}

fn live(data: &Snapshot, id: ObjectId) -> Result<&Object, String> {
    data.get(id)
        .filter(|o| o.metadata.visible != Some(false) && o.metadata.action != Some(Action::Delete))
        .ok_or_else(|| format!("Missing or deleted {id:?}"))
}

/// Whether a parent still counts: a deleted way or relation keeps its references for export,
/// but shares nothing and is left as it is.
fn active(data: &Snapshot, id: ObjectId) -> bool {
    live(data, id).is_ok()
}

fn position(data: &Snapshot, node: NodeId) -> Result<Position, String> {
    match live(data, ObjectId::Node(node))?.element {
        Element::Node { position: Some(p), .. } => valid(p),
        _ => Err("Missing node coordinates".into()),
    }
}

fn valid(p: Position) -> Result<Position, String> {
    if p.lon_e7.unsigned_abs() > 1_800_000_000 || p.lat_e7.unsigned_abs() > 900_000_000 {
        return Err("Invalid coordinates".into());
    }
    Ok(p)
}

fn fresh(data: &Snapshot, cursor: &mut i64, node: bool) -> Result<i64, String> {
    loop {
        *cursor = cursor.checked_sub(1).ok_or("No temporary IDs left")?;
        let id = if node { ObjectId::Node(NodeId(*cursor)) } else { ObjectId::Way(*cursor) };
        if data.get(id).is_none() && data.parents(id).next().is_none() {
            return Ok(*cursor);
        }
    }
}

fn created(element: Element) -> Object {
    Object { element, tags: vec![], metadata: Metadata { action: Some(Action::Create), ..Default::default() } }
}

fn put(batch: &mut Batch, mut o: Object) {
    o.metadata.action.get_or_insert(Action::Modify);
    batch.push((o.id(), Some(o)));
}

fn retire(batch: &mut Batch, mut o: Object) {
    let id = o.id();
    o.metadata.action = Some(Action::Delete);
    batch.push((id, if matches!(id, ObjectId::Way(n) | ObjectId::Node(NodeId(n)) if n < 0) { None } else { Some(o) }));
}

fn check(nodes: &[NodeId]) -> Result<(), String> {
    if !(2..=2000).contains(&nodes.len())
        || nodes.windows(2).any(|p| p[0] == p[1])
        || (nodes.first() == nodes.last() && nodes.iter().collect::<BTreeSet<_>>().len() < 3)
    {
        return Err("Way would collapse, repeat adjacent nodes or exceed 2000 nodes".into());
    }
    Ok(())
}

fn open(data: &Snapshot, way: i64) -> Result<(Object, Vec<NodeId>), String> {
    let id = ObjectId::Way(way);
    if data.parents(id).next().is_some() {
        return Err("Resolve relation membership before changing way structure".into());
    }
    complete(data, way)
}

fn complete(data: &Snapshot, way: i64) -> Result<(Object, Vec<NodeId>), String> {
    let obj = live(data, ObjectId::Way(way))?;
    let Element::Way { nodes, .. } = &obj.element else { return Err("Expected way".into()) };
    check(nodes)?;
    if nodes.first() == nodes.last() {
        return Err("Select an open way".into());
    }
    for &n in nodes {
        position(data, n)?;
    }
    Ok((obj.clone(), nodes.clone()))
}

impl Editor {
    /// Returns the object to select after a successful operation.
    pub fn geometry(&mut self, op: Operation) -> Result<ObjectId, String> {
        let data = &self.document.snapshot;
        let mut batch = vec![];
        let mut cursor = 0;
        let mut add = |p| -> Result<NodeId, String> {
            let id = NodeId(fresh(data, &mut cursor, true)?);
            put(&mut batch, created(Element::Node { id, position: Some(valid(p)?) }));
            Ok(id)
        };
        let focus = match op {
            Operation::Point(p) => ObjectId::Node(add(p)?),
            Operation::Draw(points) => {
                if !(2..=2000).contains(&points.len()) {
                    return Err("Draw 2–2000 vertices".into());
                }
                let mut nodes = vec![];
                for v in points {
                    let n = match v {
                        Vertex::Existing(n) => {
                            position(data, n)?;
                            n
                        }
                        Vertex::New(p) => add(p)?,
                    };
                    nodes.push(n);
                }
                check(&nodes)?;
                let id = fresh(data, &mut 0, false)?;
                put(&mut batch, created(Element::Way { id, nodes }));
                ObjectId::Way(id)
            }
            Operation::Disconnect { way, at } => {
                let mut o = live(data, ObjectId::Way(way))?.clone();
                let Element::Way { nodes, .. } = &mut o.element else { return Err("Expected way".into()) };
                let old = *nodes.get(at).ok_or("Choose a node position")?;
                if !data.parents(ObjectId::Node(old)).any(|p| matches!(p.parent, ObjectId::Way(w) if w != way) && active(data, p.parent)) {
                    return Err("Node is not shared with another way".into());
                }
                let n = add(position(data, old)?)?;
                let closure = nodes.first() == nodes.last() && (at == 0 || at + 1 == nodes.len());
                nodes[at] = n;
                if closure {
                    nodes[0] = n;
                    if let Some(end) = nodes.last_mut() {
                        *end = n;
                    }
                }
                put(&mut batch, o);
                ObjectId::Node(n)
            }
            Operation::Merge { source, keep } => {
                if source == keep {
                    return Err("Choose a different node".into());
                }
                position(data, source)?;
                position(data, keep)?;
                let id = ObjectId::Node(source);
                let old = live(data, id)?;
                let mut target = live(data, ObjectId::Node(keep))?.clone();
                let retained = live(data, ObjectId::Node(keep))?;
                let existing: BTreeMap<_, _> = retained.tags.iter().map(|(k, v)| (k, v)).collect();
                let mut seen = BTreeSet::new();
                if existing.len() != retained.tags.len() {
                    return Err("Resolve duplicate target tags before merging".into());
                }
                for (k, v) in &old.tags {
                    if !seen.insert(k) || existing.get(k).is_some_and(|value| *value != v) {
                        return Err("Resolve conflicting or duplicate tags before merging".into());
                    }
                    if !existing.contains_key(k) {
                        target.tags.push((k.clone(), v.clone()));
                    }
                }
                if Some(&target) != data.get(target.id()) {
                    put(&mut batch, target);
                }
                for parent in data.parents(id).map(|p| p.parent).filter(|p| active(data, *p)).collect::<BTreeSet<_>>() {
                    let mut o = live(data, parent)?.clone();
                    match &mut o.element {
                        Element::Way { nodes, .. } => {
                            if nodes.contains(&keep) {
                                return Err("Both nodes already occur on the same way".into());
                            }
                            for n in nodes.iter_mut() {
                                if *n == source {
                                    *n = keep;
                                }
                            }
                            check(nodes)?;
                        }
                        Element::Relation { members, .. } => {
                            for m in members {
                                if m.target == id {
                                    m.target = ObjectId::Node(keep);
                                }
                            }
                        }
                        _ => return Err("Unexpected parent".into()),
                    }
                    put(&mut batch, o);
                }
                retire(&mut batch, old.clone());
                ObjectId::Node(keep)
            }
            Operation::Reverse(way) => {
                let (mut o, mut nodes) = open(data, way)?;
                if o.tags.iter().any(|(k, _)| !matches!(k.as_str(), "name" | "ref" | "surface" | "source" | "note" | "width" | "highway"))
                    || o.tags.iter().any(|(k, v)| k == "highway" && v.starts_with("motorway"))
                {
                    return Err("Review directional or unsupported tags before reversing".into());
                }
                nodes.reverse();
                o.element = Element::Way { id: way, nodes };
                put(&mut batch, o);
                ObjectId::Way(way)
            }
            Operation::Split { way, at } | Operation::RouteSplit { way, at, .. } => {
                let (mut o, mut nodes) = complete(data, way)?;
                if at == 0 || at >= nodes.len() - 1 {
                    return Err("Split at an interior node".into());
                }
                let tail = nodes[at..].to_vec();
                nodes.truncate(at + 1);
                check(&nodes)?;
                check(&tail)?;
                let id = fresh(data, &mut 0, false)?;
                let visits = match op {
                    Operation::RouteSplit { visits, .. } => visits,
                    _ => Vec::new(),
                };
                route::stage(data, way, id, &visits, &mut batch)?;
                let mut right = created(Element::Way { id, nodes: tail });
                right.tags = o.tags.clone();
                o.element = Element::Way { id: way, nodes };
                put(&mut batch, o);
                put(&mut batch, right);
                ObjectId::Way(id)
            }
            Operation::Join { way, other } => {
                if way == other {
                    return Err("Choose two ways".into());
                }
                let (mut o, mut nodes) = open(data, way)?;
                let (second, mut tail) = open(data, other)?;
                if o.tags != second.tags {
                    return Err("Resolve different way tags before joining".into());
                }
                if nodes.last() != tail.first() {
                    if tail.last() != nodes.first() {
                        return Err("Ways must meet end to start".into());
                    }
                    std::mem::swap(&mut nodes, &mut tail);
                }
                nodes.extend(tail.into_iter().skip(1));
                check(&nodes)?;
                if nodes.first() == nodes.last() {
                    return Err("Joining into a ring requires area review".into());
                }
                o.element = Element::Way { id: way, nodes };
                put(&mut batch, o);
                retire(&mut batch, second);
                ObjectId::Way(way)
            }
        };
        self.commit(batch);
        Ok(focus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::xml::{read, write};
    const P: Position = Position { lon_e7: 123, lat_e7: 456 };
    fn editor() -> Result<Editor, String> {
        Editor::new(read(br#"<osm version="0.6">
          <node id="1" lat="1" lon="1"/><node id="2" lat="2" lon="2"/>
          <node id="3" lat="3" lon="3"/><node id="4" lat="4" lon="4"/>
          <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/></way>
          <way id="2"><nd ref="2"/><nd ref="4"/></way>
          <way id="3"><nd ref="-1"/><nd ref="4"/></way>
          <relation id="1"><member type="way" ref="-1"/><member type="node" ref="4" role="a"/><member type="node" ref="4" role="b"/></relation></osm>"#).map_err(|e|e.to_string())?)
    }

    fn roundtrip(e: &Editor) -> Result<(), String> {
        let bytes = write(e.document()).map_err(|e| e.to_string())?;
        assert_eq!(&read(&bytes).map_err(|e| e.to_string())?, e.document());
        Ok(())
    }

    #[test]
    fn drawing_reserves_unresolved_ids_and_undo_removes_creation() -> Result<(), String> {
        let mut e = editor()?;
        let initial = write(e.document()).map_err(|e| e.to_string())?;
        let way = e.geometry(Operation::Draw(vec![Vertex::Existing(NodeId(2)), Vertex::New(P)]))?;
        assert_eq!(way, ObjectId::Way(-2));
        assert_eq!(e.document().snapshot.parents(ObjectId::Node(NodeId(-2))).count(), 1);
        roundtrip(&e)?;
        assert!(e.undo());
        assert_eq!(initial, write(e.document()).map_err(|e| e.to_string())?);
        assert!(e.geometry(Operation::Draw(vec![Vertex::New(P), Vertex::Existing(NodeId(-1))])).is_err());
        assert!(e.redo());
        roundtrip(&e)?;
        Ok(())
    }

    #[test]
    fn split_join_reverse_and_replay() -> Result<(), String> {
        let mut e = editor()?;
        assert!(e.geometry(Operation::Split { way: 1, at: 0 }).is_err());
        assert_eq!(e.geometry(Operation::Split { way: 1, at: 1 })?, ObjectId::Way(-2));
        assert_eq!(e.document().snapshot.parents(ObjectId::Node(NodeId(2))).count(), 3);
        e.geometry(Operation::Join { way: 1, other: -2 })?;
        assert!(e.document().snapshot.get(ObjectId::Way(-2)).is_none());
        e.geometry(Operation::Reverse(1))?;
        assert_eq!(e.document().snapshot.parents(ObjectId::Node(NodeId(3))).next().ok_or("missing")?.position, 0);
        roundtrip(&e)?;
        for _ in 0..3 {
            assert!(e.undo());
        }
        assert_eq!(e.document(), editor()?.document());
        for _ in 0..3 {
            assert!(e.redo());
        }
        roundtrip(&e)
    }

    #[test]
    fn disconnect_then_merge_keeps_order_and_roles() -> Result<(), String> {
        let mut e = editor()?;
        let n = e.geometry(Operation::Disconnect { way: 1, at: 1 })?;
        assert_eq!(e.document().snapshot.parents(n).count(), 1);
        assert!(e.geometry(Operation::Merge { source: NodeId(4), keep: NodeId(2) }).is_err());
        e.geometry(Operation::Merge { source: NodeId(4), keep: NodeId(3) })?;
        let data = &e.document().snapshot;
        let Element::Relation { members, .. } = &data.get(ObjectId::Relation(1)).ok_or("missing")?.element else {
            return Err("relation".into());
        };
        assert_eq!(members[1].role.as_deref(), Some("a"));
        assert_eq!(members[2].role.as_deref(), Some("b"));
        assert_eq!(
            data.parents(ObjectId::Node(NodeId(3))).map(|p| (p.parent, p.position)).collect::<Vec<_>>(),
            vec![
                (ObjectId::Way(1), 2),
                (ObjectId::Way(2), 1),
                (ObjectId::Way(3), 1),
                (ObjectId::Relation(1), 1),
                (ObjectId::Relation(1), 2)
            ]
        );
        roundtrip(&e)?;
        assert!(e.undo() && e.undo());
        assert_eq!(e.document(), editor()?.document());
        Ok(())
    }

    #[test]
    fn deleted_parents_neither_share_a_node_nor_block_a_merge() -> Result<(), String> {
        let doc = read(
            br#"<osm version="0.6">
          <node id="1" lat="1" lon="1"/><node id="2" lat="2" lon="2"/><node id="3" lat="3" lon="3"/>
          <way id="1"><nd ref="1"/><nd ref="2"/></way>
          <way id="2" action="delete"><nd ref="2"/><nd ref="3"/></way></osm>"#,
        )
        .map_err(|e| e.to_string())?;
        let tombstone = doc.snapshot.get(ObjectId::Way(2)).cloned();
        let mut e = Editor::new(doc)?;
        // Node 2 is on the deleted way too, which isn't sharing it.
        assert!(e.geometry(Operation::Disconnect { way: 1, at: 1 }).is_err());
        // Node 3 is only on the deleted way: it merges, and the tombstone keeps its references.
        e.geometry(Operation::Merge { source: NodeId(3), keep: NodeId(1) })?;
        assert_eq!(e.document().snapshot.get(ObjectId::Way(2)), tombstone.as_ref());
        roundtrip(&e)
    }

    #[test]
    fn standalone_point_and_directional_guard() -> Result<(), String> {
        let mut e = editor()?;
        let n = e.geometry(Operation::Point(P))?;
        assert_eq!(n, ObjectId::Node(NodeId(-2)));
        roundtrip(&e)?;
        assert!(e.undo());
        assert_eq!(e.document(), editor()?.document());
        assert!(e.redo());
        e.apply([super::super::Edit::Tag(ObjectId::Way(1), "oneway".into(), Some("yes".into()))])?;
        assert!(e.geometry(Operation::Reverse(1)).is_err());
        assert!(e.undo());
        e.geometry(Operation::Reverse(1))?;
        roundtrip(&e)
    }

    #[test]
    fn reject_unsafe_way_changes_without_recording_history() -> Result<(), String> {
        let mut e = Editor::new(read(include_bytes!("../walk.osm")).map_err(|e| e.to_string())?)?;
        assert!(e.geometry(Operation::Split { way: -2, at: 1 }).is_err());
        assert!(e.geometry(Operation::Reverse(-1)).is_err());
        assert!(e.geometry(Operation::Merge { source: NodeId(-4), keep: NodeId(-1) }).is_err());
        assert!(!e.undo());
        Ok(())
    }
}
