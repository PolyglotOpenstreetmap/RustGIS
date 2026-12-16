//! Read-only OSM inspection. A mapped way is a trace of its node sequence,
//! including closed ways. No area or relation geometry is inferred.

use super::model::{Action, Element, Object, ObjectId, Snapshot};
use super::topology::Occurrence;
use crate::Geometry;
use rustgis_geom::Coord;

/// The target's state in this extract, independent of its membership role.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Missing,
    Deleted,
    NoPosition,
    InvalidPosition,
    Present,
}

#[derive(Debug)]
pub struct Child<'a> {
    pub position: usize,
    pub target: ObjectId,
    pub role: Option<&'a str>,
    pub state: State,
}

/// Geometry is detached from the source. Identity and navigation remain available
/// even for missing objects and relations without a display geometry.
pub struct Inspection<'a> {
    pub id: ObjectId,
    pub object: Option<&'a Object>,
    pub state: State,
    pub parents: Vec<Occurrence>,
    pub children: Vec<Child<'a>>,
    pub geometry: Option<Geometry>,
}

fn locate(object: Option<&Object>) -> (State, Option<Coord>) {
    let Some(o) = object else { return (State::Missing, None) };
    if o.metadata.action == Some(Action::Delete) || o.metadata.visible == Some(false) {
        return (State::Deleted, None);
    }
    let Element::Node { position, .. } = &o.element else { return (State::Present, None) };
    let Some(p) = position else { return (State::NoPosition, None) };
    if p.lon_e7.unsigned_abs() > 1_800_000_000 || p.lat_e7.unsigned_abs() > 900_000_000 {
        return (State::InvalidPosition, None);
    }
    (State::Present, Some(Coord::new(p.lon_e7 as f64 / 1e7, p.lat_e7 as f64 / 1e7)))
}

impl Snapshot {
    /// Resolve exactly one level so nested relations and cycles cannot expand a request.
    pub fn inspect(&self, id: ObjectId) -> Inspection<'_> {
        let object = self.get(id);
        let (state, point) = locate(object);
        let mut children = Vec::new();
        let mut geometry = point.map(Geometry::Point);
        match object.map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => {
                for (position, member) in members.iter().enumerate() {
                    let target = member.target;
                    children.push(Child { position, target, role: member.role.as_deref(), state: locate(self.get(target)).0 });
                }
            }
            Some(Element::Way { nodes, .. }) => {
                let mut parts = Vec::new();
                let mut run = Vec::new();
                for (position, node) in nodes.iter().enumerate() {
                    let target = ObjectId::Node(*node);
                    let (child_state, coord) = locate(self.get(target));
                    children.push(Child { position, target, role: None, state: child_state });
                    if let Some(c) = coord {
                        run.push(c);
                    } else if run.len() >= 2 {
                        parts.push(std::mem::take(&mut run));
                    } else {
                        run.clear();
                    }
                }
                if run.len() >= 2 {
                    parts.push(run);
                }
                if state == State::Present && !parts.is_empty() {
                    geometry = Some(Geometry::Line(parts));
                }
            }
            _ => {}
        }
        Inspection { id, object, state, parents: self.parents(id).collect(), children, geometry }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{model::NodeId, xml};
    use super::*;

    #[test]
    fn trace_breaks_at_unavailable_nodes() -> crate::Result<()> {
        let doc = xml::read(
            br#"<osm version="0.6">
          <node id="1" lon="4" lat="50"/><node id="2" lon="5" lat="51"/>
          <node id="3" lon="5" lat="91"/><node id="4" action="delete"/><node id="5"/>
          <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="9"/><nd ref="1"/>
          <nd ref="3"/><nd ref="4"/><nd ref="5"/><nd ref="2"/><nd ref="1"/></way>
        </osm>"#,
        )?;
        let way = doc.snapshot.inspect(ObjectId::Way(1));
        assert_eq!(way.children[2].state, State::Missing);
        assert_eq!(way.children[4].state, State::InvalidPosition);
        assert_eq!(way.children[5].state, State::Deleted);
        assert_eq!(way.children[6].state, State::NoPosition);
        let a = Coord::new(4., 50.);
        let b = Coord::new(5., 51.);
        let Some(Geometry::Line(parts)) = way.geometry else { panic!("expected way trace") };
        assert_eq!(parts, vec![vec![a, b], vec![b, a]]);
        let missing = doc.snapshot.inspect(ObjectId::Node(NodeId(9)));
        assert_eq!(missing.parents, [Occurrence { parent: ObjectId::Way(1), position: 2 }]);
        assert!(missing.geometry.is_none());
        Ok(())
    }

    #[test]
    fn preserves_roles_and_self_reference() -> crate::Result<()> {
        let doc = xml::read(include_bytes!("partial.osm"))?;
        let id = ObjectId::Relation(7);
        let relation = doc.snapshot.inspect(id);
        assert!(relation.geometry.is_none());
        assert_eq!(relation.children[0].role, Some(""));
        assert_eq!(relation.children[2].role, None);
        assert_eq!(relation.children[3].target, id);
        assert_eq!(relation.parents, [Occurrence { parent: id, position: 3 }]);
        let way = doc.snapshot.inspect(ObjectId::Way(7));
        assert_eq!(way.parents.iter().map(|p| p.position).collect::<Vec<_>>(), [0, 2]);
        assert!(way.geometry.is_none());
        Ok(())
    }
}
