//! Adds the stops a route passes and doesn't have. See doc/PTTOOLS.md. Written from the public
//! description of PT Assistant, not its code.
use crate::check::{Fix, Route, live, sources, stop_tags, tag};
use crate::line::{east, metres, position};
use rustgis_data::osm::model::{Element, Member, Object, ObjectId, Position};
use rustgis_data::osm::pt::{Access, Direction, Place, roads_near};
use std::collections::{BTreeMap, BTreeSet};

/// Roads no more than this much nearer to a stop than the route's own can't be told from it.
const ALIKE: f64 = 5.;
/// A stop position and a platform, or two objects for one platform, with the same name.
const SAME: f64 = 60.;
/// The same where one of them has no name.
const TOUCHING: f64 = 20.;

/// So many more platforms on one side than on the other tell on which side vehicles drive.
const SURE: i64 = 5;
/// How far from the ways of the route a platform still has a side: across a road with two carriageways.
const WIDE: f64 = 60.;
/// What is looked at around the box of the route, in 1e-7 degrees: about a kilometre.
const MARGIN: i64 = 100_000;

/// The kinds of vehicle a stop is tagged with.
const VEHICLES: [&str; 10] = ["bus", "coach", "trolleybus", "share_taxi", "tram", "light_rail", "subway", "train", "monorail", "ferry"];

#[derive(Debug, Default)]
pub struct Missing {
    pub fix: Option<Fix>,
    /// What the fix adds.
    pub stops: BTreeSet<ObjectId>,
    /// Those at a way of which the direction isn't known, so that they may be on the other side.
    pub unsure: usize,
}

/// A stop to add, and where in the route.
struct New {
    id: ObjectId,
    platform: bool,
    at: f64,
    metres: f64,
    unsure: bool,
}

/// Whether the vehicle of the route stops there, as far as the tags say.
fn suits(o: &Object, vehicle: &str) -> bool {
    let yes: Vec<&str> = VEHICLES.into_iter().filter(|v| tag(o, v) == Some("yes")).collect();
    tag(o, vehicle) != Some("no") && (yes.is_empty() || yes.contains(&vehicle))
}

fn stop_position(o: &Object) -> bool {
    tag(o, "public_transport") == Some("stop_position")
}

