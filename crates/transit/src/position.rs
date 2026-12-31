//! A stop position where the mapper points, and the road split there where a route ends. See
//! doc/PTTOOLS.md. Written from the public description of PT Assistant, not its code.
use crate::check::{is, is_platform, live, tag};
use crate::line::Notes;
use crate::stop::{VEHICLES, serves};
use rustgis_data::osm::model::{Element, Member, NodeId, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::{Mode, Spot, along, passage, places};
use rustgis_osm_editor::edit::{EdgeSnap, Edit, Editor, Operation, Visit};
use std::collections::BTreeSet;

/// How far along the road the last stop of a route may be from the new stop position, in metres. A
/// platform can be long, and its middle is not where the vehicle stops.
const END: f64 = 60.;
/// How far beyond it another stop may be and still be the same one.
const SAME: f64 = 30.;

/// Where it goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    Node(NodeId),
    /// A new node on a road.
    Edge(EdgeSnap),
}

const MODES: [Mode; 9] =
    [Mode::Bus, Mode::Coach, Mode::Trolleybus, Mode::ShareTaxi, Mode::Tram, Mode::LightRail, Mode::Subway, Mode::Train, Mode::Monorail];

pub(crate) fn vehicle(mode: Mode) -> Option<&'static str> {
    Some(match mode {
        Mode::Bus => "bus",
        Mode::Coach => "coach",
        Mode::Trolleybus => "trolleybus",
        Mode::ShareTaxi => "share_taxi",
        Mode::Tram => "tram",
        Mode::LightRail => "light_rail",
        Mode::Subway => "subway",
        Mode::Train => "train",
        Mode::Monorail => "monorail",
        _ => return None,
    })
}

/// What stops on a way, as far as the way tells: the first that may use it. `None` for what isn't a
/// road or a track for public transport.
pub(crate) fn runs_on(way: &Object) -> Option<Mode> {
    MODES.into_iter().find(|mode| passage(way, *mode).any().open()).filter(|_| !is_platform(way))
}

/// Whether a stop position can be on this object.
pub fn suits(way: &Object) -> bool {
    runs_on(way).is_some()
}

pub(crate) fn nodes(data: &Snapshot, way: i64) -> &[NodeId] {
    match live(data, ObjectId::Way(way)).map(|o| &o.element) {
        Some(Element::Way { nodes, .. }) => nodes,
        _ => &[],
    }
}

/// The roads and tracks through a node, each once.
fn roads(data: &Snapshot, node: NodeId) -> BTreeSet<i64> {
    (data.parents(ObjectId::Node(node)))
        .filter_map(|p| match p.parent {
            ObjectId::Way(way) => live(data, p.parent).filter(|o| suits(o)).map(|_| way),
            _ => None,
        })
        .collect()
}

/// Whether a stop position can be on this node.
pub fn suits_node(data: &Snapshot, node: NodeId) -> bool {
    !roads(data, node).is_empty()
}

/// The members of a relation that are its path, by slot. Not the platforms.
pub(crate) fn path(data: &Snapshot, members: &[Member]) -> Vec<(usize, i64)> {
    (members.iter().enumerate())
        .filter_map(|(slot, m)| match m.target {
            ObjectId::Way(way) => {
                let platform =
                    m.role.as_deref().is_some_and(|r| r.starts_with("platform")) || live(data, m.target).is_some_and(is_platform);
                (!platform).then_some((slot, way))
            }
            _ => None,
        })
        .collect()
}

/// The end of `way` that another way joins, when it is plain which.
fn joined(data: &Snapshot, way: i64, other: Option<i64>) -> Option<NodeId> {
    let (own, other) = (nodes(data, way), nodes(data, other?));
    let (first, last) = (*own.first()?, *own.last()?);
    match (other.contains(&first), other.contains(&last)) {
        (true, false) => Some(first),
        (false, true) => Some(last),
        _ => None,
    }
}

