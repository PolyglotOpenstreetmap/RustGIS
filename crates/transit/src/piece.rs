//! A piece cut out of a road between two points, such as a bridge. See doc/PTTOOLS.md. Written from the
//! public description of PT Assistant, not its code.
use crate::check::{is, tag};
use crate::line::Notes;
use crate::position::{At, directions};
use rustgis_data::osm::model::{NodeId, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::along;
use rustgis_osm_editor::edit::{EdgeSnap, Edit, Editor, Operation};

/// What the piece is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Only split.
    Plain,
    /// `bus_bay`, with the side: `right`, `left` or `both`, seen along the way.
    BusBay(&'static str),
    Bridge,
    Tunnel,
}

/// Whether a piece can be cut out of the way.
pub fn suits(way: &Object) -> bool {
    ["highway", "railway", "waterway"].iter().any(|k| tag(way, k).is_some()) && !is(way, "area", "yes")
}

/// The ways that a point is on.
pub fn ways(data: &Snapshot, at: At) -> Vec<i64> {
    let mut found: Vec<i64> = match at {
        At::Edge(edge) => vec![edge.way()],
        At::Node(node) => {
            (data.parents(ObjectId::Node(node))).filter_map(|p| if let ObjectId::Way(way) = p.parent { Some(way) } else { None }).collect()
        }
    };
    found.dedup();
    found.retain(|way| data.live(ObjectId::Way(*way)).is_some_and(suits));
    found
}

/// The way that both points are on.
pub fn between(data: &Snapshot, points: [At; 2]) -> Result<i64, String> {
    let [first, second] = points.map(|at| ways(data, at));
    if points[0] == points[1] {
        return Err("Click two different places on the way".into());
    }
    let mut both = first.into_iter().filter(|way| second.contains(way));
    match (both.next(), both.next()) {
        (Some(way), None) => Ok(way),
        (None, _) => Err("Both places have to be on the same way".into()),
        _ => Err("Two ways have both places. Click between two nodes instead.".into()),
    }
}

/// Where a node is in a way. The end of a closed way is its start.
fn index(all: &[NodeId], node: NodeId) -> Result<usize, String> {
    let open = if all.len() > 1 && all.first() == all.last() { all.len() - 1 } else { all.len() };
    let mut found = all.iter().take(open).enumerate().filter(|(_, n)| **n == node).map(|(i, _)| i);
    match (found.next(), found.next()) {
        (Some(i), None) => Ok(i),
        (None, _) => Err("The road changed. Click again.".into()),
        _ => Err("The way passes this node twice, so it isn't clear where to split it".into()),
    }
}

/// Puts the points that are between nodes into the way. Gives the two nodes.
fn place(editor: &mut Editor, way: i64, points: [At; 2]) -> Result<[NodeId; 2], String> {
    let mut found = points.map(|at| if let At::Node(node) = at { Some(node) } else { None });
    let mut edges: Vec<(usize, EdgeSnap)> =
        points.iter().enumerate().filter_map(|(i, at)| if let At::Edge(edge) = at { Some((i, *edge)) } else { None }).collect();
    // From the end of the way, so that the segments before stay what they are.
    edges.sort_by(|(_, a), (_, b)| {
        let ((i, s), (j, t)) = (a.segment(), b.segment());
        j.cmp(&i).then(t.total_cmp(&s))
    });
    let mut last: Option<(usize, f64)> = None;
    for (slot, edge) in edges {
        let (segment, t) = edge.segment();
        let edge = match last {
            // The segment ends at the node just made.
            Some((other, end)) if other == segment => {
                EdgeSnap::interpolated(&editor.document().snapshot, way, segment, t / end, |_, _| Some(edge.point()))?
            }
            _ => edge,
        };
        let ObjectId::Node(node) = editor.geometry(Operation::SnapPoint(edge))? else {
            return Err("The road changed. Click again.".into());
        };
        if let Some(slot) = found.get_mut(slot) {
            *slot = Some(node);
        }
        last = Some((segment, t));
    }
    let [Some(a), Some(b)] = found else { return Err("The road changed. Click again.".into()) };
    Ok([a, b])
}

/// The tags to change on the piece.
fn tags(way: &Object, kind: Kind) -> Vec<(&'static str, Option<&'static str>)> {
    // A layer on the wrong side of the ground would be from what it was before.
    let level = |up: bool| tag(way, "layer").and_then(|v| v.parse::<f64>().ok()).is_some_and(|v| if up { v > 0. } else { v < 0. });
    let mut found = match kind {
        Kind::Plain => vec![],
        Kind::BusBay(side) => vec![("bus_bay", Some(side))],
        Kind::Bridge => vec![("bridge", Some("yes")), ("tunnel", None), ("layer", Some("1"))],
        Kind::Tunnel => vec![("tunnel", Some("yes")), ("bridge", None), ("layer", Some("-1"))],
    };
    found.retain(|(key, value)| match *key {
        "layer" => !level(kind == Kind::Bridge),
        // Such as bridge=viaduct.
        "bridge" | "tunnel" if value.is_some() => tag(way, key).is_none_or(|v| v == "no"),
        _ => tag(way, key) != *value,
    });
    found
}

/// Splits a way at two points and says what the piece between them is, in one undo step. Relations keep all
/// parts, the routes in the order they pass them. Of a closed way the shorter part is the piece.
/// It runs on the interface's thread: it reads one way and the relations it is in.
pub fn cut(editor: &mut Editor, points: [At; 2], kind: Kind) -> Result<(ObjectId, Notes), String> {
    let way = between(&editor.document().snapshot, points)?;
    editor.together(|editor| {
        let [a, b] = place(editor, way, points)?;
        let data = &editor.document().snapshot;
        let all = data.way_nodes(way);
        let (i, j) = (index(all, a)?, index(all, b)?);
        let (i, j) = (i.min(j), i.max(j));
        let last = all.len().saturating_sub(1);
        let closed = all.first() == all.last();
        let inner = all.get(i..=j).ok_or("The road changed. Click again.")?.to_vec();
        let mut piece = inner;
        if closed {
            let far = along(data, all).ok_or("Not all nodes of the way are loaded")?;
            let at = |i: usize| far.get(i).copied().unwrap_or_default();
            if at(j) - at(i) > at(last) / 2. {
                piece = all.get(j..last).into_iter().chain(all.get(..=i)).flatten().copied().collect();
            }
        }
        let cuts: Vec<usize> = [i, j].into_iter().filter(|at| closed || *at > 0 && *at < last).collect();
        if cuts.is_empty() && kind == Kind::Plain {
            return Err("These are the ends of the way already".into());
        }
        let mut unsure = 0;
        let mut found = way;
        if !cuts.is_empty() {
            let mut visits = editor.cuts_preview(way, &cuts)?;
            unsure = directions(data, &mut visits).len();
            let known: Vec<i64> = ways(data, At::Node(a));
            editor.geometry(Operation::Cuts { way, at: cuts, visits })?;
            let data = &editor.document().snapshot;
            let part = |id: &i64| (*id == way || !known.contains(id)) && data.way_nodes(*id) == piece;
            found = ways(data, At::Node(a)).into_iter().find(part).ok_or("The piece wasn't found")?;
        }
        let id = ObjectId::Way(found);
        let object = editor.document().snapshot.live(id).ok_or("The piece wasn't found")?;
        let edits: Vec<Edit> =
            tags(object, kind).into_iter().map(|(key, value)| Edit::Tag(id, key.into(), value.map(Into::into))).collect();
        editor.apply(edits)?;
        let notes = vec![("Routes that have the parts of the road in an order that needs a look", unsure)];
        Ok((id, notes.into_iter().filter(|(_, n)| *n > 0).collect()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::model::Element;
    use rustgis_data::osm::xml;

    /// Way 10 has nodes 1 to 4, 11 goes on from it, 12 is a ring and 13 a building.
    fn editor(extra: &str) -> Result<Editor, String> {
        let mut text = String::from("<osm version='0.6'>");
        (1..=6).for_each(|n| text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>"));
        text += "<node id='7' lat='0.001' lon='0.006'/><node id='8' lat='0.001' lon='0.005'/>
            <way id='10'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><tag k='highway' v='primary'/></way>
            <way id='11'><nd ref='4'/><nd ref='5'/><tag k='highway' v='primary'/></way>
            <way id='12'><nd ref='5'/><nd ref='6'/><nd ref='7'/><nd ref='8'/><nd ref='5'/><tag k='highway' v='service'/></way>
            <way id='13'><nd ref='7'/><nd ref='8'/><tag k='building' v='yes'/></way>";
        text += extra;
        text += "</osm>";
        Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    fn text(e: &Editor) -> Result<Vec<u8>, String> {
        xml::write(e.document()).map_err(|e| e.to_string())
    }

    fn node(id: i64) -> At {
        At::Node(NodeId(id))
    }

    fn edge(e: &Editor, way: i64, index: usize, t: f64) -> Result<At, String> {
        EdgeSnap::new(&e.document().snapshot, way, index, t).map(At::Edge)
    }

    fn has(e: &Editor, id: ObjectId, tags: &[(&str, &str)]) -> bool {
        e.document().snapshot.live(id).is_some_and(|o| o.tags.len() == tags.len() && tags.iter().all(|(k, v)| is(o, k, v)))
    }

    #[test]
    fn the_piece_is_tagged_in_one_step_whichever_point_is_first() -> Result<(), String> {
        for turned in [false, true] {
            let mut e = editor("")?;
            let before = text(&e)?;
            let mut points = [node(2), node(3)];
            if turned {
                points.reverse();
            }
            let (id, notes) = cut(&mut e, points, Kind::Bridge)?;
            let data = &e.document().snapshot;
            assert_eq!(data.way_nodes(10), [1, 2].map(NodeId));
            let ObjectId::Way(piece) = id else { return Err("Expected a way".into()) };
            assert_eq!(data.way_nodes(piece), [2, 3].map(NodeId));
            assert!(has(&e, id, &[("highway", "primary"), ("bridge", "yes"), ("layer", "1")]) && notes.is_empty());
            assert!(has(&e, ObjectId::Way(10), &[("highway", "primary")]));
            assert!(e.undo() && text(&e)? == before && !e.undo());
        }
        Ok(())
    }

    #[test]
    fn two_points_between_the_same_nodes() -> Result<(), String> {
        for order in [[0.75, 0.25], [0.25, 0.75]] {
            let mut e = editor("")?;
            let before = text(&e)?;
            let points = [edge(&e, 10, 1, order[0])?, edge(&e, 10, 1, order[1])?];
            let (id, _) = cut(&mut e, points, Kind::BusBay("right"))?;
            let ObjectId::Way(piece) = id else { return Err("Expected a way".into()) };
            let data = &e.document().snapshot;
            let lon = |n: &NodeId| match data.live(ObjectId::Node(*n)).map(|o| &o.element) {
                Some(Element::Node { position: Some(p), .. }) => p.lon_e7,
                _ => 0,
            };
            assert_eq!(data.way_nodes(piece).iter().map(lon).collect::<Vec<_>>(), [22_500, 27_500]);
            assert_eq!(data.way_nodes(10).len(), 3);
            assert!(has(&e, id, &[("highway", "primary"), ("bus_bay", "right")]));
            assert!(e.undo() && text(&e)? == before && !e.undo());
        }
        Ok(())
    }

    #[test]
    fn a_piece_at_the_end_needs_one_split_and_a_whole_way_none() -> Result<(), String> {
        let mut e = editor("")?;
        let points = [node(4), edge(&e, 10, 2, 0.5)?];
        let (id, _) = cut(&mut e, points, Kind::Tunnel)?;
        assert!(has(&e, id, &[("highway", "primary"), ("tunnel", "yes"), ("layer", "-1")]));
        assert_eq!(e.document().snapshot.way_nodes(10).len(), 4);
        assert!(cut(&mut e, [node(4), node(5)], Kind::Plain).is_err());
        let (id, _) = cut(&mut e, [node(4), node(5)], Kind::Tunnel)?;
        assert!(id == ObjectId::Way(11) && has(&e, id, &[("highway", "primary"), ("tunnel", "yes"), ("layer", "-1")]));
        // What it is now replaces what it was, and a kind of bridge stays.
        cut(&mut e, [node(4), node(5)], Kind::Bridge)?;
        assert!(has(&e, id, &[("highway", "primary"), ("bridge", "yes"), ("layer", "1")]));
        e.apply([("bridge", "viaduct"), ("layer", "2")].map(|(k, v)| Edit::Tag(id, k.into(), Some(v.into()))))?;
        cut(&mut e, [node(4), node(5)], Kind::Bridge)?;
        assert!(has(&e, id, &[("highway", "primary"), ("bridge", "viaduct"), ("layer", "2")]));
        Ok(())
    }

    #[test]
    fn routes_keep_the_parts_in_their_order() -> Result<(), String> {
        let route = |id: i64, ways: &[i64]| {
            let members: String = ways.iter().map(|w| format!("<member type='way' ref='{w}' role=''/>")).collect();
            format!("<relation id='{id}'>{members}<tag k='type' v='route'/><tag k='route' v='bus'/></relation>")
        };
        let mut e = editor(&[route(90, &[10, 11]), route(91, &[11, 10]), route(92, &[10])].concat())?;
        let (_, notes) = cut(&mut e, [node(2), node(3)], Kind::Plain)?;
        let members = |id: i64| match e.document().snapshot.live(ObjectId::Relation(id)).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => members.iter().map(|m| m.target).collect(),
            _ => vec![],
        };
        assert_eq!(members(90), [10, -1, -2, 11].map(ObjectId::Way));
        assert_eq!(members(91), [11, -2, -1, 10].map(ObjectId::Way));
        assert_eq!(members(92).len(), 3);
        assert!(matches!(notes[..], [(_, 1)]), "alone, its direction isn't known: {notes:?}");
        Ok(())
    }

    #[test]
    fn of_a_ring_it_is_the_shorter_part() -> Result<(), String> {
        for points in [[node(5), node(8)], [node(6), node(5)]] {
            let mut e = editor("")?;
            let (id, _) = cut(&mut e, points, Kind::Bridge)?;
            let ObjectId::Way(piece) = id else { return Err("Expected a way".into()) };
            assert_eq!(e.document().snapshot.way_nodes(piece).len(), 2, "{points:?}");
            assert!(has(&e, id, &[("highway", "service"), ("bridge", "yes"), ("layer", "1")]));
        }
        Ok(())
    }

    #[test]
    fn what_cannot_be_cut_changes_nothing() -> Result<(), String> {
        let odd = "<relation id='95'><member type='way' ref='10' role='x'/><tag k='type' v='odd'/></relation>";
        let mut e = editor(odd)?;
        let before = text(&e)?;
        let on = edge(&e, 10, 0, 0.5)?;
        for points in [[on, on], [node(1), node(5)], [node(2), node(7)], [on, node(3)]] {
            assert!(cut(&mut e, points, Kind::Bridge).is_err(), "{points:?}");
            assert!(text(&e)? == before && !e.undo(), "{points:?}");
        }
        let building = edge(&e, 13, 0, 0.5)?;
        assert!(ways(&e.document().snapshot, building).is_empty());
        Ok(())
    }
}