impl Route<'_> {
    /// Above 0 when a point is left of the way as the route drives it, below 0 when right of it; `None`
    /// when the direction isn't known.
    fn left(&self, way: usize, place: &Place, p: Position) -> Option<f64> {
        let (at, drive) = (self.travel.ways.get(way)?, (*self.travel.drives.get(way)?)?);
        let from = place.spot.index.min(at.nodes.len().checked_sub(2)?);
        let of = |n: usize| position(self.data, ObjectId::Node(*at.nodes.get(n)?));
        let (a, b) = (of(from)?, of(from + 1)?);
        let wide = (a.lat_e7 as f64 * 1e-7).to_radians().cos();
        let (east, north) = (|q: Position| east(a, q) as f64 * wide, |q: Position| (q.lat_e7 - a.lat_e7) as f64);
        let cross = east(b) * north(p) - north(b) * east(p);
        Some(if drive.direction == Direction::Forward { cross } else { -cross })
    }

    /// Whether an object is left of the route; `None` when it is far from it, on it, or on another side
    /// each time the route passes.
    pub(crate) fn is_left(&self, id: ObjectId) -> Option<bool> {
        let p = position(self.data, id)?;
        let ways = |way: i64| self.travel.ways.iter().enumerate().filter(move |(_, w)| w.id == way).map(|(at, _)| at);
        let near = roads_near(self.data, id, self.mode, WIDE);
        let place = near.iter().find(|r| ways(r.way).next().is_some())?;
        let sides: Option<Vec<f64>> = ways(place.way).map(|way| self.left(way, place, p)).collect();
        let sides = sides?;
        if sides.iter().all(|s| *s > 0.) { Some(true) } else { sides.iter().all(|s| *s < 0.).then_some(false) }
    }

    /// How many more platforms are left of the ways of the route than right of them.
    fn on_the_left(&self) -> i64 {
        let mut left = 0;
        for (visit, placed) in self.stops.visits.iter().zip(&self.places) {
            let platform = sources(visit).into_iter().map(|(_, id)| id).find(|id| live(self.data, *id).is_some_and(|o| !stop_position(o)));
            let Some(p) = platform.and_then(|id| position(self.data, id)) else { continue };
            // One at several ways would count for each, and a bus station has many.
            let [place] = placed.places[..] else { continue };
            let way = self.travel.ways.iter().position(|w| Some(w.slot) == place.slot);
            left += way.and_then(|way| self.left(way, &place, p)).map_or(0, |side| i64::from(side > 0.) - i64::from(side < 0.));
        }
        left
    }

    /// Whether vehicles drive on the left, by the side most platforms are on: those of the route, and of
    /// the other loaded routes when it has too few to tell. `None` when `go` said no.
    fn left_hand(&self, go: &dyn Fn() -> bool) -> Option<bool> {
        let mut left = self.on_the_left();
        if left.abs() < SURE {
            for o in self.data.objects() {
                let Element::Relation { id, .. } = o.element else { continue };
                if id == self.id || tag(o, "type") != Some("route") {
                    continue;
                }
                if !go() {
                    return None;
                }
                left += crate::beside::read(self.data, id).filter(|r| !r.mode.rail()).map_or(0, |r| r.on_the_left());
                if left.abs() >= 2 * SURE {
                    break;
                }
            }
        }
        Some(left > 0)
    }

    /// The stops along the ways within `reach` metres of them, on the side where one gets on, each at
    /// its place. Platforms, stop positions or both, as the route has them; platforms when it has
    /// none. `None` when `go` said no.
    pub(crate) fn missing(&self, reach: f64, go: &dyn Fn() -> bool) -> Option<Missing> {
        let data = self.data;
        let has: BTreeSet<ObjectId> = self.members.iter().map(|m| m.target).collect();
        let mine: Vec<(ObjectId, &Object)> =
            has.iter().filter_map(|id| Some((*id, live(data, *id)?))).filter(|(_, o)| stop_tags(o)).collect();
        let positions = mine.iter().any(|(_, o)| stop_position(o));
        let platforms = !positions || mine.iter().any(|(_, o)| !stop_position(o));
        let vehicle = tag(self.object, "route").unwrap_or_default();
        let left_hand = self.left_hand(go)?;

        // Only what is in the box of the route needs a closer look.
        let spots: Vec<Position> =
            (self.travel.ways.iter()).flat_map(|w| w.nodes).filter_map(|n| position(data, ObjectId::Node(*n))).collect();
        let range = |of: fn(&Position) -> i64| Some((spots.iter().map(of).min()? - MARGIN, spots.iter().map(of).max()? + MARGIN));
        let (Some(lat), Some(lon)) = (range(|p| p.lat_e7), range(|p| p.lon_e7)) else { return Some(Missing::default()) };
        let inside = |p: Position| (lat.0..=lat.1).contains(&p.lat_e7) && (lon.0..=lon.1).contains(&p.lon_e7);
        let mut slots: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
        for (at, way) in self.travel.ways.iter().enumerate() {
            slots.entry(way.id).or_default().push(at);
        }

        // One stop: the same name, or side by side where one has none, such as a platform's area.
        let near = |a: ObjectId, b: ObjectId| {
            let name = |id| live(data, id).and_then(|o| tag(o, "name")).filter(|n| !n.is_empty());
            let far = match (name(a), name(b)) {
                (Some(a), Some(b)) if a == b => SAME,
                (Some(_), Some(_)) => return false,
                _ => TOUCHING,
            };
            matches!((position(data, a), position(data, b)), (Some(a), Some(b)) if metres(a, b) <= far)
        };
        let mut found: Vec<New> = vec![];
        for o in data.objects().filter(|o| !matches!(o.element, Element::Relation { .. }) && stop_tags(o)) {
            let (id, platform) = (o.id(), !stop_position(o));
            if has.contains(&id) || live(data, id).is_none() || !(if platform { platforms } else { positions }) || !suits(o, vehicle) {
                continue;
            }
            let Some(p) = position(data, id).filter(|p| inside(*p)) else { continue };
            if !go() {
                return None;
            }
            let roads = roads_near(data, id, self.mode, if platform { reach } else { 0.5 });
            let Some(nearest) = roads.first().map(|r| r.metres) else { continue };
            let mut passes: Vec<(f64, f64, bool)> = vec![];
            for place in roads.iter().filter(|r| r.metres <= nearest + ALIKE) {
                for &way in slots.get(&place.way).into_iter().flatten() {
                    let side = self.left(way, place, p);
                    // Beside a track there is a platform on either side.
                    let fits = !platform || self.mode.rail() || side.is_none_or(|s| s == 0. || (s > 0.) == left_hand);
                    if let (true, Some(w)) = (fits, self.travel.ways.get(way)) {
                        let part = crate::beside::through(w, self.travel.drives.get(way).copied().flatten(), place);
                        passes.push((way as f64 + part.clamp(0., 0.999), place.metres, platform && !self.mode.rail() && side.is_none()));
                    }
                }
            }
            if let Some((at, metres, unsure)) = passes.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)) {
                found.push(New { id, platform, at, metres, unsure });
            }
        }
        // One object for each platform: a pole and an area with one name are one stop.
        found.sort_by(|a, b| a.metres.total_cmp(&b.metres).then(a.id.cmp(&b.id)));
        let mut new: Vec<New> = vec![];
        for stop in found {
            if !go() {
                return None;
            }
            let double = |id: ObjectId, platform: bool| platform == stop.platform && near(id, stop.id);
            let known = mine.iter().any(|(id, o)| double(*id, !stop_position(o)));
            if !known && !new.iter().any(|n| double(n.id, n.platform) && (n.at - stop.at).abs() <= 2.) {
                new.push(stop);
            }
        }
        // The two halves of a stop go together, the stop position first.
        for i in 0..new.len() {
            if !go() {
                return None;
            }
            let half = new.get(i).filter(|n| !n.platform).and_then(|n| new.iter().find(|p| p.platform && near(p.id, n.id))).map(|p| p.at);
            if let (Some(at), Some(n)) = (half, new.get_mut(i)) {
                n.at = at;
            }
        }
        new.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.platform.cmp(&b.platform)).then(a.id.cmp(&b.id)));

        // Where each goes in the member list as it is now, and what the role of its other half ends with.
        let spots = self.spots_while(go)?;
        let place = |stop: &New| -> (usize, &str) {
            let slots = |visit: usize| self.stops.visits.get(visit).map(sources).unwrap_or_default();
            for visit in 0..self.stops.visits.len() {
                if let Some((slot, _)) = slots(visit).into_iter().find(|(_, id)| near(*id, stop.id)) {
                    let suffix = match self.stops.visits.get(visit).map(|v| v.access) {
                        Some(Access::EntryOnly) => "_entry_only",
                        Some(Access::ExitOnly) => "_exit_only",
                        _ => "",
                    };
                    return (slot + usize::from(stop.platform), suffix);
                }
            }
            let at = |visit: usize| spots.get(visit).copied().flatten().map(|(way, part)| way as f64 + part);
            let before = (0..self.stops.visits.len()).rev().find(|v| at(*v).is_some_and(|at| at <= stop.at));
            let slot = match before {
                Some(visit) => slots(visit).last().map_or(0, |(slot, _)| slot + 1),
                None => self.stops.visits.first().map(sources).and_then(|s| s.first().map(|(slot, _)| *slot)).unwrap_or(0),
            };
            (slot, "")
        };
        let mut placed: Vec<(usize, Member)> = vec![];
        for n in &new {
            if !go() {
                return None;
            }
            let (slot, suffix) = place(n);
            let role = format!("{}{suffix}", if n.platform { "platform" } else { "stop" });
            placed.push((slot, Member { target: n.id, role: Some(role) }));
        }
        placed.sort_by_key(|(at, _)| *at);
        let mut members = Vec::with_capacity(self.members.len() + placed.len());
        let mut placed = placed.into_iter().peekable();
        for (at, member) in self.members.iter().enumerate() {
            while let Some((_, new)) = placed.next_if(|(to, _)| *to <= at) {
                members.push(new);
            }
            members.push(member.clone());
        }
        members.extend(placed.map(|(_, new)| new));
        let (stops, unsure) = (new.iter().map(|n| n.id).collect(), new.iter().filter(|n| n.unsure).count());
        let fix = (!new.is_empty()).then(|| self.members_fix("Adds the stops the route passes", members, false)).flatten();
        Some(Missing { fix, stops, unsure })
    }
}