/// A way of a route before or after it, by its place in the path.
fn beside(path: &[(usize, i64)], at: usize, after: bool) -> Option<i64> {
    let other = if after { at.checked_add(1)? } else { at.checked_sub(1)? };
    path.get(other).map(|(_, way)| *way)
}

/// Whether the member at `at` of the path runs against the order of its nodes.
fn against(data: &Snapshot, path: &[(usize, i64)], at: usize) -> Option<bool> {
    let (_, way) = *path.get(at)?;
    let first = *nodes(data, way).first()?;
    // It comes in at the end it shares with the way before, and leaves by that with the way after.
    let enters = joined(data, way, beside(path, at, false)).map(|n| n != first);
    let leaves = joined(data, way, beside(path, at, true)).map(|n| n == first);
    match (enters, leaves) {
        (Some(a), Some(b)) => (a == b).then_some(a),
        (one, other) => one.or(other),
    }
}

/// A route that ends on the way, and at the new stop.
struct End {
    route: i64,
    /// The member, and the end of the way where the route goes on.
    slot: usize,
    goes_on: NodeId,
}

/// The routes that end at the node at `index` of `way`, and those that end on the way without it being
/// known on which part. Only those of a vehicle that stops there: a tram goes on past a bus stop.
fn ends(data: &Snapshot, way: i64, index: usize) -> (Vec<End>, BTreeSet<i64>) {
    let (mut found, mut unknown) = (vec![], BTreeSet::new());
    let own = nodes(data, way);
    let Some(far) = along(data, own) else { return (found, unknown) };
    let Some(here) = far.get(index).copied() else { return (found, unknown) };
    let Some(stop) = own.get(index).and_then(|n| live(data, ObjectId::Node(*n))) else { return (found, unknown) };
    let routes: BTreeSet<i64> = (data.parents(ObjectId::Way(way)))
        .filter_map(|p| match p.parent {
            ObjectId::Relation(id) => Some(id),
            _ => None,
        })
        .collect();
    for route in routes {
        let Some(object) = live(data, ObjectId::Relation(route)).filter(|o| is(o, "type", "route")) else { continue };
        let mode = tag(object, "route").and_then(Mode::of_route).filter(|m| m.public_transport());
        if !mode.and_then(vehicle).is_some_and(|v| serves(stop, v)) {
            continue;
        }
        let Element::Relation { members, .. } = &object.element else { continue };
        let path = path(data, members);
        let last = path.len().saturating_sub(1);
        let mut stops = None;
        for at in BTreeSet::from([0, last]) {
            let Some((slot, _)) = path.get(at).copied().filter(|(_, w)| *w == way) else { continue };
            // Where the stops are along the way, for this visit of it.
            let Ok(stops) = stops.get_or_insert_with(|| places(data, route)) else {
                // Without its stops it would seem to end at the new one.
                unknown.insert(route);
                continue;
            };
            let spots = |stop: &rustgis_data::osm::pt::Placed| -> Vec<f64> {
                let place = |spot: Spot| {
                    let a = far.get(spot.index)?;
                    Some(a + far.get(spot.index + 1).map_or(0., |b| (b - a) * spot.t))
                };
                stop.places.iter().filter(|p| p.slot == Some(slot)).filter_map(|p| place(p.spot)).collect()
            };
            let end = if at == 0 { stops.first() } else { stops.last() };
            if let Some(end) = end {
                if end.places.is_empty() {
                    // It is on another road, or it can't be told where.
                    unknown.insert(route);
                    continue;
                }
                // Else this is a stop on the way there, or of another line.
                if !spots(end).iter().any(|m| (m - here).abs() <= END) {
                    continue;
                }
            }
            let Some(goes_on) = (path.len() > 1).then(|| joined(data, way, beside(&path, at, at == 0))).flatten() else {
                unknown.insert(route);
                continue;
            };
            let beyond = |m: f64| if own.first() == Some(&goes_on) { m > here + SAME } else { m < here - SAME };
            if !stops.iter().flat_map(spots).any(beyond) {
                found.push(End { route, slot, goes_on });
            }
        }
    }
    (found, unknown)
}

