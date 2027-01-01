//! Which ways of a route each of its stops is at. See doc/PTROADS.md.
use super::near::{Plane, Spot, metres, nearest, point, shape};
use super::pairing::{live, unique};
use super::{super::model::NodeId, *};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Why {
    /// The visit's own stop position is a node of the way.
    StopPosition,
    /// One of the platform's stop area is.
    StopArea(i64),
    /// One close to the platform is.
    NearbyStop(NodeId),
    /// The way passes the platform.
    Near,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub way: i64,
    /// The member of the route, when it is one.
    pub slot: Option<usize>,
    pub spot: Spot,
    /// From the platform, or the stop position without one, to the way.
    pub metres: f64,
    pub why: Why,
}

/// Where one visit can be, by member slot. Several when the route passes it more than once or when
/// two ways are as good.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Placed {
    pub places: Vec<Place>,
    /// Ways the visit's own stop position is on that the route doesn't have.
    pub elsewhere: Vec<i64>,
}

/// A stop position beside a platform, and a platform beside the ways of its route.
const STOP: f64 = 30.;
const PLATFORM: f64 = 100.;
/// Ways no more than this much further away than the nearest can't be told apart from it.
const ALIKE: f64 = 5.;

fn nodes(data: &Snapshot, way: i64) -> &[NodeId] {
    match live(data, ObjectId::Way(way)).map(|o| &o.element) {
        Some(Element::Way { nodes, .. }) => nodes,
        _ => &[],
    }
}

fn is_platform(data: &Snapshot, way: i64) -> bool {
    live(data, ObjectId::Way(way)).is_some_and(|o| {
        unique(o, "public_transport") == Some("platform") || ["highway", "railway"].iter().any(|k| unique(o, k) == Some("platform"))
    })
}

/// The ways through a node and where, a closed way's end left out as it is its start. Not platforms.
fn through(data: &Snapshot, node: NodeId) -> Vec<(i64, usize)> {
    let mut found = vec![];
    for at in data.parents(ObjectId::Node(node)) {
        let ObjectId::Way(way) = at.parent else { continue };
        let all = nodes(data, way);
        let end = at.position > 0 && at.position + 1 == all.len() && all.first() == all.last();
        if !all.is_empty() && !end && !is_platform(data, way) {
            found.push((way, at.position));
        }
    }
    found
}

fn stop_position(data: &Snapshot, id: ObjectId) -> Option<NodeId> {
    let ObjectId::Node(node) = id else { return None };
    (unique(live(data, id)?, "public_transport") == Some("stop_position")).then_some(node)
}

/// The places looked at whatever memory is left: about 60 MB of them.
const FLOOR: usize = 1 << 20;

/// Places every visit of [`route_stops`] on the ways of the route, in the order of the visits. Refused
/// when there are more places than there is memory for: a stop and a way that are each many times in a
/// route have as many as the two multiplied.
pub fn places(data: &Snapshot, route: i64) -> Result<Vec<Placed>, RouteError> {
    places_within(data, route, crate::memory::planned(FLOOR, usize::MAX, size_of::<Place>() as u64))
}

/// [`places`], refused past `limit` of them.
pub fn places_within(data: &Snapshot, route: i64, limit: usize) -> Result<Vec<Placed>, RouteError> {
    let stops = route_stops(data, route)?;
    let mut slots: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    for member in &stops.other {
        if let ObjectId::Way(way) = member.member.target
            && !nodes(data, way).is_empty()
        {
            slots.entry(way).or_default().push(member.occurrence.position);
        }
    }
    let mut left = limit;
    stops.visits.iter().map(|visit| place(data, visit, &slots, &mut left)).collect()
}

fn take(left: &mut usize, n: usize) -> Result<(), RouteError> {
    *left = left.checked_sub(n).ok_or(RouteError::TooLarge)?;
    Ok(())
}

