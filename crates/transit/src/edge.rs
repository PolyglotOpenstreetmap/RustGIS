//! The run of ways between two forks, for adding a stretch of road to a route in one go. See
//! doc/PTTOOLS.md. Written from the public description of PT Assistant, not its code.
use crate::check::{is, live, tag};
use crate::position::{nodes, path, runs_on, vehicle};
use crate::stop::serves;
use rustgis_data::osm::model::{Element, NodeId, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::{Mode, passage};

/// The most ways in a run: what can be selected at once.
const WAYS: usize = 2000;
/// The most nodes looked at, as this runs on the interface's thread.
const NODES: usize = 100_000;

/// Ways that are connected, in the order a vehicle passes them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub ways: Vec<i64>,
    /// It goes on, but was too long.
    pub cut: bool,
}

fn route_mode(data: &Snapshot, route: i64) -> Option<Mode> {
    tag(live(data, ObjectId::Relation(route))?, "route").and_then(Mode::of_route)
}

/// Whether a run can be of this way: one for the vehicle of the route, or for any without a route.
pub fn suits(data: &Snapshot, way: &Object, route: Option<i64>) -> bool {
    match route.and_then(|r| route_mode(data, r)) {
        Some(mode) => passage(way, mode).any().open(),
        None => runs_on(way).is_some(),
    }
}

/// Entrances and the like. A route seldom turns there, so they don't end a run on another road.
fn minor(way: &Object) -> bool {
    is(way, "highway", "track")
        || is(way, "access", "private")
        || is(way, "access", "no")
        || matches!(tag(way, "service"), Some("driveway" | "parking_aisle" | "drive-through" | "emergency_access"))
}

/// Whether the vehicle stops at the node.
fn stops(data: &Snapshot, node: NodeId, mode: Mode) -> bool {
    let (Some(node), Some(key)) = (live(data, ObjectId::Node(node)), vehicle(mode)) else { return false };
    is(node, "public_transport", "stop_position") && serves(node, key)
}

struct Walk<'a> {
    data: &'a Snapshot,
    mode: Mode,
    /// Whether entrances count too: the run is of one.
    all: bool,
    seen: Vec<i64>,
    left: usize,
    cut: bool,
}

impl Walk<'_> {
    /// Whether the way can be used by index, and against it.
    fn open(&self, way: i64) -> Option<(bool, bool)> {
        let found = passage(live(self.data, ObjectId::Way(way))?, self.mode);
        Some((found.forward.open(), found.backward.open()))
    }

    /// The way that goes on from `way` at a node, and the node's place in it. `Err` where the run ends.
    /// `Ok(None)` when `way` itself goes on.
    fn next(&self, way: i64, node: NodeId) -> Result<Option<(i64, usize)>, ()> {
        let (mut arms, mut other) = (0, None);
        for visit in self.data.parents(ObjectId::Node(node)) {
            let ObjectId::Way(id) = visit.parent else { continue };
            if id != way {
                let Some(object) = live(self.data, visit.parent) else { continue };
                if !passage(object, self.mode).any().open() || !self.all && minor(object) {
                    continue;
                }
                other = Some((id, visit.position));
            }
            let inside = visit.position > 0 && visit.position + 1 < nodes(self.data, id).len();
            arms += if inside { 2 } else { 1 };
            if arms > 2 {
                return Err(());
            }
        }
        if arms < 2 { Err(()) } else { Ok(other) }
    }

    /// Goes from the node at `at` of `way`, by index when `up`, to a fork, a stop or an end. `away` and
    /// `back` say in which directions the run can still be driven. Gives the ways beyond `way`, and the
    /// last node of the last one.
    fn go(&mut self, way: i64, at: usize, up: bool, away: &mut bool, back: &mut bool) -> (Vec<i64>, Option<NodeId>) {
        let (mut way, mut at, mut up) = (way, at, up);
        let mut found = vec![];
        loop {
            let own = nodes(self.data, way);
            let Some(node) = own.get(at).copied() else { break };
            if self.left == 0 {
                self.cut = true;
                break;
            }
            self.left -= 1;
            if stops(self.data, node, self.mode) {
                break;
            }
            let Ok(next) = self.next(way, node) else { break };
            let Some((next, place)) = next else {
                // On along the same way. A closed one ends where it began.
                let step = if up { at.checked_add(1).filter(|i| *i < own.len()) } else { at.checked_sub(1) };
                let Some(step) = step else { break };
                at = step;
                continue;
            };
            if self.seen.contains(&next) {
                break;
            }
            let Some((by, against)) = self.open(next) else { break };
            let onward = place == 0;
            let (a, b) = if onward { (by, against) } else { (against, by) };
            if !(*away && a || *back && b) {
                // Two oneway roads that meet: nothing drives through.
                break;
            }
            if self.seen.len() >= WAYS {
                self.cut = true;
                break;
            }
            (*away, *back) = (*away && a, *back && b);
            self.seen.push(next);
            found.push(next);
            let Some(step) = (if onward { Some(1) } else { place.checked_sub(1) }) else { break };
            (way, at, up) = (next, step, onward);
        }
        let own = nodes(self.data, way);
        (found, if up { own.last() } else { own.first() }.copied())
    }
}