#[cfg(test)]
mod tests {
    use crate::beside::missing_stops;
    use rustgis_data::osm::model::{Element, ObjectId};
    use rustgis_data::osm::xml;
    use rustgis_osm_editor::edit::{Edit, Editor};

    /// Streets 1 to 5 east along one line and 6 off it to the north from its middle. Platforms 11 to
    /// 15 are right of the streets for who drives east, 21 to 25 left. 32 is the stop position of 12 and 22.
    fn town(members: &str, more: &str) -> Result<Editor, String> {
        let mut text = String::from(
            "<osm version='0.6'><node id='7' lat='0.001' lon='0.0035'/><node id='32' lat='0' lon='0.0025'><tag k='public_transport' v='stop_position'/><tag k='name' v='S2'/></node>",
        );
        for n in 1..=6 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        for n in 1..=5 {
            for (row, lat) in [(1, "-0.0001"), (2, "0.0001")] {
                text += &format!(
                    "<node id='{row}{n}' lat='{lat}' lon='0.00{n}5'><tag k='public_transport' v='platform'/><tag k='name' v='S{n}'/></node>"
                );
            }
            let middle = if n == 2 { "<nd ref='32'/>" } else { "" };
            text += &format!("<way id='{n}'><nd ref='{n}'/>{middle}<nd ref='{}'/><tag k='highway' v='primary'/></way>", n + 1);
        }
        text += &format!("<way id='6'><nd ref='7'/><nd ref='4'/><tag k='highway' v='primary'/></way>{more}<relation id='9'>");
        for m in members.split_whitespace() {
            let (kind, role) = match m.len() {
                1 => ("way", ""),
                _ if m.starts_with('3') => ("node", "stop"),
                _ => ("node", "platform"),
            };
            text += &format!("<member type='{kind}' ref='{m}' role='{role}'/>");
        }
        text += "<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/></relation></osm>";
        Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    /// The members after the stops were added, and how many of these are unsure.
    fn after(members: &str, more: &str) -> Result<(String, usize), String> {
        let mut e = town(members, more)?;
        let found = missing_stops(&e.document().snapshot, 9, 20., &|| true)?;
        assert_eq!(found.fix.is_none(), found.stops.is_empty());
        if let Some(fix) = found.fix {
            e.apply(fix.edits(&e.document().snapshot)?)?;
        }
        let data = &e.document().snapshot;
        let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(9)).map(|o| &o.element) else {
            return Err("gone".into());
        };
        Ok((members.iter().map(|m| xml::identity(m.target).1.to_string()).collect::<Vec<_>>().join(" "), found.unsure))
    }