/// Says for each visit of a way that is split in which direction the route passes it, by the ways beside
/// it. Gives the routes where that isn't plain.
pub(crate) fn directions(data: &Snapshot, visits: &mut [Visit]) -> BTreeSet<i64> {
    let mut unsure = BTreeSet::new();
    let mut paths: Option<(i64, Vec<(usize, i64)>)> = None;
    for visit in visits.iter_mut().filter(|v| v.backward.is_none()) {
        if paths.as_ref().is_none_or(|(route, _)| *route != visit.relation) {
            let Some(Element::Relation { members, .. }) = live(data, ObjectId::Relation(visit.relation)).map(|o| &o.element) else {
                continue;
            };
            paths = Some((visit.relation, path(data, members)));
        }
        let known = paths.as_ref().and_then(|(_, path)| {
            let at = path.iter().position(|(slot, _)| *slot == visit.index)?;
            against(data, path, at)
        });
        if known.is_none() {
            unsure.insert(visit.relation);
        }
        visit.backward = Some(known.unwrap_or(false));
    }
    unsure
}

/// Splits `way` at the node when a route ends there, and takes the part beyond it out of those routes.
/// Other routes and relations keep both parts.
fn split(editor: &mut Editor, way: i64, node: NodeId, count: &mut Count) -> Result<(), String> {
    let data = &editor.document().snapshot;
    let all = nodes(data, way);
    let mut found = all.iter().enumerate().filter(|(_, n)| **n == node).map(|(i, _)| i);
    // Passed twice, there is no one place to split it.
    let (Some(index), None) = (found.next(), found.next()) else { return Ok(()) };
    if index == 0 || index + 1 >= all.len() || all.first() == all.last() {
        return Ok(());
    }
    let first = all.first().copied();
    let (ends, unknown) = ends(data, way, index);
    count.unknown.extend(unknown);
    if ends.is_empty() {
        return Ok(());
    }
    let Ok(mut visits) = editor.split_preview(way, index) else {
        count.refused += 1;
        return Ok(());
    };
    let unsure = directions(data, &mut visits);
    // Each visit before a member makes one more member of it.
    let before = |end: &End| visits.iter().filter(|v| v.relation == end.route && v.index < end.slot).count();
    let mut cuts: Vec<(i64, usize, bool)> =
        ends.iter().map(|end| (end.route, end.slot + before(end), first == Some(end.goes_on))).collect();
    // From the end, so that the slots before stay what they are.
    cuts.sort_unstable_by(|a, b| b.cmp(a));
    let new = editor.geometry(Operation::RouteSplit { way, at: index, visits })?;
    let data = &editor.document().snapshot;
    let mut edits = vec![];
    for (relation, slot, keeps_first) in cuts {
        let beyond = if keeps_first { new } else { ObjectId::Way(way) };
        let Some(Element::Relation { members, .. }) = live(data, ObjectId::Relation(relation)).map(|o| &o.element) else { continue };
        let at = (slot..=slot + 1).find(|at| members.get(*at).is_some_and(|m| m.target == beyond)).ok_or("The route changed")?;
        edits.push(Edit::RemoveMember { relation, at });
    }
    count.split += 1;
    count.routes += ends.iter().map(|e| e.route).collect::<BTreeSet<_>>().len();
    count.unsure += unsure.len();
    editor.apply(edits)?;
    Ok(())
}

#[derive(Default)]
struct Count {
    split: usize,
    routes: usize,
    /// The routes, as one can end on several of the roads.
    unknown: BTreeSet<i64>,
    refused: usize,
    unsure: usize,
}