/// The run through the stretch after the node at `segment` of `way`, for the vehicle of `route`, or
/// without one for what runs on the way. It is in the direction that can be driven. Where both can, it goes
/// on from `after`, a way, when that joins one end of it, else along the way pointed at.
/// `None` when the vehicle can't use the way.
pub fn run(data: &Snapshot, way: i64, segment: usize, route: Option<i64>, after: Option<i64>) -> Option<Run> {
    let object = live(data, ObjectId::Way(way))?;
    let mode = match route.and_then(|r| route_mode(data, r)) {
        Some(mode) => mode,
        None => runs_on(object)?,
    };
    let mut walk = Walk { data, mode, all: minor(object), seen: vec![way], left: NODES, cut: false };
    let (mut along, mut against) = walk.open(way).filter(|(a, b)| *a || *b)?;
    let (on, last) = walk.go(way, segment.checked_add(1)?, true, &mut along, &mut against);
    let (before, first) = walk.go(way, segment, false, &mut against, &mut along);
    let mut ways: Vec<i64> = before.into_iter().rev().chain([way]).chain(on).collect();
    let joins = |node: Option<NodeId>| {
        let from = after.filter(|w| !ways.contains(w)).map(|w| nodes(data, w)).unwrap_or_default();
        node.is_some_and(|n| from.contains(&n))
    };
    if !along || against && joins(last) && !joins(first) {
        ways.reverse();
    }
    Some(Run { ways, cut: walk.cut })
}