    #[test]
    fn stops_go_where_the_route_passes_them() -> Result<(), String> {
        for (members, all) in [
            ("11 15 1 2 3 4 5", "11 12 13 14 15 1 2 3 4 5"),
            ("1 2 3", "11 12 13 1 2 3"),
            // The other way, on the other side.
            ("5 4 3", "25 24 23 5 4 3"),
            // The stops of the route say on which side vehicles drive.
            ("21 24 1 2 3 4", "21 22 23 24 1 2 3 4"),
            // With stop positions in the route, those are added too, before their platform.
            ("11 32 13 1 2 3", "11 32 12 13 1 2 3"),
            // A stop in the route may be where the route no longer goes.
            ("11 12 13 14 15 1 2 3 4 5", "11 12 13 14 15 1 2 3 4 5"),
        ] {
            assert_eq!(after(members, "")?, (all.into(), 0), "{members}");
        }
        // Along one way the direction isn't known: both sides are added, and told.
        assert_eq!(after("3", "")?, ("13 3".into(), 1));
        Ok(())
    }

    #[test]
    fn other_routes_tell_the_side_when_the_route_has_few_stops() -> Result<(), String> {
        let other = |platforms: &str| {
            let one = |m: &str| format!("<member type='{}' ref='{m}' role=''/>", if m.len() == 1 { "way" } else { "node" });
            let members: String = format!("{platforms} 1 2 3 4 5").split_whitespace().map(one).collect();
            format!("<relation id='8'>{members}<tag k='type' v='route'/><tag k='route' v='bus'/></relation>")
        };
        // One stop of the route is on the wrong side.
        assert_eq!(after("21 1 2 3", &other("11 12 13 14 15"))?.0, "21 12 13 1 2 3");
        assert_eq!(after("1 2 3", &other("21 22 23 24 25"))?.0, "21 22 23 1 2 3");
        Ok(())
    }