/// Makes a stop position, in one undo step. It is for the vehicle of `route`, the one being edited, or
/// else for what runs on the road. Where it is the end of a route that goes on along the road, the road is
/// split. Gives the node, and what to tell about it.
/// It runs on the interface's thread: it reads the ways at the node and the routes that end on them.
pub fn add(editor: &mut Editor, at: At, route: Option<i64>) -> Result<(NodeId, Notes), String> {
    editor.together(|editor| {
        let node = match at {
            At::Node(node) => node,
            At::Edge(edge) => match editor.geometry(Operation::SnapPoint(edge))? {
                ObjectId::Node(node) => node,
                _ => return Err("The road changed. Click again.".into()),
            },
        };
        let data = &editor.document().snapshot;
        let id = ObjectId::Node(node);
        let object = live(data, id).ok_or("The node is gone. Click again.")?;
        if is_platform(object) {
            return Err("This node is a platform. Use Customize stop to change what it is.".into());
        }
        let ways = roads(data, node);
        let on = |mode: Mode| ways.iter().filter_map(|w| live(data, ObjectId::Way(*w))).any(|w| passage(w, mode).any().open());
        let of_route = route.and_then(|r| tag(live(data, ObjectId::Relation(r))?, "route")).and_then(Mode::of_route).filter(|m| on(*m));
        let mode = of_route
            .or_else(|| ways.iter().find_map(|w| runs_on(live(data, ObjectId::Way(*w))?)))
            .ok_or("A stop position has to be on a road or a track for public transport")?;
        let mut edits = vec![];
        if !is(object, "public_transport", "stop_position") {
            edits.push(Edit::Tag(id, "public_transport".into(), Some("stop_position".into())));
        }
        let any = VEHICLES.iter().any(|v| is(object, v, "yes"));
        let mut refused = 0;
        if let Some(key) = vehicle(mode).filter(|_| of_route.is_some() || !any) {
            match tag(object, key) {
                None => edits.push(Edit::Tag(id, key.into(), Some("yes".into()))),
                Some("yes") => {}
                Some(_) => refused = 1,
            }
        }
        editor.apply(edits)?;
        let mut count = Count::default();
        for way in ways {
            split(editor, way, node, &mut count)?;
        }
        let notes: Notes = vec![
            ("Roads split at the stop", count.split),
            ("Routes that now end at the stop, without the rest of the road", count.routes),
            ("Routes that end on this road, not split as it isn't known which part they use", count.unknown.len()),
            ("Routes that have both parts of the road, in an order that needs a look", count.unsure),
            ("Roads not split, as they are in a relation that can't follow", count.refused),
            ("Vehicle tags left as they are, as they have another value", refused),
        ];
        Ok((node, notes.into_iter().filter(|(_, n)| *n > 0).collect()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::xml;

    /// Way 10 runs east for 222 m, 11 and 12 on from it. 0.0001° is 11.1 m.
    const ROADS: &str = r#"
        <node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="0.001"/><node id="3" lat="0" lon="0.002"/>
        <node id="4" lat="0" lon="0.003"/><node id="5" lat="0" lon="0.004"/>
        <way id="10"><nd ref="1"/><nd ref="2"/><nd ref="3"/><tag k="highway" v="primary"/></way>
        <way id="11"><nd ref="3"/><nd ref="4"/><tag k="highway" v="primary"/></way>
        <way id="12"><nd ref="4"/><nd ref="5"/><tag k="highway" v="primary"/></way>"#;

    fn editor(extra: &str) -> Result<Editor, String> {
        let text = format!("<osm version='0.6'>{ROADS}{extra}</osm>");
        Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    fn route(id: i64, mode: &str, members: &[i64]) -> String {
        // Nodes are below 10 or above 20, the ways between.
        let member = |n: &i64| match n {
            10..20 => format!("<member type='way' ref='{n}' role=''/>"),
            _ => format!("<member type='node' ref='{n}' role='platform'/>"),
        };
        let members: String = members.iter().map(member).collect();
        format!("<relation id='{id}'>{members}<tag k='type' v='route'/><tag k='route' v='{mode}'/></relation>")
    }

    fn platform(id: i64, lon: &str) -> String {
        format!("<node id='{id}' lat='0.00005' lon='{lon}'><tag k='public_transport' v='platform'/></node>")
    }

    fn ways(e: &Editor, relation: i64) -> Vec<i64> {
        let Some(Element::Relation { members, .. }) = live(&e.document().snapshot, ObjectId::Relation(relation)).map(|o| &o.element) else {
            return vec![];
        };
        members.iter().filter_map(|m| if let ObjectId::Way(w) = m.target { Some(w) } else { None }).collect()
    }

    fn tags(e: &Editor, node: NodeId) -> Vec<String> {
        live(&e.document().snapshot, ObjectId::Node(node)).map_or(vec![], |o| o.tags.iter().map(|(k, v)| format!("{k}={v}")).collect())
    }

    const TWO: At = At::Node(NodeId(2));

    #[test]
    fn a_node_or_an_edge_gets_the_tags_in_one_step() -> Result<(), String> {
        let mut e = editor("")?;
        let before = xml::write(e.document()).map_err(|e| e.to_string())?;
        let (node, notes) = add(&mut e, TWO, None)?;
        assert_eq!((node, tags(&e, node)), (NodeId(2), vec!["public_transport=stop_position".into(), "bus=yes".into()]));
        assert!(notes.is_empty());
        assert!(e.undo() && xml::write(e.document()).map_err(|e| e.to_string())? == before && !e.undo());
        let edge = EdgeSnap::new(&e.document().snapshot, 10, 0, 0.5)?;
        let (node, _) = add(&mut e, At::Edge(edge), None)?;
        assert_eq!(nodes(&e.document().snapshot, 10), [NodeId(1), node, NodeId(2), NodeId(3)]);
        assert_eq!(tags(&e, node), ["public_transport=stop_position", "bus=yes"]);
        assert!(e.undo() && xml::write(e.document()).map_err(|e| e.to_string())? == before && !e.undo());
        Ok(())
    }

    #[test]
    fn the_vehicle_is_that_of_the_route_or_of_the_road() -> Result<(), String> {
        let extra = r#"<node id="6" lat="1" lon="0"/><node id="7" lat="1" lon="1"/>
            <node id="8" lat="2" lon="0"><tag k="public_transport" v="platform"/></node><node id="9" lat="2" lon="1"/>
            <way id="13"><nd ref="6"/><nd ref="7"/><tag k="railway" v="tram"/></way>
            <way id="14"><nd ref="8"/><nd ref="9"/><tag k="highway" v="primary"/></way>
            <way id="15"><nd ref="9"/><nd ref="8"/><tag k="building" v="yes"/></way>"#;
        let extra = format!("{extra}{}{}", route(90, "trolleybus", &[10, 11]), route(91, "tram", &[13]));
        let mut e = editor(&extra)?;
        add(&mut e, At::Node(NodeId(6)), None)?;
        assert_eq!(tags(&e, NodeId(6)), ["public_transport=stop_position", "tram=yes"]);
        add(&mut e, At::Node(NodeId(3)), Some(90))?;
        assert_eq!(tags(&e, NodeId(3)), ["public_transport=stop_position", "trolleybus=yes"]);
        // A tram can't be on a road, whatever route is open. What is there stays.
        add(&mut e, At::Node(NodeId(3)), Some(91))?;
        assert_eq!(tags(&e, NodeId(3)), ["public_transport=stop_position", "trolleybus=yes"]);
        let before = xml::write(e.document()).map_err(|e| e.to_string())?;
        assert!(add(&mut e, At::Node(NodeId(8)), None).is_err_and(|e| e.contains("platform")));
        assert!(xml::write(e.document()).map_err(|e| e.to_string())? == before);
        let mut e = editor(r#"<node id="6" lat="1" lon="0"/>"#)?;
        assert!(add(&mut e, At::Node(NodeId(6)), None).is_err_and(|e| e.contains("road")));
        Ok(())
    }

    /// Route 90 ends on way 10, 91 comes the other way, 92 passes and a restriction starts there.
    #[test]
    fn the_road_is_split_where_a_route_ends() -> Result<(), String> {
        let extra = [
            platform(21, "0.0011"),
            platform(22, "0.0038"),
            "<node id='6' lat='0' lon='-0.001'/><way id='13'><nd ref='6'/><nd ref='1'/><tag k='highway' v='primary'/></way>".into(),
            route(90, "bus", &[21, 22, 10, 11, 12]),
            route(91, "bus", &[22, 21, 12, 11, 10]),
            route(92, "bus", &[13, 10, 11]),
            route(93, "bus", &[11, 10, 13]),
            "<relation id='94'><member type='way' ref='10' role='from'/><member type='node' ref='3' role='via'/><member type='way' ref='11' role='to'/><tag k='type' v='restriction'/><tag k='restriction' v='no_u_turn'/></relation>".into(),
        ]
        .concat();
        let mut e = editor(&extra)?;
        let before = xml::write(e.document()).map_err(|e| e.to_string())?;
        let (_, notes) = add(&mut e, TWO, Some(90))?;
        let data = &e.document().snapshot;
        assert_eq!((nodes(data, 10), nodes(data, -1)), (&[NodeId(1), NodeId(2)][..], &[NodeId(2), NodeId(3)][..]));
        assert_eq!((ways(&e, 90), ways(&e, 91)), (vec![-1, 11, 12], vec![12, 11, -1]));
        assert_eq!((ways(&e, 92), ways(&e, 93)), (vec![13, 10, -1, 11], vec![11, -1, 10, 13]));
        assert_eq!(ways(&e, 94), [-1, 11]);
        assert_eq!(notes.iter().map(|(_, n)| *n).collect::<Vec<_>>(), [1, 2]);
        assert!(e.undo() && xml::write(e.document()).map_err(|e| e.to_string())? == before && !e.undo());
        Ok(())
    }

    #[test]
    fn a_road_the_route_still_needs_is_not_split() -> Result<(), String> {
        for (why, extra) in [
            ("another stop beyond", [platform(21, "0.0002"), platform(22, "0.0011"), route(90, "bus", &[21, 22, 10, 11])].concat()),
            ("the end stop far along", [platform(21, "0.0018"), route(90, "bus", &[21, 10, 11])].concat()),
            ("the end stop on another way", [platform(21, "0.0025"), route(90, "bus", &[21, 10, 11])].concat()),
            ("in the middle", route(90, "bus", &[12, 10, 11])),
            ("a hiking route", route(90, "hiking", &[10, 11])),
        ] {
            let mut e = editor(&extra)?;
            let (_, notes) = add(&mut e, TWO, None)?;
            assert!(notes.is_empty() && nodes(&e.document().snapshot, 10).len() == 3, "{why}: {notes:?}");
        }
        Ok(())
    }

    #[test]
    fn what_cannot_be_decided_is_told_and_left() -> Result<(), String> {
        // Alone, or next to a way that doesn't join it.
        for members in [&[10][..], &[10, 12], &[10, 12, 10]] {
            let mut e = editor(&route(90, "bus", members))?;
            let (_, notes) = add(&mut e, TWO, None)?;
            assert_eq!(ways(&e, 90), members);
            assert!(notes.iter().any(|(t, n)| t.contains("which part") && *n == 1), "{notes:?}");
        }
        // Its stops can't be read. With them it isn't split either, as its first stop is on the other part.
        let stops = [platform(21, "0.0018"), route(90, "bus", &[21, 10, 11])].concat();
        let twice = stops.replacen("<tag k='type' v='route'/>", &"<tag k='type' v='route'/>".repeat(2), 1);
        let mut e = editor(&twice)?;
        let (_, notes) = add(&mut e, TWO, None)?;
        assert_eq!((ways(&e, 90), nodes(&e.document().snapshot, 10).len()), (vec![10, 11], 3));
        assert!(matches!(notes[..], [(t, 1)] if t.contains("which part")), "{notes:?}");
        // The last stop is on a road that isn't in the route.
        let away =
            "<node id='7' lat='0.01' lon='0'><tag k='public_transport' v='stop_position'/></node><node id='8' lat='0.01' lon='0.001'/>
            <way id='14'><nd ref='7'/><nd ref='8'/><tag k='highway' v='primary'/></way>";
        let stop = route(90, "bus", &[10, 11]).replacen("<member", "<member type='node' ref='7' role='stop'/><member", 1);
        let mut e = editor(&[away, &stop].concat())?;
        let (_, notes) = add(&mut e, TWO, None)?;
        assert_eq!((ways(&e, 90), nodes(&e.document().snapshot, 10).len()), (vec![10, 11], 3));
        assert!(matches!(notes[..], [(t, 1)] if t.contains("which part")), "{notes:?}");
        // A relation of a kind that isn't known.
        let odd = "<relation id='95'><member type='way' ref='10' role='x'/><tag k='type' v='odd'/></relation>";
        let mut e = editor(&[&route(90, "bus", &[10, 11]), odd].concat())?;
        let (_, notes) = add(&mut e, TWO, None)?;
        assert_eq!((ways(&e, 90), notes.len()), (vec![10, 11], 1));
        assert_eq!(tags(&e, NodeId(2)).len(), 2, "the stop is there all the same");
        Ok(())
    }

    /// A round trip starts and ends on the same way: each end loses its own part.
    #[test]
    fn a_way_that_is_both_ends_loses_the_rest_at_both() -> Result<(), String> {
        let mut e = editor(&route(90, "bus", &[10, 11, 12, 11, 10]))?;
        add(&mut e, TWO, None)?;
        assert_eq!(ways(&e, 90), [-1, 11, 12, 11, -1]);
        Ok(())
    }

    #[test]
    fn a_platform_is_refused_however_it_is_tagged() -> Result<(), String> {
        for key in ["public_transport", "highway", "railway"] {
            let mut e = editor("")?;
            e.apply([Edit::Tag(ObjectId::Node(NodeId(2)), key.into(), Some("platform".into()))])?;
            assert!(add(&mut e, TWO, None).is_err_and(|e| e.contains("platform")), "{key}");
            assert_eq!(tags(&e, NodeId(2)), [format!("{key}=platform")]);
        }
        Ok(())
    }

    #[test]
    fn a_vehicle_that_is_refused_stays_so() -> Result<(), String> {
        let mut e = editor(&route(90, "bus", &[12]))?;
        e.apply([Edit::Tag(ObjectId::Node(NodeId(2)), "bus".into(), Some("no".into()))])?;
        let (node, notes) = add(&mut e, TWO, Some(90))?;
        assert_eq!((tags(&e, node), notes.len()), (vec!["bus=no".into(), "public_transport=stop_position".into()], 1));
        Ok(())
    }

    /// A tram and a bus share the road, and both routes end on it.
    #[test]
    fn a_stop_ends_only_the_routes_of_its_vehicle() -> Result<(), String> {
        let mut e = editor(&[route(90, "bus", &[10, 11]), route(91, "tram", &[10, 11])].concat())?;
        let rails = [10, 11].map(|way| Edit::Tag(ObjectId::Way(way), "railway".into(), Some("tram".into())));
        e.apply(rails)?;
        let (node, _) = add(&mut e, TWO, Some(91))?;
        assert!(tags(&e, node).contains(&"tram=yes".into()));
        // The bus still has both parts of the road.
        assert_eq!((ways(&e, 91).len(), ways(&e, 90).len()), (2, 3));
        Ok(())
    }
}
