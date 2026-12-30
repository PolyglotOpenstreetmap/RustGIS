//! A roundabout drawn as one way, split where the routes enter and leave it, so that each route has only
//! the parts it drives. See doc/PTTOOLS.md. Written from the public description of PT Assistant, not its
//! code.
use crate::check::{is, live, tag};
use crate::line::Notes;
use crate::position::{nodes, path};
use crate::travel::{Drive, travel};
use rustgis_data::osm::model::{Element, Member, NodeId, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::{Direction, Mode, passage, route_stops};
use rustgis_osm_editor::edit::{Edit, Editor, Operation};
use std::collections::{BTreeMap, BTreeSet};

/// Whether this is a closed road that is driven one way round.
pub fn suits(way: &Object) -> bool {
    let Element::Way { nodes, .. } = &way.element else { return false };
    let open = passage(way, Mode::Bus);
    nodes.len() > 3
        && nodes.first() == nodes.last()
        && tag(way, "highway").is_some()
        && !is(way, "area", "yes")
        && (matches!(tag(way, "junction"), Some("roundabout" | "circular")) || open.forward.open() != open.backward.open())
}

/// The most members a relation can have in OSM.
const MEMBERS: usize = 32_000;

/// How a route drives the way, for each visit of it by slot. Nothing for a visit where that isn't plain.
fn drives(data: &Snapshot, route: i64, way: i64) -> BTreeMap<usize, Drive> {
    let id = ObjectId::Relation(route);
    let mode = live(data, id).and_then(|o| tag(o, "route")).and_then(Mode::of_route).unwrap_or(Mode::Bus);
    let (Ok(stops), Some(Element::Relation { members, .. })) = (route_stops(data, route), live(data, id).map(|o| &o.element)) else {
        return BTreeMap::new();
    };
    let path = path(data, members);
    // Next to a way that isn't loaded, where it is entered or left isn't known.
    let loaded = |at: Option<usize>| at.and_then(|at| path.get(at)).is_some_and(|(_, way)| !nodes(data, *way).is_empty());
    let known: BTreeSet<usize> = (path.iter().enumerate())
        .filter(|(at, (_, id))| *id == way && loaded(at.checked_sub(1)) && loaded(at.checked_add(1)))
        .map(|(_, (slot, _))| *slot)
        .collect();
    let travel = travel(data, &stops, mode);
    (travel.ways.iter().zip(&travel.drives))
        .filter(|(w, _)| w.id == way && known.contains(&w.slot))
        .filter_map(|(w, drive)| drive.map(|d| (w.slot, d)))
        .collect()
}

/// The parts driven, as places in the list of cuts: part `i` goes from cut `i` to the next.
fn parts(cuts: &[usize], drive: Drive, last: usize) -> Option<Vec<usize>> {
    let place = |node: usize| cuts.iter().position(|cut| *cut == node % last);
    let (enter, leave) = (place(drive.enter)?, place(drive.leave)?);
    let count = cuts.len();
    // Out where it came in is once round.
    let steps = |from: usize, to: usize| if from == to { count } else { (to + count - from) % count };
    Some(match drive.direction {
        Direction::Forward => (0..steps(enter, leave)).map(|i| (enter + i) % count).collect(),
        Direction::Backward => (1..=steps(leave, enter)).map(|i| (enter + count - i % count) % count).collect(),
    })
}

/// Splits a roundabout where the loaded routes enter and leave it, in one undo step. A route keeps the
/// parts it drives, or all of them where that can't be told. Gives the parts.
/// It runs on the interface's thread: it follows the routes on this one way.
pub fn split(editor: &mut Editor, way: i64) -> Result<(Vec<ObjectId>, Notes), String> {
    let id = ObjectId::Way(way);
    let data = &editor.document().snapshot;
    if !live(data, id).is_some_and(suits) {
        return Err("Select a roundabout that is one closed way".into());
    }
    let ring = nodes(data, way).to_vec();
    let last = ring.len().saturating_sub(1);
    let mut held: BTreeMap<i64, Vec<(usize, Member)>> = BTreeMap::new();
    for parent in data.parents(id) {
        let ObjectId::Relation(relation) = parent.parent else { continue };
        let Some(object) = live(data, parent.parent) else {
            return Err("The roundabout is in a deleted relation, which would lose it".into());
        };
        if !is(object, "type", "route") {
            return Err("The roundabout is in a relation that isn't a route, such as a turn restriction. Split it by hand.".into());
        }
        let Element::Relation { members, .. } = &object.element else { continue };
        let member = members.get(parent.position).ok_or("The route changed")?;
        held.entry(relation).or_default().push((parent.position, member.clone()));
    }
    let drives: BTreeMap<i64, BTreeMap<usize, Drive>> = held.keys().map(|route| (*route, drives(data, *route, way))).collect();
    // The last node is the first again.
    let cuts: BTreeSet<usize> = drives.values().flat_map(|all| all.values()).flat_map(|d| [d.enter % last, d.leave % last]).collect();
    let cuts: Vec<usize> = cuts.into_iter().collect();
    if cuts.len() < 2 {
        return Err("No loaded route shows where to split it: one has to enter it at one place and leave at another".into());
    }
    let starts: Vec<NodeId> = cuts.iter().filter_map(|cut| ring.get(*cut)).copied().collect();
    let (mut unsure, mut fewer) = (0, 0);
    editor
        .together(|editor| {
            // A closed way is only split without relations: they get the parts afterwards. From the end, so that
            // the slots before stay what they are.
            let out =
                held.iter().flat_map(|(relation, all)| all.iter().rev().map(|(at, _)| Edit::RemoveMember { relation: *relation, at: *at }));
            editor.apply(out.collect::<Vec<_>>())?;
            let known: BTreeSet<ObjectId> =
                starts.iter().flat_map(|n| editor.document().snapshot.parents(ObjectId::Node(*n))).map(|p| p.parent).collect();
            editor.geometry(Operation::Cuts { way, at: cuts.clone(), visits: vec![] })?;
            let data = &editor.document().snapshot;
            let mut ids = vec![];
            for start in &starts {
                let part = (data.parents(ObjectId::Node(*start)))
                    .filter_map(|p| if let ObjectId::Way(way) = p.parent { Some(way) } else { None })
                    .find(|w| (*w == way || !known.contains(&ObjectId::Way(*w))) && nodes(data, *w).first() == Some(start));
                ids.push(ObjectId::Way(part.ok_or("A part of the roundabout wasn't found")?));
            }
            let mut edits = vec![];
            for (relation, all) in &held {
                let mut added = 0;
                let (mut unknown, mut less) = (false, false);
                for (nth, (slot, member)) in all.iter().enumerate() {
                    let drive = drives.get(relation).and_then(|d| d.get(slot));
                    let driven = drive.and_then(|d| parts(&cuts, *d, last));
                    unknown |= driven.is_none();
                    less |= driven.as_ref().is_some_and(|d| d.len() < ids.len());
                    let driven = driven.unwrap_or_else(|| (0..ids.len()).collect());
                    // The members before it moved up by those taken out, and down by those put in.
                    let at = slot + added - nth;
                    for (i, part) in driven.iter().enumerate() {
                        let target = *ids.get(*part).ok_or("A part of the roundabout wasn't found")?;
                        edits.push(Edit::InsertMember { relation: *relation, at: at + i, member: Member { target, ..member.clone() } });
                    }
                    added += driven.len();
                }
                let kept = match live(data, ObjectId::Relation(*relation)).map(|o| &o.element) {
                    Some(Element::Relation { members, .. }) => members.len(),
                    _ => 0,
                };
                if kept + added > MEMBERS {
                    return Err("Split exceeds relation member limit".into());
                }
                // One visit that isn't plain is enough for a look at the route.
                unsure += usize::from(unknown);
                fewer += usize::from(less && !unknown);
            }
            editor.apply(edits)?;
            Ok(ids)
        })
        .map(|ids| {
            let notes = vec![
                ("Parts", ids.len()),
                ("Routes that now have only the parts they drive", fewer),
                ("Routes that have all parts, as it isn't known which they drive", unsure),
            ];
            (ids, notes.into_iter().filter(|(_, n)| *n > 0).collect())
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::xml;

    /// Way 10 is the ring 1 2 3 4, and road 10 + n goes from node n to 10 + n.
    fn editor(ring: &str, extra: &str) -> Result<Editor, String> {
        let mut text = String::from("<osm version='0.6'>");
        for (n, lat, lon) in [(1, 0, 0), (2, 0, 1), (3, 1, 1), (4, 1, 0)] {
            text += &format!("<node id='{n}' lat='0.000{lat}' lon='0.000{lon}'/><node id='1{n}' lat='0.00{lat}5' lon='0.00{lon}5'/>");
        }
        text += &format!(
            "<way id='10'>{}<tag k='highway' v='primary'/><tag k='junction' v='roundabout'/></way>",
            ring.split(' ').map(|n| format!("<nd ref='{n}'/>")).collect::<String>()
        );
        for n in 1..=4 {
            text += &format!("<way id='1{n}'><nd ref='{n}'/><nd ref='1{n}'/><tag k='highway' v='primary'/></way>");
        }
        text += extra;
        text += "</osm>";
        Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    fn route(id: i64, ways: &[i64]) -> String {
        let members: String = ways.iter().map(|w| format!("<member type='way' ref='{w}' role=''/>")).collect();
        format!("<relation id='{id}'>{members}<tag k='type' v='route'/><tag k='route' v='bus'/></relation>")
    }

    /// The nodes of the parts a route has of the ring.
    fn driven(e: &Editor, id: i64) -> Vec<Vec<i64>> {
        let data = &e.document().snapshot;
        let Some(Element::Relation { members, .. }) = live(data, ObjectId::Relation(id)).map(|o| &o.element) else { return vec![] };
        (path(data, members).iter())
            .filter(|(_, way)| !(11..=14).contains(way))
            .map(|(_, way)| nodes(data, *way).iter().map(|n| n.0).collect())
            .collect()
    }

    fn text(e: &Editor) -> Result<Vec<u8>, String> {
        xml::write(e.document()).map_err(|e| e.to_string())
    }

    #[test]
    fn each_route_keeps_what_it_drives_in_one_step() -> Result<(), String> {
        for ring in ["1 2 3 4 1", "3 4 1 2 3", "4 1 2 3 4"] {
            let extra = [route(90, &[11, 10, 13]), route(91, &[13, 10, 11]), route(92, &[12, 10, 13, 13, 10, 12])].concat();
            let mut e = editor(ring, &extra)?;
            let before = text(&e)?;
            let (ids, notes) = split(&mut e, 10)?;
            assert_eq!((ids.len(), notes.iter().map(|(_, n)| *n).collect::<Vec<_>>()), (3, vec![3, 3]), "{ring}");
            assert_eq!(driven(&e, 90), [vec![1, 2], vec![2, 3]], "{ring}");
            assert_eq!(driven(&e, 91), [vec![3, 4, 1]], "{ring}");
            assert_eq!(driven(&e, 92), [vec![2, 3], vec![3, 4, 1], vec![1, 2]], "{ring}");
            assert!(e.undo() && text(&e)? == before && !e.undo());
        }
        Ok(())
    }

    #[test]
    fn against_the_nodes_and_once_round() -> Result<(), String> {
        let extra = [route(90, &[11, 10, 13]), route(91, &[13, 10, 13])].concat();
        let mut e = editor("1 2 3 4 1", &extra)?;
        e.apply([Edit::Tag(ObjectId::Way(10), "oneway".into(), Some("-1".into()))])?;
        split(&mut e, 10)?;
        assert_eq!(driven(&e, 90), [vec![3, 4, 1]]);
        assert_eq!(driven(&e, 91), [vec![1, 2, 3], vec![3, 4, 1]]);
        Ok(())
    }

    #[test]
    fn a_route_that_is_not_plain_keeps_all_and_is_counted() -> Result<(), String> {
        // It ends on the ring, or the next way isn't loaded.
        for odd in [route(91, &[13, 10]), route(91, &[13, 10, 99, 11])] {
            let mut e = editor("1 2 3 4 1", &[route(90, &[11, 10, 13]), odd].concat())?;
            let (_, notes) = split(&mut e, 10)?;
            assert_eq!(driven(&e, 90), [vec![1, 2, 3]]);
            assert_eq!(driven(&e, 91).iter().filter(|w| !w.is_empty()).count(), 2);
            assert_eq!(notes.iter().map(|(_, n)| *n).collect::<Vec<_>>(), [2, 1, 1]);
        }
        Ok(())
    }

    #[test]
    fn a_route_with_one_visit_that_is_not_plain_is_only_counted_for_a_look() -> Result<(), String> {
        let mut e = editor("1 2 3 4 1", &route(90, &[11, 10, 13, 10]))?;
        let (_, notes) = split(&mut e, 10)?;
        assert_eq!(driven(&e, 90), [vec![1, 2, 3], vec![1, 2, 3], vec![3, 4, 1]]);
        assert_eq!(notes, [("Parts", 2), ("Routes that have all parts, as it isn't known which they drive", 1)]);
        Ok(())
    }

    #[test]
    fn a_route_does_not_get_more_members_than_osm_takes() -> Result<(), String> {
        // Route 91 ends on the ring, so it gets both parts: one member more.
        let full = |members: usize| {
            let nodes = "<member type='node' ref='1' role=''/>".repeat(members - 2);
            route(91, &[13, 10]).replace("<tag k='type'", &format!("{nodes}<tag k='type'"))
        };
        for (members, fits) in [(MEMBERS - 1, true), (MEMBERS, false)] {
            let mut e = editor("1 2 3 4 1", &[route(90, &[11, 10, 13]), full(members)].concat())?;
            let before = text(&e)?;
            assert_eq!(split(&mut e, 10).is_ok(), fits, "{members}");
            assert!(fits || text(&e)? == before && !e.undo());
        }
        Ok(())
    }

    #[test]
    fn what_cannot_be_split_is_left() -> Result<(), String> {
        let turn = "<relation id='95'><member type='way' ref='10' role='to'/><tag k='type' v='restriction'/></relation>";
        for extra in [String::new(), route(90, &[11, 10]), route(90, &[13, 10, 13]), [&route(90, &[11, 10, 13]), turn].concat()] {
            let mut e = editor("1 2 3 4 1", &extra)?;
            let before = text(&e)?;
            assert!(split(&mut e, 10).is_err() && split(&mut e, 11).is_err());
            assert!(text(&e)? == before && !e.undo());
        }
        Ok(())
    }
}