fn place(data: &Snapshot, visit: &PtStop<'_>, slots: &BTreeMap<i64, Vec<usize>>, left: &mut usize) -> Result<Placed, RouteError> {
    let (stop, platform) = match visit.evidence {
        Evidence::Stop(s) => (Some(s.member.target), None),
        Evidence::Platform(p) => (None, Some(p.member.target)),
        Evidence::Pair { stop, platform } => (Some(stop.member.target), Some(platform.member.target)),
    };
    let own = stop.and_then(|id| if let ObjectId::Node(n) = id { live(data, id).map(|_| n) } else { None });
    let ground = platform.or(stop).map(|id| shape(data, id)).unwrap_or_default();
    let mut placed = Placed::default();
    let mut on = |way: i64, spot: Spot, metres: f64, why: Why, left: &mut usize| {
        let slots = slots.get(&way).map(Vec::as_slice).unwrap_or_default();
        // One for the way itself, which may be told as one the route doesn't have.
        take(left, slots.len().saturating_add(1))?;
        placed.places.extend(slots.iter().map(|&slot| Place { way, slot: Some(slot), spot, metres, why }));
        Ok(())
    };
    let mut at_node = |node: NodeId, why: Why, left: &mut usize| {
        let far =
            point(data, node).and_then(|p| nearest(data, &ground, &[node]).map(|(m, _)| m).or(Some(metres(p, p)))).unwrap_or_default();
        let ways = through(data, node);
        for &(way, index) in &ways {
            on(way, Spot { index, t: 0. }, far, why, left)?;
        }
        Ok(ways)
    };
    if let Some(node) = own {
        let ways = at_node(node, Why::StopPosition, left)?;
        if !ways.is_empty() {
            // It says itself where vehicles stop, so nothing else is looked for.
            placed.places.sort_by_key(|p| (p.slot, p.spot.index));
            if placed.places.is_empty() {
                placed.elsewhere = ways.into_iter().map(|(way, _)| way).collect();
                placed.elsewhere.dedup();
            }
            return Ok(placed);
        }
    }
    if let Some(id) = platform {
        for parent in data.parents(id) {
            let ObjectId::Relation(area) = parent.parent else { continue };
            let Some(o) = live(data, parent.parent).filter(|o| unique(o, "public_transport") == Some("stop_area")) else { continue };
            let Element::Relation { members, .. } = &o.element else { continue };
            for node in members.iter().filter_map(|m| stop_position(data, m.target)) {
                at_node(node, Why::StopArea(area), left)?;
            }
        }
    }
    // A stop area for both directions holds the stop position across the road too: the nearest counts.
    let closest = |placed: &mut Placed, alike: f64| {
        let least = placed.places.iter().map(|p| p.metres).fold(f64::INFINITY, f64::min);
        placed.places.retain(|p| p.metres <= least + alike);
        placed.places.sort_by_key(|p| (p.slot, p.spot.index));
        placed.places.dedup_by_key(|p| (p.slot, p.spot.index));
    };
    if !placed.places.is_empty() {
        closest(&mut placed, ALIKE);
        return Ok(placed);
    }
    let Some(&origin) = ground.first().and_then(|run| run.first()) else { return Ok(placed) };
    // Long platforms reach beyond the box around their first point.
    let reach = ground.iter().flatten().map(|p| metres(origin, *p)).fold(0., f64::max);
    let plane = Plane::at(origin);
    if platform.is_some() {
        let mut near: Vec<(f64, NodeId)> = data
            .nodes_in(plane.around(reach + STOP))
            .filter_map(|n| stop_position(data, ObjectId::Node(n)))
            .filter_map(|n| nearest(data, &ground, &[n]).map(|(m, _)| (m, n)))
            .filter(|(m, _)| *m <= STOP)
            .collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for (far, node) in near {
            for (way, index) in through(data, node) {
                let slots = slots.get(&way).map(Vec::as_slice).unwrap_or_default();
                take(left, slots.len())?;
                let (why, spot) = (Why::NearbyStop(node), Spot { index, t: 0. });
                placed.places.extend(slots.iter().map(|&slot| Place { way, slot: Some(slot), spot, metres: far, why }));
            }
        }
        if !placed.places.is_empty() {
            closest(&mut placed, ALIKE);
            return Ok(placed);
        }
    }
    let area = plane.around(reach + PLATFORM);
    // Whichever is less work: the ways of the route, or those near the stop.
    for way in data.ways_in(area) {
        let Some(members) = slots.get(&way) else { continue };
        let Some((far, spot)) = nearest(data, &ground, nodes(data, way)).filter(|(m, _)| *m <= PLATFORM) else { continue };
        take(left, members.len())?;
        placed.places.extend(members.iter().map(|&slot| Place { way, slot: Some(slot), spot, metres: far, why: Why::Near }));
    }
    closest(&mut placed, ALIKE);
    Ok(placed)
}