/// The last way of a route, where it can go on from.
pub fn last_way(data: &Snapshot, route: i64) -> Option<i64> {
    let Element::Relation { members, .. } = &live(data, ObjectId::Relation(route))?.element else { return None };
    path(data, members).last().map(|(_, way)| *way)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::xml;

    /// Nodes 1 to 9 in a row; a way is `id: nodes, tags`.
    fn town(ways: &[(i64, &[i64], &str)], extra: &str) -> Result<Snapshot, String> {
        let list = |tags: &str| -> String {
            tags.split_whitespace().filter_map(|t| t.split_once('=')).map(|(k, v)| format!("<tag k='{k}' v='{v}'/>")).collect()
        };
        let mut text = String::from("<osm version='0.6'>");
        for n in (1..10).filter(|n| !extra.contains(&format!("node id='{n}'"))) {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        let (nodes, relations) = extra.split_once("<relation").map_or((extra, String::new()), |(a, b)| (a, format!("<relation{b}")));
        text += nodes;
        for (id, nodes, tags) in ways {
            let nodes: String = nodes.iter().map(|n| format!("<nd ref='{n}'/>")).collect();
            text += &format!("<way id='{id}'>{nodes}{}</way>", list(tags));
        }
        text += &relations;
        text += "</osm>";
        Ok(xml::read(text.as_bytes()).map_err(|e| e.to_string())?.snapshot)
    }

    fn ways(data: &Snapshot, way: i64, segment: usize, after: Option<i64>) -> Vec<i64> {
        run(data, way, segment, None, after).map(|r| r.ways).unwrap_or_default()
    }

    const ROAD: &str = "highway=residential";

    #[test]
    fn a_run_goes_from_fork_to_fork() -> Result<(), String> {
        let data = town(
            &[
                (10, &[1, 2], ROAD),
                (11, &[3, 2], ROAD),
                (12, &[3, 4], ROAD),
                (13, &[4, 5], ROAD),
                (14, &[4, 6], ROAD),
                (15, &[3, 7], "highway=footway"),
            ],
            "",
        )?;
        for way in [10, 12] {
            assert_eq!(ways(&data, way, 0, None), [10, 11, 12], "a footpath is no fork");
        }
        assert_eq!(ways(&data, 11, 0, None), [12, 11, 10], "along the way pointed at");
        assert_eq!(ways(&data, 10, 0, Some(13)), [12, 11, 10], "on from the way that joins it");
        assert_eq!(ways(&data, 13, 0, None), [13]);
        assert_eq!(ways(&data, 15, 0, None), [0; 0]);
        Ok(())
    }

    #[test]
    fn a_side_street_halfway_ends_it_on_that_side() -> Result<(), String> {
        let data = town(&[(10, &[1, 2, 3], ROAD), (11, &[3, 4], ROAD), (12, &[2, 5], ROAD), (13, &[6, 1], ROAD)], "")?;
        assert_eq!(ways(&data, 10, 0, None), [13, 10]);
        assert_eq!(ways(&data, 10, 1, None), [10, 11]);
        assert_eq!(ways(&data, 11, 0, None), [10, 11]);
        Ok(())
    }

    #[test]
    fn entrances_are_no_forks_but_have_runs() -> Result<(), String> {
        let drive = "highway=service service=driveway";
        let data = town(&[(10, &[1, 2], ROAD), (11, &[2, 3], ROAD), (12, &[2, 4], drive), (13, &[4, 5], drive), (14, &[3, 6], drive)], "")?;
        assert_eq!(ways(&data, 10, 0, None), [10, 11]);
        assert_eq!(ways(&data, 12, 0, None), [12, 13]);
        Ok(())
    }

    #[test]
    fn oneways_give_the_direction_and_must_agree() -> Result<(), String> {
        let one = "highway=primary oneway=yes";
        let data = town(&[(10, &[1, 2], ROAD), (11, &[3, 2], one), (12, &[4, 3], one), (13, &[4, 5], one)], "")?;
        assert_eq!(ways(&data, 10, 0, None), [12, 11, 10], "as it is driven");
        assert_eq!(ways(&data, 10, 0, Some(13)), [12, 11, 10]);
        assert_eq!(ways(&data, 13, 0, None), [13]);
        Ok(())
    }

    #[test]
    fn a_stop_of_the_vehicle_ends_it() -> Result<(), String> {
        let stop = |tag: &str| format!("<node id='2' lat='0' lon='0.002'><tag k='public_transport' v='stop_position'/>{tag}</node>");
        let roads: &[(i64, &[i64], &str)] = &[(10, &[1, 2], ROAD), (11, &[2, 3], ROAD)];
        assert_eq!(ways(&town(roads, &stop(""))?, 10, 0, None), [10]);
        assert_eq!(ways(&town(roads, &stop("<tag k='bus' v='yes'/>"))?, 10, 0, None), [10]);
        assert_eq!(ways(&town(roads, &stop("<tag k='tram' v='yes'/>"))?, 10, 0, None), [10, 11]);
        assert_eq!(ways(&town(roads, &stop("<tag k='monorail' v='yes'/>"))?, 10, 0, None), [10, 11]);
        let both = stop("<tag k='highway' v='bus_stop'/><tag k='monorail' v='yes'/>");
        assert_eq!(ways(&town(roads, &both)?, 10, 0, None), [10], "the old tag tells of the bus");
        assert_eq!(ways(&town(roads, &stop("<tag k='bus' v='no'/>"))?, 10, 0, None), [10, 11]);
        let rail = "railway=monorail";
        let rails: &[(i64, &[i64], &str)] = &[(10, &[1, 2], rail), (11, &[2, 3], rail)];
        assert_eq!(ways(&town(rails, "")?, 10, 0, None), [10, 11]);
        assert_eq!(ways(&town(rails, &stop("<tag k='monorail' v='yes'/>"))?, 10, 0, None), [10]);
        Ok(())
    }

    #[test]
    fn rings_end() -> Result<(), String> {
        let data = town(&[(10, &[1, 2, 3, 1], ROAD), (11, &[4, 5], ROAD), (12, &[5, 6], ROAD), (13, &[6, 4], ROAD)], "")?;
        assert_eq!(ways(&data, 10, 1, None), [10]);
        let ring = ways(&data, 11, 0, None);
        assert_eq!(ring, [11, 12, 13]);
        // With a road to it, a roundabout is a run of its own.
        let data = town(&[(10, &[1, 2, 3, 1], "highway=primary junction=roundabout"), (11, &[2, 4], ROAD), (12, &[4, 5], ROAD)], "")?;
        assert_eq!(ways(&data, 10, 0, None), [10]);
        assert_eq!(ways(&data, 12, 0, Some(10)), [11, 12]);
        Ok(())
    }

    #[test]
    fn the_route_says_what_may_use_it() -> Result<(), String> {
        let route = "<relation id='9'><member type='way' ref='12' role=''/><member type='node' ref='1' role='stop'/><tag k='type' v='route'/><tag k='route' v='tram'/></relation>";
        let rail = "railway=tram";
        let data = town(
            &[(10, &[1, 2], rail), (11, &[2, 3], "railway=tram highway=residential"), (12, &[3, 4], rail), (13, &[2, 5], ROAD)],
            route,
        )?;
        assert_eq!(last_way(&data, 9), Some(12));
        let of = |way| run(&data, way, 0, Some(9), last_way(&data, 9)).map(|r| r.ways);
        assert_eq!(of(10), Some(vec![10, 11, 12]));
        assert_eq!(of(13), None);
        let suits = |way| live(&data, ObjectId::Way(way)).map(|o| (suits(&data, o, Some(9)), suits(&data, o, None)));
        assert_eq!((suits(10), suits(13)), (Some((true, true)), Some((false, true))));
        Ok(())
    }

    #[test]
    fn a_long_run_is_cut_and_says_so() -> Result<(), String> {
        let mut text = String::from("<osm version='0.6'>");
        (1..=2102).for_each(|n| text += &format!("<node id='{n}' lat='0' lon='{:.4}'/>", f64::from(n) / 1e4));
        (1..=2101).for_each(|n| text += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/></way>", n + 1));
        text += "</osm>";
        let data = xml::read(text.as_bytes()).map_err(|e| e.to_string())?.snapshot;
        let found = run(&data, 1, 0, None, None).ok_or("no run")?;
        assert_eq!((found.ways.len(), found.cut), (WAYS, true));
        assert!(!run(&data, 1500, 0, None, None).ok_or("no run")?.ways.is_empty());
        Ok(())
    }
}