    #[test]
    fn stops_of_others_are_left_out() -> Result<(), String> {
        let at = |lon: &str, lat: &str, tags: &str| {
            format!("<node id='41' lat='{lat}' lon='{lon}'><tag k='public_transport' v='platform'/>{tags}</node>")
        };
        let have = "11 12 13 14 15 1 2 3 4 5";
        for (more, all) in [
            (at("0.0033", "-0.0001", "<tag k='bus' v='yes'/>"), "11 12 41 13 14 15 1 2 3 4 5"),
            (at("0.0033", "-0.0001", "<tag k='tram' v='yes'/>"), have),
            (at("0.0033", "-0.0001", "<tag k='bus' v='no'/>"), have),
            // Too far, and at the street the route doesn't take.
            (at("0.0033", "-0.0003", ""), have),
            (at("0.00355", "0.0008", ""), have),
            // A second object for a platform the route has, with its name or without.
            (at("0.0034", "-0.0001", ""), have),
            (at("0.0034", "-0.0001", "<tag k='name' v='S3'/>"), have),
        ] {
            assert_eq!(after(have, &more)?.0, all, "{more}");
        }
        let e = town("1 2 3", "")?;
        assert!(missing_stops(&e.document().snapshot, 9, 20., &|| false).is_err_and(|e| e == "Cancelled"));
        // It can be stopped to the end.
        let looks = std::cell::Cell::new(0);
        let count = || looks.replace(looks.get() + 1) < i32::MAX;
        missing_stops(&e.document().snapshot, 9, 20., &count)?;
        for stop in 0..looks.get() {
            let left = std::cell::Cell::new(stop);
            let go = || left.replace(left.get() - 1) > 0;
            assert!(missing_stops(&e.document().snapshot, 9, 20., &go).is_err(), "{stop} of {}", looks.get());
        }
        assert!(looks.get() > 9 + 2 * 3, "more than once for each stop: {}", looks.get());
        Ok(())
    }

    #[test]
    fn a_platform_on_the_road_tells_no_side() -> Result<(), String> {
        // Five on the middle of the street, of which none tells the side, and one stop on the right.
        let middle: String = (1..=5)
            .map(|n| {
                format!("<node id='5{n}' lat='0' lon='0.00{n}3'><tag k='public_transport' v='platform'/><tag k='name' v='M{n}'/></node>")
            })
            .collect();
        for (members, all) in [("51 52 53 54 55 11 1 2 3 4 5", "12 13 14 15"), ("51 52 53 54 55 21 1 2 3 4 5", "22 23 24 25")] {
            let (after, _) = after(members, &middle)?;
            assert!(all.split(' ').all(|n| after.split(' ').any(|m| m == n)), "{after}");
        }
        Ok(())
    }

    #[test]
    fn a_route_that_is_not_wholly_loaded_is_refused() -> Result<(), String> {
        for members in ["99 15 1 2 3 4 5", "11 15 1 2 8 4 5"] {
            assert!(after(members, "").is_err_and(|e| e.contains("Download its members")), "{members}");
        }
        Ok(())
    }

    #[test]
    fn the_other_half_of_a_stop_has_its_access() -> Result<(), String> {
        // Stop position 42 is in the route, so that those are looked for too.
        let more = "<node id='42' lat='0' lon='0.0011'><tag k='public_transport' v='stop_position'/><tag k='name' v='S0'/></node>";
        for (have, base, new) in [("32", "stop", (12, "platform")), ("12", "platform", (32, "stop"))] {
            for suffix in ["", "_entry_only", "_exit_only"] {
                let mut e = town(&format!("42 11 {have} 13 1 2 3"), more)?;
                let role = Some(format!("{base}{suffix}"));
                e.apply([Edit::Role { relation: 9, at: 2, role }])?;
                let fix = missing_stops(&e.document().snapshot, 9, 20., &|| true)?.fix.ok_or("nothing found")?;
                e.apply(fix.edits(&e.document().snapshot)?)?;
                let Some(Element::Relation { members, .. }) = e.document().snapshot.get(ObjectId::Relation(9)).map(|o| &o.element) else {
                    return Err("gone".into());
                };
                let added = members.iter().find(|m| xml::identity(m.target) == ("node", new.0)).ok_or("not added")?;
                assert_eq!(added.role, Some(format!("{}{suffix}", new.1)), "{have}");
            }
        }
        Ok(())
    }
}