/// Loaded ways `mode` may use within `metres` of an object, the nearest first.
pub fn roads_near(data: &Snapshot, target: ObjectId, mode: Mode, metres: f64) -> Vec<Place> {
    let ground = shape(data, target);
    let Some(&origin) = ground.first().and_then(|run| run.first()) else { return vec![] };
    let reach = ground.iter().flatten().map(|p| super::near::metres(origin, *p)).fold(0., f64::max);
    let mut found: Vec<Place> = data
        .ways_in(Plane::at(origin).around(reach + metres))
        .into_iter()
        .filter(|way| !is_platform(data, *way))
        .filter(|way| live(data, ObjectId::Way(*way)).is_some_and(|o| passage(o, mode).any().open()))
        .filter_map(|way| {
            let (far, spot) = nearest(data, &ground, nodes(data, way)).filter(|(m, _)| *m <= metres)?;
            Some(Place { way, slot: None, spot, metres: far, why: Why::Near })
        })
        .collect();
    found.sort_by(|a, b| a.metres.total_cmp(&b.metres).then(a.way.cmp(&b.way)));
    found
}

#[cfg(test)]
mod tests {
    use super::super::super::xml;
    use super::*;

    /// 0.0001° is 11.1 m. Way 10 runs east along the equator, 11 on from it, 12 beside them.
    const ROADS: &str = r#"
        <node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="0.001"/><node id="3" lat="0" lon="0.002"/>
        <node id="4" lat="0.0005" lon="0"/><node id="5" lat="0.0005" lon="0.002"/>
        <way id="10"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary"/></way>
        <way id="11"><nd ref="2"/><nd ref="3"/><tag k="highway" v="primary"/></way>
        <way id="12"><nd ref="4"/><nd ref="5"/><tag k="highway" v="footway"/></way>"#;

    fn placed(extra: &str, members: &str) -> Result<Vec<Placed>, String> {
        let text = format!("<osm version='0.6'>{ROADS}{extra}<relation id='9'>{members}<tag k='type' v='route'/></relation></osm>");
        let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
        places(&doc.snapshot, 9).map_err(|e| format!("{e:?}"))
    }

    fn at(p: &Placed) -> Vec<(i64, Option<usize>, usize, Why)> {
        p.places.iter().map(|p| (p.way, p.slot, p.spot.index, p.why)).collect()
    }

    const WAYS: &str = r#"<member type="way" ref="10" role=""/><member type="way" ref="11" role=""/><member type="way" ref="10" role=""/>"#;

