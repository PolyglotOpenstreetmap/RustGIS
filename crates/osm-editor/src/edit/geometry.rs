//! Geometry transactions. Validate the entire plan before exchanging any objects.
#[path = "direction.rs"]
mod direction;
#[path = "route.rs"]
mod route;
#[path = "snap.rs"]
mod snap;
#[path = "transform.rs"]
mod transform;
use super::{Action, Batch, Editor, Element, NodeId, Object, ObjectId, Position};
pub use direction::{Reversal, TagChange};
pub use route::Visit;
use rustgis_data::osm::model::{Member, Metadata, Snapshot};
pub use snap::EdgeSnap;
use std::collections::{BTreeMap, BTreeSet};
pub use transform::{Transform, transform};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Vertex {
    Existing(NodeId),
    OnEdge(EdgeSnap),
    New(Position),
}

pub enum Operation {
    Point(Position),
    SnapPoint(EdgeSnap),
    Connect {
        node: NodeId,
        original: Position,
        edge: EdgeSnap,
    },
    ResolveMerge {
        source: NodeId,
        keep: NodeId,
        choices: BTreeMap<String, String>,
    },
    Draw(Vec<Vertex>),
    Area(Vec<Vertex>),
    Extend {
        way: i64,
        start: bool,
        points: Vec<Vertex>,
    },
    Insert {
        way: i64,
        at: usize,
        point: Vertex,
    },
    Remove {
        way: i64,
        at: usize,
    },
    Delete(ObjectId),
    Disconnect {
        way: i64,
        at: usize,
    },
    Merge {
        source: NodeId,
        keep: NodeId,
    },
    Split {
        way: i64,
        at: usize,
    },
    Cuts {
        way: i64,
        at: Vec<usize>,
        visits: Vec<Visit>,
    },
    RouteSplit {
        way: i64,
        at: usize,
        visits: Vec<Visit>,
    },
    Join {
        way: i64,
        other: i64,
    },
    Reverse(i64),
    /// A new relation. Its members have to be loaded.
    Relate {
        tags: Vec<(String, String)>,
        members: Vec<Member>,
    },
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

/// The members with `keep` in the place of `source`. Where the two are beside each other with the same
/// role, they are one from then on: a bus doesn't stop there twice, and no kind of relation has a use for
/// the same member twice in a row. [`Editor::relisted`] tells which relations that is about.
fn redirected(members: &[Member], source: ObjectId, keep: ObjectId) -> Vec<Member> {
    let mut new: Vec<Member> = Vec::with_capacity(members.len());
    let mut last = None;
    for member in members {
        let target = if member.target == source { keep } else { member.target };
        let role = |m: &Member| m.role.clone().unwrap_or_default();
        let one = target == keep
            && last.is_some_and(|last| last != member.target)
            && new.last().is_some_and(|l| l.target == keep && role(l) == role(member));
        last = Some(member.target);
        if !one {
            new.push(Member { target, role: member.role.clone() });
        }
    }
    new
}

/// What merging two nodes does to the relations that have both.
#[derive(Debug, Default, PartialEq)]
pub struct Relisted {
    /// Those where two members become one.
    pub joined: Vec<ObjectId>,
    /// Those that have the node more often than they have either now, as the two aren't beside each other or
    /// have different roles.
    pub again: Vec<ObjectId>,
}

impl Editor {
    pub fn relisted(&self, source: NodeId, keep: NodeId) -> Relisted {
        let (source, keep) = (ObjectId::Node(source), ObjectId::Node(keep));
        let data = &self.document.snapshot;
        let parents: BTreeSet<ObjectId> = data.parents(source).map(|p| p.parent).filter(|p| active(data, *p)).collect();
        let mut result = Relisted::default();
        for id in parents {
            let Some(Element::Relation { members, .. }) = data.get(id).map(|o| &o.element) else { continue };
            let new = redirected(members, source, keep);
            if new.len() < members.len() {
                result.joined.push(id);
            }
            let count = |members: &[Member], target| members.iter().filter(|m| m.target == target).count();
            if count(&new, keep) > count(members, keep).max(count(members, source)) {
                result.again.push(id);
            }
        }
        result
    }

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
            Operation::Connect { node, original, edge } => {
                let id = ObjectId::Node(node);
                if position(data, node)? != original {
                    return Err("The dragged node moved. Drag again.".into());
                }
                let Element::Way { nodes, .. } = &live(data, ObjectId::Way(edge.way()))?.element else {
                    return Err("Expected way".into());
                };
                if nodes.contains(&node) {
                    return Err("The node already belongs to this way".into());
                }
                for parent in data.parents(id).map(|p| p.parent).filter(|p| active(data, *p)) {
                    if let Element::Way { nodes, .. } = &live(data, parent)?.element {
                        for pair in nodes.windows(2).filter(|pair| pair.contains(&node)) {
                            let other = if pair[0] == node { pair[1] } else { pair[0] };
                            if position(data, other)? == edge.point() {
                                return Err("Moving this node would collapse an edge".into());
                            }
                        }
                        // An area must stay one. An open way may cross itself, and so may a ring that does already.
                        if nodes.first() == nodes.last() {
                            let mut shape = Vec::with_capacity(nodes.len());
                            for &n in nodes {
                                shape.push(position(data, n)?);
                            }
                            let points = |shape: &[Position]| shape.iter().map(|p| (p.lon_e7 as f64, p.lat_e7 as f64)).collect::<Vec<_>>();
                            let before = transform::validate(&points(&shape));
                            for (p, _) in shape.iter_mut().zip(nodes).filter(|(_, n)| **n == node) {
                                *p = edge.point();
                            }
                            if before.is_ok() {
                                transform::validate(&points(&shape))?;
                            }
                        }
                    }
                }
                snap::stage(data, &mut batch, vec![(edge, node)])?;
                if original != edge.point() {
                    let mut moved = live(data, id)?.clone();
                    moved.element = Element::Node { id: node, position: Some(edge.point()) };
                    put(&mut batch, moved);
                }
                id
            }
            Operation::SnapPoint(s) => {
                let n = add(s.point())?;
                snap::stage(data, &mut batch, vec![(s, n)])?;
                ObjectId::Node(n)
            }
            Operation::Point(p) => ObjectId::Node(add(p)?),
            Operation::Relate { tags, members } => {
                if members.len() > 32000 {
                    return Err("A relation holds at most 32000 members".into());
                }
                for m in &members {
                    live(data, m.target)?;
                }
                let texts = tags.iter().flat_map(|(k, v)| [k, v]).chain(members.iter().filter_map(|m| m.role.as_ref()));
                if !texts.into_iter().all(|t| rustgis_data::osm::tags::valid_text(t))
                    || tags.iter().any(|(k, _)| k.is_empty())
                    || tags.iter().map(|(k, _)| k).collect::<BTreeSet<_>>().len() != tags.len()
                {
                    return Err("The tags or roles can't be written as OSM XML".into());
                }
                let mut id = -1;
                while data.get(ObjectId::Relation(id)).is_some() || data.parents(ObjectId::Relation(id)).next().is_some() {
                    id -= 1;
                }
                let mut relation = created(Element::Relation { id, members });
                relation.tags = tags;
                put(&mut batch, relation);
                ObjectId::Relation(id)
            }
            Operation::Delete(id) => {
                if matches!(id, ObjectId::Relation(_)) || data.parents(id).any(|p| active(data, p.parent)) {
                    return Err("Remove loaded references before deleting a node or way".into());
                }
                retire(&mut batch, live(data, id)?.clone());
                id
            }
            Operation::Insert { way, at, .. } | Operation::Remove { way, at } => {
                let mut o = live(data, ObjectId::Way(way))?.clone();
                let Element::Way { nodes, .. } = &mut o.element else { return Err("Expected way".into()) };
                check(nodes)?;
                for &n in nodes.iter() {
                    position(data, n)?;
                }
                let closed = nodes.first() == nodes.last();
                if at >= nodes.len() {
                    return Err("Choose a vertex".into());
                }
                if let Operation::Insert { point, .. } = op {
                    if at == 0 {
                        return Err("Choose an edge".into());
                    }
                    let p = match point {
                        Vertex::OnEdge(_) => return Err("Use a single target edge".into()),
                        Vertex::New(p) => valid(p)?,
                        Vertex::Existing(n) => position(data, n)?,
                    };
                    if p == position(data, nodes[at - 1])? || p == position(data, nodes[at])? {
                        return Err("Edge would collapse".into());
                    }
                    nodes.insert(
                        at,
                        match point {
                            Vertex::OnEdge(_) => return Err("Use a single target edge".into()),
                            Vertex::New(p) => add(p)?,
                            Vertex::Existing(n) => n,
                        },
                    );
                } else if closed && (at == 0 || at + 1 == nodes.len()) {
                    nodes.remove(0);
                    nodes.pop();
                    nodes.push(nodes[0]);
                } else {
                    nodes.remove(at);
                }
                check(nodes)?;
                put(&mut batch, o);
                ObjectId::Way(way)
            }
            Operation::Draw(ref points) | Operation::Area(ref points) | Operation::Extend { ref points, .. } => {
                if !(2..=2000).contains(&points.len()) {
                    return Err("Draw 2–2000 vertices".into());
                }
                let mut nodes = vec![];
                let mut snaps = Vec::new();
                for &v in points {
                    let n = match v {
                        Vertex::OnEdge(s) => {
                            if matches!(op,Operation::Extend{way,..} if way==s.way()) {
                                return Err("Cannot extend back onto the same way edge".into());
                            }
                            let n = add(s.point())?;
                            snaps.push((s, n));
                            n
                        }
                        Vertex::Existing(n) => {
                            position(data, n)?;
                            n
                        }
                        Vertex::New(p) => add(p)?,
                    };
                    nodes.push(n);
                }
                snap::stage(data, &mut batch, snaps)?;
                if let Operation::Extend { way, start, .. } = op {
                    let (mut original, mut old) = complete(data, way)?;
                    if start {
                        old.reverse();
                    }
                    if old.last() != nodes.first() {
                        return Err("Start at the selected endpoint".into());
                    }
                    old.extend_from_slice(&nodes[1..]);
                    if start {
                        old.reverse();
                    }
                    check(&old)?;
                    original.element = Element::Way { id: way, nodes: old };
                    put(&mut batch, original);
                    self.commit(batch);
                    return Ok(ObjectId::Way(way));
                }
                if matches!(op, Operation::Area(_)) {
                    let mut shape = Vec::new();
                    for v in points {
                        let p = match v {
                            Vertex::OnEdge(s) => s.point(),
                            Vertex::New(p) => *p,
                            Vertex::Existing(n) => position(data, *n)?,
                        };
                        shape.push((p.lon_e7 as f64, p.lat_e7 as f64));
                    }
                    if shape.first() != shape.last() {
                        shape.push(shape[0]);
                    } else if nodes.first() != nodes.last() {
                        // Closing with the first node would add an edge of no length between the two.
                        return Err("The last vertex lies on the first. Close the area on its first vertex.".into());
                    }
                    transform::validate(&shape)?;
                    if nodes.len() < 3 {
                        return Err("An area needs three vertices".into());
                    }
                    if nodes.last() != nodes.first() {
                        nodes.push(nodes[0]);
                    }
                    if nodes[..nodes.len() - 1].iter().collect::<BTreeSet<_>>().len() != nodes.len() - 1 {
                        return Err("Area repeats a vertex".into());
                    }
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
            Operation::Merge { source, keep } | Operation::ResolveMerge { source, keep, .. } => {
                let mut choices = match op {
                    Operation::ResolveMerge { choices, .. } => choices,
                    _ => BTreeMap::new(),
                };
                if source == keep {
                    return Err("Choose a different node".into());
                }
                position(data, source)?;
                position(data, keep)?;
                let id = ObjectId::Node(source);
                let old = live(data, id)?;
                let mut target = live(data, ObjectId::Node(keep))?.clone();
                let existing: BTreeMap<_, _> = target.tags.iter().enumerate().map(|(i, (k, _))| (k.clone(), i)).collect();
                if existing.len() != target.tags.len() {
                    return Err("Resolve duplicate target tags before merging".into());
                }
                let mut seen = BTreeSet::new();
                for (k, v) in &old.tags {
                    if !seen.insert(k) {
                        return Err("Resolve duplicate source tags before merging".into());
                    }
                    if let Some(&i) = existing.get(k) {
                        let value = &mut target.tags[i].1;
                        if value != v {
                            let chosen = choices.remove(k).ok_or("Resolve conflicting tags before merging")?;
                            if chosen != *value && chosen != *v {
                                return Err("Tag values changed. Review the merge again.".into());
                            }
                            *value = chosen;
                        }
                    } else {
                        target.tags.push((k.clone(), v.clone()));
                    }
                }
                if !choices.is_empty() {
                    return Err("Tag conflicts changed. Review the merge again.".into());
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
                            *members = redirected(members, id, ObjectId::Node(keep));
                        }
                        _ => return Err("Unexpected parent".into()),
                    }
                    put(&mut batch, o);
                }
                retire(&mut batch, old.clone());
                ObjectId::Node(keep)
            }
            Operation::Reverse(way) => {
                direction::stage(data, way, &mut batch)?;
                ObjectId::Way(way)
            }
            Operation::Split { way, .. } | Operation::RouteSplit { way, .. } | Operation::Cuts { way, .. } => {
                let (cuts, visits) = match op {
                    Operation::Split { at, .. } => (vec![at], vec![]),
                    Operation::RouteSplit { at, visits, .. } => (vec![at], visits),
                    Operation::Cuts { at, visits, .. } => (at, visits),
                    _ => return Err("Expected split operation".into()),
                };
                let (mut original, parts) = route::parts(data, way, &cuts)?;
                let mut ids = vec![way];
                for (i, nodes) in parts.iter().cloned().enumerate() {
                    if i == 0 {
                        original.element = Element::Way { id: way, nodes };
                    } else {
                        let id = fresh(data, &mut cursor, false)?;
                        ids.push(id);
                        let mut part = created(Element::Way { id, nodes });
                        part.tags = original.tags.clone();
                        put(&mut batch, part);
                    }
                }
                route::stage(data, way, &cuts, &parts, &ids, &visits, &mut batch)?;
                put(&mut batch, original);
                ObjectId::Way(*ids.last().ok_or("Missing split part")?)
            }
            Operation::Join { way, other } => {
                if way == other {
                    return Err("Choose two ways".into());
                }
                let (mut o, mut nodes) = complete(data, way)?;
                let (second, mut tail) = complete(data, other)?;
                if o.tags != second.tags {
                    return Err("Resolve different way tags before joining".into());
                }
                let prepend = nodes.last() != tail.first();
                if prepend {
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
                route::combine(data, way, other, prepend, &mut batch)?;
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
    use rustgis_data::osm::xml::{read, write};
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
    fn connecting_a_shared_node_is_one_reversible_edit() -> Result<(), String> {
        let mut e = editor()?;
        let node = NodeId(4);
        let id = ObjectId::Node(node);
        let data = &e.document().snapshot;
        let original = position(data, node)?;
        let edge = EdgeSnap::new(data, 1, 0, 0.5)?;
        assert!(e.geometry(Operation::Connect { node, original, edge }).is_err());
        assert!(!e.undo());

        // Supply the missing neighbor of node 4 so both incident ways can be checked.
        let mut doc = e.into_document();
        doc.snapshot.exchange(ObjectId::Node(NodeId(-1)), &mut Some(created(Element::Node { id: NodeId(-1), position: Some(P) })));
        let mut e = Editor::new(doc)?;
        let before = write(e.document()).map_err(|e| e.to_string())?;
        let relation = live(&e.document().snapshot, ObjectId::Relation(1))?.clone();
        assert!(e.geometry(Operation::Connect { node, original: P, edge }).is_err());
        assert!(e.geometry(Operation::Connect { node: NodeId(1), original: position(&e.document().snapshot, NodeId(1))?, edge }).is_err());
        assert!(!e.undo());
        assert_eq!(e.geometry(Operation::Connect { node, original, edge })?, id);
        let data = &e.document().snapshot;
        assert_eq!(position(data, node)?, edge.point());
        assert_eq!(live(data, relation.id())?, &relation);
        assert_eq!(data.parents(id).count(), 5);
        assert_eq!(e.changes().len(), 2);
        assert!(e.undo());
        assert_eq!(write(e.document()).map_err(|e| e.to_string())?, before);
        assert!(e.redo());
        assert_eq!(position(&e.document().snapshot, node)?, edge.point());
        roundtrip(&e)
    }

    #[test]
    fn connecting_never_folds_a_ring_over_itself() -> Result<(), String> {
        // A square of 0.0001°, its second node offered to an edge past the opposite side and to one beside it.
        let text = |ring: &str| {
            format!(
                r#"<osm version="0.6"><node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="0.0001"/>
          <node id="3" lat="0.0001" lon="0.0001"/><node id="4" lat="0.0001" lon="0"/>
          <node id="5" lat="0.00015" lon="0.00005"/><node id="6" lat="0.00015" lon="0.0001"/>
          <node id="7" lat="-0.0001" lon="0.0002"/><node id="8" lat="0.0001" lon="0.0002"/>
          <way id="1">{ring}</way>
          <way id="2"><nd ref="5"/><nd ref="6"/></way><way id="3"><nd ref="7"/><nd ref="8"/></way></osm>"#
            )
        };
        let square = r#"<nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/>"#;
        let connect = |text: String, way: i64| -> Result<bool, String> {
            let mut e = Editor::new(read(text.as_bytes()).map_err(|e| e.to_string())?)?;
            let before = write(e.document()).map_err(|e| e.to_string())?;
            let data = &e.document().snapshot;
            let (node, original, edge) = (NodeId(2), position(data, NodeId(2))?, EdgeSnap::new(data, way, 0, 0.5)?);
            let done = e.geometry(Operation::Connect { node, original, edge }).is_ok();
            assert_eq!(e.undo(), done);
            assert_eq!(write(e.document()).map_err(|e| e.to_string())?, before);
            Ok(done)
        };
        let ring = format!(r#"{square}<nd ref="1"/>"#);
        assert!(!connect(text(&ring), 2)?);
        assert!(connect(text(&ring), 3)?);
        // The same shape left open may cross itself, and a ring that crosses already may go on doing so.
        assert!(connect(text(&format!(r#"{square}<nd ref="7"/>"#)), 2)?);
        let crossed = r#"<nd ref="1"/><nd ref="3"/><nd ref="2"/><nd ref="4"/><nd ref="1"/>"#;
        assert!(connect(text(crossed), 3)?);
        Ok(())
    }

    #[test]
    fn merge_requires_explicit_values_and_preserves_uncontested_tags() -> Result<(), String> {
        use super::super::Edit;
        let mut e = editor()?;
        let source = NodeId(4);
        let keep = NodeId(3);
        let tag = |n, k: &str, v: &str| Edit::Tag(ObjectId::Node(n), k.into(), Some(v.into()));
        e.apply([tag(source, "name", "A"), tag(keep, "name", "B"), tag(source, "ref", "42")])?;
        let before = write(e.document()).map_err(|e| e.to_string())?;
        let resolve = |value: &str| Operation::ResolveMerge { source, keep, choices: BTreeMap::from([("name".into(), value.into())]) };
        assert!(e.geometry(Operation::Merge { source, keep }).is_err());
        assert!(e.geometry(resolve("unknown")).is_err());
        for value in ["A", "B"] {
            e.geometry(resolve(value))?;
            let data = &e.document().snapshot;
            let tags = &live(data, ObjectId::Node(keep))?.tags;
            assert!(tags.contains(&("name".into(), value.into())));
            assert!(tags.contains(&("ref".into(), "42".into())));
            assert_eq!(data.parents(ObjectId::Node(keep)).count(), 5);
            assert!(e.undo());
            assert_eq!(write(e.document()).map_err(|e| e.to_string())?, before);
        }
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
    fn a_merged_stop_is_in_a_route_once() -> Result<(), String> {
        let route = |id: i64, members: &str| {
            let members = members.split(' ').filter_map(|m| m.split_once(':'));
            let members: String = members.map(|(n, role)| format!("<member type='node' ref='{n}' role='{role}'/>")).collect();
            format!("<relation id='{id}' version='1'>{members}</relation>")
        };
        let text = [
            "<osm version='0.6'>",
            "<node id='1' version='1' lat='0' lon='0'/><node id='2' version='1' lat='0' lon='1'/><node id='3' version='1' lat='1' lon='1'/>",
            &route(1, "3:stop 1:stop 2:stop"),
            &route(2, "1:stop 2:platform"),
            &route(3, "1:stop 3:stop 2:stop"),
            // The two visits it has now stay.
            &route(4, "2:stop 2:stop"),
            &route(5, "2:stop 1:stop 3:stop 1:stop"),
            "</osm>",
        ];
        let mut e = Editor::new(read(text.concat().as_bytes()).map_err(|e| e.to_string())?)?;
        let (source, keep) = (NodeId(2), NodeId(1));
        let relations = |ids: [i64; 2]| ids.map(ObjectId::Relation).to_vec();
        assert_eq!(e.relisted(source, keep), Relisted { joined: relations([1, 5]), again: relations([2, 3]) });
        let before = write(e.document()).map_err(|e| e.to_string())?;
        e.geometry(Operation::Merge { source, keep })?;
        let told = |id| match e.document().snapshot.get(ObjectId::Relation(id)).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => {
                let one =
                    |m: &Member| format!("{}:{}", rustgis_data::osm::xml::identity(m.target).1, m.role.as_deref().unwrap_or_default());
                members.iter().map(one).collect::<Vec<_>>().join(" ")
            }
            _ => String::new(),
        };
        assert_eq!(
            [1, 2, 3, 4, 5].map(told),
            ["3:stop 1:stop", "1:stop 1:platform", "1:stop 3:stop 1:stop", "1:stop 1:stop", "1:stop 3:stop 1:stop"]
        );
        assert!(e.undo());
        assert_eq!(write(e.document()).map_err(|e| e.to_string())?, before);
        Ok(())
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
    fn standalone_point_and_a_oneway_to_check() -> Result<(), String> {
        let mut e = editor()?;
        let n = e.geometry(Operation::Point(P))?;
        assert_eq!(n, ObjectId::Node(NodeId(-2)));
        roundtrip(&e)?;
        assert!(e.undo());
        assert_eq!(e.document(), editor()?.document());
        assert!(e.redo());
        e.apply([super::super::Edit::Tag(ObjectId::Way(1), "oneway".into(), Some("yes".into()))])?;
        assert_eq!(e.reverse_preview(1)?.check, [(ObjectId::Way(1), "oneway=yes".to_owned())]);
        e.geometry(Operation::Reverse(1))?;
        roundtrip(&e)
    }

    #[test]
    fn reject_unsafe_way_changes_without_recording_history() -> Result<(), String> {
        let mut e = Editor::new(read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)?;
        assert!(e.geometry(Operation::Split { way: -2, at: 1 }).is_err());
        assert!(e.geometry(Operation::Join { way: -2, other: -1 }).is_err());
        assert!(e.geometry(Operation::Merge { source: NodeId(-4), keep: NodeId(-1) }).is_err());
        assert!(!e.undo());
        Ok(())
    }
}

#[cfg(test)]
mod basic_tests {
    use super::*;
    #[test]
    fn multiple_cuts_follow_each_visit() -> Result<(), String> {
        let doc=rustgis_data::osm::xml::read(br#"<osm version="0.6"><node id="1" lat="0" lon="0"/><node id="2" lat="1" lon="0"/><node id="3" lat="1" lon="1"/><node id="4" lat="1" lon="2"/>
        <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="4"/></way>
        <relation id="2"><member type="way" ref="1" role="forward"/><member type="way" ref="1" role="backward"/><tag k="type" v="route"/></relation></osm>"#).map_err(|e|e.to_string())?;
        let mut e = Editor::new(doc)?;
        let at = vec![2, 1];
        let visits = e.cuts_preview(1, &at)?;
        e.geometry(Operation::Cuts { way: 1, at, visits })?;
        let Element::Relation { members, .. } = &live(&e.document().snapshot, ObjectId::Relation(2))?.element else {
            return Err("Expected relation".into());
        };
        assert_eq!(members.iter().map(|m| m.target).collect::<Vec<_>>(), [1, -1, -2, -2, -1, 1].map(ObjectId::Way));
        assert!(e.undo());
        assert!(e.document().snapshot.get(ObjectId::Way(-1)).is_none());
        Ok(())
    }

    #[test]
    fn reshape_and_close_without_losing_identity() -> Result<(), String> {
        let mut e =
            Editor::new(rustgis_data::osm::xml::read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)?;
        let point = |x, y| Vertex::New(Position { lon_e7: x, lat_e7: y });
        assert!(e.geometry(Operation::Area(vec![point(0, 0), point(1, 1), point(2, 2)])).is_err());
        // A second node in the first one's place doesn't close the ring; the first one itself does.
        assert!(e.geometry(Operation::Area(vec![point(0, 0), point(20, 0), point(20, 20), point(0, 0)])).is_err());
        let corner = Vertex::Existing(NodeId(-1));
        let ring = e.geometry(Operation::Area(vec![corner, point(0, 0), point(20, 0), corner]))?;
        let Some(Element::Way { nodes, .. }) = e.document().snapshot.get(ring).map(|o| &o.element) else {
            return Err("Expected way".into());
        };
        assert_eq!((nodes.len(), nodes.first()), (4, nodes.last()));
        assert!(e.undo());
        let ObjectId::Way(way) = e.geometry(Operation::Area(vec![point(0, 0), point(20, 0), point(20, 20), point(0, 20)]))? else {
            return Err("Expected way".into());
        };
        assert!(e.cuts_preview(way, &[0, 2]).is_err());
        e.apply([super::super::Edit::Tag(ObjectId::Way(way), "highway".into(), Some("service".into()))])?;
        e.geometry(Operation::Cuts { way, at: vec![0, 2], visits: vec![] })?;
        assert!(e.undo());
        e.geometry(Operation::Remove { way, at: 0 })?;
        e.geometry(Operation::Insert { way, at: 1, point: point(23, 10) })?;
        let Element::Way { nodes, .. } = &live(&e.document().snapshot, ObjectId::Way(way))?.element else {
            return Err("Expected way".into());
        };
        assert_eq!(nodes.first(), nodes.last());
        assert_eq!(nodes.len(), 5);
        assert!(e.geometry(Operation::Delete(ObjectId::Node(nodes[0]))).is_err());
        Ok(())
    }
}