    #[test]
    fn an_own_stop_position_is_at_every_pass() -> Result<(), String> {
        let found = placed("", &format!(r#"<member type="node" ref="2" role="stop"/><member type="node" ref="4" role="stop"/>{WAYS}"#))?;
        let own = Why::StopPosition;
        assert_eq!(at(&found[0]), [(10, Some(2), 1, own), (11, Some(3), 0, own), (10, Some(4), 1, own)]);
        // On a way the route doesn't have: not served, and no other way is guessed.
        assert_eq!((at(&found[1]), &found[1].elsewhere), (vec![], &vec![12]));
        Ok(())
    }

    /// Ten visits of a road that is ten times in the route.
    #[test]
    fn more_places_than_there_is_room_for_are_refused() -> Result<(), String> {
        let platform = "<node id='6' lat='0.0001' lon='0.0004'><tag k='public_transport' v='platform'/></node>";
        for stop in ["<member type='node' ref='1' role='stop'/>", "<member type='node' ref='6' role='platform'/>"] {
            let members = [stop.repeat(10), "<member type='way' ref='10' role=''/>".repeat(10)].concat();
            let text = format!("<osm version='0.6'>{ROADS}{platform}<relation id='9'>{members}<tag k='type' v='route'/></relation></osm>");
            let data = xml::read(text.as_bytes()).map_err(|e| e.to_string())?.snapshot;
            assert_eq!(places_within(&data, 9, 99), Err(RouteError::TooLarge), "{stop}");
            let all = places_within(&data, 9, 110).map_err(|e| format!("{e:?}"))?;
            assert_eq!(all.iter().map(|p| p.places.len()).sum::<usize>(), 100, "{stop}");
        }
        Ok(())
    }

    #[test]
    fn a_platform_goes_by_its_area_then_a_stop_position_then_the_nearest_way() -> Result<(), String> {
        let platform = |lat: &str| format!(r#"<node id="6" lat="{lat}" lon="0.0004"><tag k="public_transport" v="platform"/></node>"#);
        let members = r#"<member type="node" ref="6" role="platform"/><member type="way" ref="10"/><member type="way" ref="11"/>"#;
        let near = placed(&platform("0.0001"), members)?;
        assert_eq!(at(&near[0]), [(10, Some(1), 0, Why::Near)]);
        assert!((near[0].places[0].metres - 11.1).abs() < 0.1 && (near[0].places[0].spot.t - 0.4).abs() < 1e-6);
        assert_eq!(at(&placed(&platform("0.0008"), members)?[0]).len(), 1);
        assert!(placed(&platform("0.001"), members)?[0].places.is_empty(), "111 m away");

        // A stop position 15 m along the road, on the way after.
        let text = ROADS.replace(r#"<node id="2" lat="0" lon="0.001"/>"#, "");
        let stop = r#"<node id="2" lat="0" lon="0.0005"><tag k="public_transport" v="stop_position"/></node>"#;
        let doc = |extra: &str| {
            let text = format!(
                "<osm version='0.6'>{text}{stop}{}{extra}<relation id='9'>{members}<tag k='type' v='route'/></relation></osm>",
                platform("0.0001")
            );
            let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
            places(&doc.snapshot, 9).map_err(|e| format!("{e:?}"))
        };
        let by = Why::NearbyStop(NodeId(2));
        assert_eq!(at(&doc("")?[0]), [(10, Some(1), 1, by), (11, Some(2), 0, by)]);
        let area = r#"<relation id="7"><member type="node" ref="6"/><member type="node" ref="2"/><tag k="public_transport" v="stop_area"/></relation>"#;
        assert_eq!(at(&doc(area)?[0])[0], (10, Some(1), 1, Why::StopArea(7)));
        Ok(())
    }

    #[test]
    fn a_long_platform_is_measured_along_its_edge() -> Result<(), String> {
        // Its corners are 111 m from the road's nodes, its edge 11 m from the road.
        let platform = r#"<node id="6" lat="0.0001" lon="-0.001"/><node id="7" lat="0.0001" lon="0.003"/>
            <way id="13"><nd ref="6"/><nd ref="7"/><tag k="public_transport" v="platform"/></way>"#;
        let found = placed(platform, r#"<member type="way" ref="13" role="platform"/><member type="way" ref="11"/>"#)?;
        assert_eq!(found[0].places.len(), 1);
        assert!((found[0].places[0].metres - 11.1).abs() < 0.1);
        Ok(())
    }

    #[test]
    fn roads_near_a_stop_are_those_the_mode_may_use() -> Result<(), String> {
        let text = format!("<osm version='0.6'>{ROADS}<node id='6' lat='0.0004' lon='0.0004'/></osm>");
        let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
        let ways =
            |mode, metres| roads_near(&doc.snapshot, ObjectId::Node(NodeId(6)), mode, metres).iter().map(|p| p.way).collect::<Vec<_>>();
        assert_eq!(ways(Mode::Foot, 50.), [12, 10]);
        assert_eq!(ways(Mode::Bus, 50.), [10]);
        assert!(ways(Mode::Bus, 30.).is_empty() && ways(Mode::Tram, 50.).is_empty());
        Ok(())
    }
}
