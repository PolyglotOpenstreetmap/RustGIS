//! Tags of a stop under version 2 of the scheme, and moving them to the platform node. See
//! doc/PTTOOLS.md. Written from the public description of PT Assistant, not its code.
use crate::check::{is, is_platform, live, stop_tags, tag};
use crate::line::{Notes, Plan, metres, position};
use crate::position::vehicle;
use rustgis_data::osm::model::{Element, Member, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::{Evidence, Mode, route_stops};
use rustgis_osm_editor::edit::Edit;
use std::collections::BTreeSet;

/// The vehicles a stop can be for, as their tag.
pub const VEHICLES: [&str; 10] = ["bus", "coach", "trolleybus", "share_taxi", "tram", "light_rail", "subway", "train", "monorail", "ferry"];
/// What a stop can have, each `yes` or `no`.
pub const FEATURES: [&str; 6] = ["shelter", "bench", "bin", "lit", "tactile_paving", "wheelchair"];
/// The texts of a stop.
pub const TEXTS: [&str; 5] = ["name", "ref", "route_ref", "network", "operator"];

/// How far a stop position may be from its platform, in metres.
const BESIDE: f64 = 60.;

/// What the dialog shows and changes. Tags it doesn't know stay as they are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stop {
    /// Where the vehicle stops, on the way; if not, where one waits.
    pub position: bool,
    pub vehicles: [bool; VEHICLES.len()],
    pub texts: [String; TEXTS.len()],
    /// The value of each feature; empty without one.
    pub features: [String; FEATURES.len()],
}

/// Whether the node is part of a road or a track.
fn on_a_way(data: &Snapshot, id: ObjectId) -> bool {
    let way = |id| live(data, id).is_some_and(|o| !is_platform(o) && ["highway", "railway", "route"].iter().any(|k| tag(o, k).is_some()));
    matches!(id, ObjectId::Node(_)) && data.parents(id).any(|p| matches!(p.parent, ObjectId::Way(_)) && way(p.parent))
}

/// The vehicle that a tag from before version 2 tells, and those of its kind. `highway=bus_stop` and
/// `railway=stop` are also used for the others, so one of those that is tagged says more; one of
/// another kind stops there besides.
fn told(object: &Object, highway: bool) -> Option<(&'static str, &'static [&'static str])> {
    const ROAD: &[&str] = &["bus", "coach", "trolleybus", "share_taxi"];
    const RAIL: &[&str] = &["tram", "light_rail", "subway", "train", "monorail"];
    Some(match (tag(object, "highway").filter(|_| highway), tag(object, "railway"), tag(object, "amenity")) {
        (Some("bus_stop"), _, _) => ("bus", ROAD),
        (_, Some("tram_stop"), _) => ("tram", RAIL),
        (_, Some("stop" | "halt"), _) => ("train", RAIL),
        (_, _, Some("ferry_terminal")) => ("ferry", &["ferry"]),
        _ => return None,
    })
}

/// The vehicle that only such a tag tells, if any.
fn implied(object: &Object) -> Option<&'static str> {
    let (vehicle, kind) = told(object, true)?;
    (tag(object, vehicle).is_none() && !kind.iter().any(|v| is(object, v, "yes"))).then_some(vehicle)
}

/// Whether the vehicle stops there, as far as the tags say. Without a vehicle that is `yes` any may.
pub(crate) fn serves(object: &Object, vehicle: &str) -> bool {
    let yes = |v: &str| is(object, v, "yes");
    tag(object, vehicle) != Some("no") && (yes(vehicle) || implied(object) == Some(vehicle) || !VEHICLES.into_iter().any(yes))
}

/// Reads a node or a way for the dialog, the tags of before version 2 too. `None` for a relation and
/// for a road or a track.
pub fn read(data: &Snapshot, id: ObjectId) -> Option<Stop> {
    let object = live(data, id).filter(|o| !matches!(o.element, Element::Relation { .. }))?;
    let road = matches!(id, ObjectId::Way(_)) && !is_platform(object);
    if road && (tag(object, "highway").is_some() || tag(object, "railway").is_some()) {
        return None;
    }
    let on = on_a_way(data, id);
    let position = is(object, "public_transport", "stop_position") || (on && !is(object, "public_transport", "platform"));
    let old = implied(object);
    let text = |k: &str| tag(object, k).unwrap_or_default().to_owned();
    Some(Stop {
        position,
        vehicles: VEHICLES.map(|v| is(object, v, "yes") || old == Some(v)),
        texts: TEXTS.map(text),
        features: FEATURES.map(text),
    })
}

/// The edits that give the object the tags of `stop`. A platform for buses keeps or gets
/// `highway=bus_stop` when it is a node, as most maps draw that. One without buses keeps the one it has
/// while its vehicles stay the same. A vehicle that isn't chosen but that another old tag tells gets `no`.
pub fn write(data: &Snapshot, id: ObjectId, stop: &Stop) -> Result<Vec<Edit>, String> {
    let (object, was) = live(data, id).zip(read(data, id)).ok_or("Select a stop, or a node or platform to make one")?;
    if stop.position && !on_a_way(data, id) {
        return Err("A stop position has to be a node of a road or a track".into());
    }
    if !stop.vehicles.contains(&true) {
        return Err("Choose what stops there".into());
    }
    let chosen = |vehicle: &str| VEHICLES.iter().zip(stop.vehicles).any(|(v, on)| on && *v == vehicle);
    let bus = chosen("bus");
    let drops = (stop.position || (!bus && stop.vehicles != was.vehicles)) && is(object, "highway", "bus_stop");
    // Else it would be read as chosen again.
    let denied = told(object, !drops).filter(|(_, kind)| !kind.iter().any(|v| chosen(v))).map(|(v, _)| v);
    let mut edits = vec![];
    let mut set = |key: &str, value: Option<&str>| {
        if tag(object, key) != value {
            edits.push(Edit::Tag(id, key.into(), value.map(String::from)));
        }
    };
    set("public_transport", Some(if stop.position { "stop_position" } else { "platform" }));
    for (vehicle, on) in VEHICLES.iter().zip(stop.vehicles) {
        // A `no` that was mapped says more than nothing.
        match (on, tag(object, vehicle)) {
            (true, _) => set(vehicle, Some("yes")),
            (false, None | Some("yes")) if denied == Some(*vehicle) => set(vehicle, Some("no")),
            (false, Some("yes")) => set(vehicle, None),
            _ => {}
        }
    }
    for (key, value) in TEXTS.iter().zip(&stop.texts).chain(FEATURES.iter().zip(&stop.features)) {
        set(key, Some(value.trim()).filter(|v| !v.is_empty()));
    }
    if bus && !stop.position && matches!(id, ObjectId::Node(_)) && tag(object, "highway").is_none() {
        set("highway", Some("bus_stop"));
    } else if drops {
        set("highway", None);
    }
    Ok(edits)
}

/// Whether a tag is about the stop as a whole, and belongs on the one object that stands for it. What
/// is about the platform itself, such as its surface, stays there.
fn detail(key: &str) -> bool {
    let base = key.split(':').next().unwrap_or_default();
    [
        "name",
        "alt_name",
        "official_name",
        "short_name",
        "ref",
        "local_ref",
        "route_ref",
        "network",
        "operator",
        "zone",
        "gtfs",
        "shelter",
        "bench",
        "bin",
        "lit",
        "url",
        "website",
    ]
    .contains(&base)
        || VEHICLES.contains(&key)
}

/// Why the stop position of a platform isn't known.
#[derive(Clone, Copy, PartialEq)]
enum No {
    /// None is loaded.
    Found,
    /// So many are as near as each other.
    Choice(usize),
    /// A member of the stop area that may be it isn't loaded.
    Loaded,
}

/// The stop position of a platform: the one of its stop area, or the nearest with its name.
fn stop_position(data: &Snapshot, platforms: &[ObjectId]) -> Result<ObjectId, No> {
    let position_node = |id: ObjectId| live(data, id).is_some_and(|o| is(o, "public_transport", "stop_position"));
    let near = |id| platforms.iter().filter_map(|p| Some(metres(position(data, *p)?, position(data, id)?))).min_by(f64::total_cmp);
    let mut found = vec![];
    for area in platforms.iter().flat_map(|p| data.parents(*p)).map(|p| p.parent) {
        let Some(Element::Relation { members, .. }) =
            live(data, area).filter(|o| is(o, "public_transport", "stop_area")).map(|o| &o.element)
        else {
            continue;
        };
        let platform = |m: &Member| m.role.as_deref().is_some_and(|r| r.starts_with("platform"));
        if members.iter().any(|m| matches!(m.target, ObjectId::Node(_)) && data.get(m.target).is_none() && !platform(m)) {
            return Err(No::Loaded);
        }
        found.extend(members.iter().map(|m| m.target).filter(|id| position_node(*id)));
    }
    let names: Vec<&str> = platforms.iter().filter_map(|p| tag(live(data, *p)?, "name")).filter(|n| !n.is_empty()).collect();
    // Those of the stop area belong to it however far they are.
    let within = if found.is_empty() { BESIDE } else { f64::INFINITY };
    if found.is_empty() {
        found = (data.objects())
            .filter(|o| {
                matches!(o.element, Element::Node { .. }) && position_node(o.id()) && tag(o, "name").is_some_and(|n| names.contains(&n))
            })
            .map(Object::id)
            .collect();
    }
    let mut found: Vec<(f64, ObjectId)> =
        found.into_iter().filter_map(|id| Some((near(id)?, id))).filter(|(far, _)| *far <= within).collect();
    found.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    found.dedup_by_key(|(_, id)| *id);
    match found[..] {
        [] => Err(No::Found),
        [(_, id)] => Ok(id),
        // The stop of the other direction may be as near.
        [(a, _), ..] => match found.iter().filter(|(far, _)| far - a <= 5.).count() {
            1 => found.first().map(|(_, id)| *id).ok_or(No::Found),
            n => Err(No::Choice(n)),
        },
    }
}

/// Whether what is at `at` of the members is a platform other than `ours`, and at the stop position:
/// `None` when it isn't loaded where that platform is.
fn other_platform(data: &Snapshot, members: &[Member], at: Option<usize>, stop: ObjectId, ours: &[ObjectId]) -> Option<bool> {
    let Some(member) = at.and_then(|at| members.get(at)).filter(|m| !ours.contains(&m.target)) else { return Some(false) };
    let object = live(data, member.target);
    if !member.role.as_deref().is_some_and(|r| r.starts_with("platform")) && !object.is_some_and(is_platform) {
        return Some(false);
    }
    Some(metres(position(data, member.target)?, position(data, stop)?) <= BESIDE)
}

/// Whether the route has the platform at `at` of its members with a stop position other than `stop`.
fn taken(data: &Snapshot, route: i64, at: usize, stop: ObjectId) -> bool {
    route_stops(data, route).is_ok_and(|found| {
        found.visits.iter().any(|visit| {
            matches!(visit.evidence, Evidence::Pair { stop: own, platform }
                if platform.occurrence.position == at && own.member.target != stop)
        })
    })
}

/// Whether the stop position at `at` in a route is for one of our platforms, by what is beside it there.
/// `None` when nothing tells.
fn for_ours(data: &Snapshot, route: i64, members: &[Member], at: usize, ours: &[ObjectId]) -> Option<bool> {
    let stop = members.get(at)?.target;
    let beside = [at.checked_sub(1), at.checked_add(1)];
    if beside.iter().flatten().filter_map(|at| members.get(*at)).any(|m| ours.contains(&m.target)) {
        return Some(true);
    }
    let other = |at: usize| other_platform(data, members, Some(at), stop, ours) == Some(true) && !taken(data, route, at, stop);
    beside.into_iter().flatten().any(other).then_some(false)
}

/// Whether vehicles at the stop position also stop for another platform, as in the middle of a road with
/// a platform on each side: a route has it beside another one, or a stop area has only this stop position
/// and another platform.
fn shared(data: &Snapshot, stop: ObjectId, ours: &[ObjectId]) -> bool {
    data.parents(stop).any(|p| {
        let Some((object, id, members)) = live(data, p.parent).and_then(|o| match &o.element {
            Element::Relation { id, members } => Some((o, *id, members)),
            _ => None,
        }) else {
            return false;
        };
        if is(object, "type", "route") {
            let public = tag(object, "route").and_then(Mode::of_route).is_some_and(Mode::public_transport);
            return public
                && members.get(p.position).is_some_and(|m| m.target == stop)
                && for_ours(data, id, members, p.position, ours) == Some(false);
        }
        let position_node = |m: &Member| live(data, m.target).is_some_and(|o| is(o, "public_transport", "stop_position"));
        is(object, "public_transport", "stop_area")
            && members.iter().filter(|m| position_node(m)).count() == 1
            && (0..members.len()).any(|at| other_platform(data, members, Some(at), stop, ours) != Some(false))
    })
}

/// Moves what is about the stop from the platform `way` and from the stop position to the platform
/// `node`, with their places in the routes. The stop position keeps that and its vehicles. `keep` leaves
/// `public_transport=platform` on the way. A value the node has otherwise stays where it is, and is told.
/// A stop position that another platform uses too keeps what it has, and its place in the routes that stop
/// at that one. The node then only gets the vehicles of the routes that stop there.
/// It runs on the interface's thread: it reads the objects at the stop, and goes through all of them once
/// where the platform is in no stop area.
pub fn transfer(data: &Snapshot, node: ObjectId, way: Option<ObjectId>, keep: bool) -> Result<Plan, String> {
    let to = live(data, node)
        .filter(|_| matches!(node, ObjectId::Node(_)) && !on_a_way(data, node))
        .ok_or("Select the platform node, beside the road")?;
    let way = match way {
        Some(id) => Some((
            id,
            live(data, id).filter(|o| matches!(id, ObjectId::Way(_)) && is_platform(o)).ok_or("The selected way isn't a platform")?,
        )),
        None => None,
    };
    let platforms: Vec<ObjectId> = way.iter().map(|(id, _)| *id).chain([node]).collect();
    let found = stop_position(data, &platforms);
    let stop = found.ok().and_then(|id| Some((id, live(data, id)?)));
    if found == Err(No::Loaded) {
        return Err("Not all of the stop area is loaded. Download its members first.".into());
    }
    if way.is_none() && matches!(found, Err(No::Choice(_))) {
        return Err("Several stop positions are as near. Put the right one in a stop area with the platform first.".into());
    }
    if way.is_none() && stop.is_none() {
        return Err("No platform way is selected and no stop position was found nearby".into());
    }
    let mut plan = Plan::default();
    let mut tags = to.tags.clone();
    let mut differ = 0;
    let mut give = |from: ObjectId, object: &Object, vehicles: bool, edits: &mut Vec<Edit>| {
        for (key, value) in object.tags.iter().filter(|(k, _)| detail(k)) {
            let vehicle = VEHICLES.contains(&key.as_str());
            match tags.iter().find(|(k, _)| k == key) {
                Some((_, own)) if own != value => {
                    differ += 1;
                    continue;
                }
                Some(_) => {}
                None => {
                    tags.push((key.clone(), value.clone()));
                    edits.push(Edit::Tag(node, key.clone(), Some(value.clone())));
                }
            }
            if !(vehicle && vehicles) {
                edits.push(Edit::Tag(from, key.clone(), None));
            }
        }
    };
    if let Some((id, object)) = way {
        give(id, object, false, &mut plan.edits);
        if !keep && is(object, "public_transport", "platform") {
            plan.edits.push(Edit::Tag(id, "public_transport".into(), None));
            // It is still a platform on the map.
            if tag(object, "highway").is_none() && tag(object, "railway").is_none() {
                let rail = ["tram", "light_rail", "subway", "train", "monorail"].iter().any(|v| is(object, v, "yes"));
                plan.edits.push(Edit::Tag(id, if rail { "railway" } else { "highway" }.into(), Some("platform".into())));
            }
        }
    }
    let shared = stop.is_some_and(|(id, _)| shared(data, id, &platforms));
    if let Some((id, object)) = stop.filter(|_| !shared) {
        give(id, object, true, &mut plan.edits);
    }
    if !is(to, "public_transport", "platform") {
        plan.edits.push(Edit::Tag(node, "public_transport".into(), Some("platform".into())));
    }

    let (mut routes, mut others, mut unknown) = (0, 0, 0);
    let mut vehicles: BTreeSet<&str> = BTreeSet::new();
    let from: Vec<ObjectId> = way.iter().map(|(id, _)| *id).chain(stop.iter().map(|(id, _)| *id)).collect();
    let mut relations: Vec<i64> = (from.iter().flat_map(|id| data.parents(*id)))
        .filter_map(|p| match p.parent {
            ObjectId::Relation(id) => Some(id),
            _ => None,
        })
        .collect();
    relations.sort_unstable();
    relations.dedup();
    for relation in relations {
        let Some((object, members)) = live(data, ObjectId::Relation(relation)).and_then(|o| match &o.element {
            Element::Relation { members, .. } => Some((o, members)),
            _ => None,
        }) else {
            continue;
        };
        let has = |id: ObjectId| members.iter().any(|m| m.target == id);
        if is(object, "type", "route") {
            // In a walking route the way is part of the path.
            let Some(mode) = tag(object, "route").and_then(Mode::of_route).filter(|m| m.public_transport()) else { continue };
            // One place for each visit: of a platform and a stop position beside each other, one stays.
            // The same object once more is the next visit.
            let mut new: Vec<Member> = vec![];
            let mut visit: BTreeSet<ObjectId> = BTreeSet::new();
            let (mut other, mut unsure) = (false, false);
            for (at, member) in members.iter().enumerate() {
                let mut ours = member.target == node || from.contains(&member.target);
                if shared && stop.is_some_and(|(id, _)| id == member.target) {
                    let told = for_ours(data, relation, members, at, &platforms);
                    ours = told == Some(true);
                    other |= told == Some(false);
                    unsure |= told.is_none();
                }
                if !ours {
                    visit.clear();
                    new.push(member.clone());
                    continue;
                }
                if shared {
                    vehicles.extend(vehicle(mode));
                }
                if !visit.insert(member.target) {
                    visit = BTreeSet::from([member.target]);
                }
                let role = member.role.as_deref().unwrap_or_default();
                let suffix = ["_entry_only", "_exit_only"].into_iter().find(|s| role.ends_with(s)).unwrap_or_default();
                let first = visit.len() == 1;
                match new.last_mut().filter(|_| !first) {
                    // Only one of the two may say that one can't get on or off.
                    Some(last) if !suffix.is_empty() => last.role = Some(format!("platform{suffix}")),
                    Some(_) => {}
                    None if member.target == node => new.push(member.clone()),
                    None => new.push(Member { target: node, role: Some(format!("platform{suffix}")) }),
                }
            }
            others += usize::from(other);
            unknown += usize::from(unsure);
            if (other || unsure) && new == *members {
                continue;
            }
            plan.edits.extend((0..members.len()).rev().map(|at| Edit::RemoveMember { relation, at }));
            plan.edits.extend(new.into_iter().enumerate().map(|(at, member)| Edit::InsertMember { relation, at, member }));
            routes += 1;
        } else if is(object, "public_transport", "stop_area") && !has(node) {
            // The area has all of the stop: nothing leaves it.
            let member = Member { target: node, role: Some("platform".into()) };
            plan.edits.push(Edit::InsertMember { relation, at: members.len(), member });
        }
    }
    if shared {
        // The routes that had the node before stop there too.
        let routes = data.parents(node).filter_map(|p| live(data, p.parent)).filter(|o| is(o, "type", "route"));
        let modes = routes.filter_map(|o| tag(o, "route").and_then(Mode::of_route)).filter(|m| m.public_transport());
        vehicles.extend(modes.filter_map(vehicle));
    }
    // From the stop position they came along above, unless that is shared.
    for name in vehicles {
        if !stop.is_some_and(|(_, object)| is(object, name, "yes")) {
            continue;
        }
        match tags.iter().find(|(k, _)| k == name) {
            Some((_, own)) => differ += usize::from(own != "yes"),
            None => plan.edits.push(Edit::Tag(node, name.into(), Some("yes".into()))),
        }
    }
    let notes: Notes = vec![
        ("Routes that now have the platform node", routes),
        ("Routes that keep the stop position, as they stop there for another platform", others),
        ("Routes that keep the stop position, as it isn't known for which platform they stop", unknown),
        ("Stop positions that keep their details, as another platform uses them too", usize::from(shared)),
        ("Tags left where they were, as the node has another value", differ),
        ("Stop positions left as they are, as they are as near as each other", if let Err(No::Choice(n)) = found { n } else { 0 }),
    ];
    plan.notes = notes.into_iter().filter(|(_, n)| *n > 0).collect();
    Ok(plan)
}

/// Whether the dialog should offer to fill in this object: it is a stop already, or a node.
pub fn suits(data: &Snapshot, id: ObjectId) -> bool {
    read(data, id).is_some() && live(data, id).is_some_and(|o| matches!(id, ObjectId::Node(_)) || stop_tags(o))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::{model::NodeId, xml};
    use rustgis_osm_editor::edit::Editor;

    const WAY: ObjectId = ObjectId::Way(1);

    fn node(n: i64) -> ObjectId {
        ObjectId::Node(NodeId(n))
    }

    /// Road 1 over the nodes 1, 2 and 3; 4 is beside it, and so is platform way 2.
    fn town(tags: &[(ObjectId, &str)], more: &str) -> Result<Editor, String> {
        let mut text = String::from("<osm version='0.6'>");
        let t = |id: ObjectId| -> String {
            let all = tags.iter().filter(|(o, _)| *o == id).flat_map(|(_, t)| t.split('|')).filter_map(|t| t.split_once('='));
            all.map(|(k, v)| format!("<tag k='{k}' v='{v}'/>")).collect()
        };
        for (n, lat, lon) in
            [(1, 0., 0.001), (2, 0., 0.002), (3, 0., 0.003), (4, -0.0001, 0.002), (5, -0.0001, 0.0021), (6, -0.0001, 0.0022)]
        {
            text += &format!("<node id='{n}' lat='{lat}' lon='{lon}'>{}</node>", t(node(n)));
        }
        text += "<way id='1'><nd ref='1'/><nd ref='2'/><nd ref='3'/><tag k='highway' v='primary'/></way>";
        text += &format!("<way id='2'><nd ref='5'/><nd ref='6'/>{}</way>{more}</osm>", t(ObjectId::Way(2)));
        Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    fn tags(e: &Editor, id: ObjectId) -> String {
        let mut all: Vec<_> =
            (live(&e.document().snapshot, id).into_iter()).flat_map(|o| &o.tags).map(|(k, v)| format!("{k}={v}")).collect();
        all.sort();
        all.join("|")
    }

    #[test]
    fn an_old_stop_gets_the_tags_of_version_2() -> Result<(), String> {
        let mut e = town(&[(node(4), "highway=bus_stop|name=A|tram=no|note=x"), (node(2), "railway=tram_stop")], "")?;
        let data = &e.document().snapshot;
        let mut stop = read(data, node(4)).ok_or("not read")?;
        assert_eq!((stop.position, stop.vehicles.iter().filter(|v| **v).count(), stop.texts[0].as_str()), (false, 1, "A"));
        assert_eq!(read(data, node(2)).map(|s| (s.position, s.vehicles[4])), Some((true, true)));
        assert!(read(data, WAY).is_none(), "a road is no stop");
        stop.texts[1] = " 17 ".into();
        stop.features[1] = "yes".into();
        let edits = write(data, node(4), &stop)?;
        e.apply(edits)?;
        assert_eq!(tags(&e, node(4)), "bench=yes|bus=yes|highway=bus_stop|name=A|note=x|public_transport=platform|ref=17|tram=no");
        // The same again changes nothing, and what is emptied goes.
        let data = &e.document().snapshot;
        let mut stop = read(data, node(4)).ok_or("not read")?;
        assert_eq!(write(data, node(4), &stop)?, []);
        stop.texts[1].clear();
        stop.vehicles = VEHICLES.map(|v| v == "coach");
        let edits = write(data, node(4), &stop)?;
        e.apply(edits)?;
        assert_eq!(tags(&e, node(4)), "bench=yes|coach=yes|name=A|note=x|public_transport=platform|tram=no");
        Ok(())
    }

    #[test]
    fn what_makes_no_stop_is_refused() -> Result<(), String> {
        let e = town(&[], "")?;
        let data = &e.document().snapshot;
        let bus = Stop { vehicles: VEHICLES.map(|v| v == "bus"), ..Stop::default() };
        assert!(write(data, node(4), &Stop::default()).is_err(), "nothing stops there");
        assert!(write(data, node(4), &Stop { position: true, ..bus.clone() }).is_err(), "not on a road");
        assert!(write(data, WAY, &bus).is_err() && write(data, ObjectId::Relation(9), &bus).is_err());
        assert_eq!(write(data, node(2), &Stop { position: true, ..bus })?.len(), 2);
        assert!(suits(data, node(4)) && !suits(data, ObjectId::Way(2)));
        Ok(())
    }

    #[test]
    fn details_go_to_the_platform_node() -> Result<(), String> {
        let relations = "<relation id='9'><member type='node' ref='2' role='stop'/><member type='way' ref='2' role='platform_exit_only'/><member type='way' ref='1' role=''/><tag k='type' v='route'/><tag k='route' v='bus'/></relation>
            <relation id='8'><member type='way' ref='2' role='platform'/><member type='node' ref='2' role='stop'/><tag k='type' v='public_transport'/><tag k='public_transport' v='stop_area'/></relation>";
        let on = [
            (node(2), "public_transport=stop_position|bus=yes|name=A|zone=3"),
            (node(4), "highway=bus_stop|ref=1"),
            (ObjectId::Way(2), "public_transport=platform|bus=yes|name=A|ref=2|shelter=yes|tactile_paving=yes|wheelchair=no"),
        ];
        let mut e = town(&on, relations)?;
        let text = |e: &Editor| xml::write(e.document()).map_err(|e| e.to_string());
        let before = text(&e)?;
        let plan = transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?;
        assert_eq!(
            plan.notes,
            [("Routes that now have the platform node", 1), ("Tags left where they were, as the node has another value", 1)]
        );
        plan.clone().apply(&mut e)?;
        assert_eq!(tags(&e, node(4)), "bus=yes|highway=bus_stop|name=A|public_transport=platform|ref=1|shelter=yes|zone=3");
        assert_eq!(tags(&e, node(2)), "bus=yes|public_transport=stop_position");
        assert_eq!(tags(&e, ObjectId::Way(2)), "highway=platform|ref=2|tactile_paving=yes|wheelchair=no");
        let members = |e: &Editor, id| match live(&e.document().snapshot, ObjectId::Relation(id)).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => {
                members.iter().map(|m| format!("{}:{}", xml::identity(m.target).1, m.role.as_deref().unwrap_or_default())).collect()
            }
            _ => vec![],
        };
        assert_eq!(members(&e, 9), ["4:platform_exit_only", "1:"]);
        assert_eq!(members(&e, 8), ["2:platform", "2:stop", "4:platform"]);
        assert!(e.undo() && text(&e)? == before && !e.undo());
        // Without the way, and keeping the tag on it.
        transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), true)?.apply(&mut e)?;
        assert!(tags(&e, ObjectId::Way(2)).contains("public_transport=platform"));
        assert!(transfer(&e.document().snapshot, node(2), None, false).is_err(), "it is on the road");
        assert!(transfer(&e.document().snapshot, node(4), Some(WAY), false).is_err());
        let e = town(&[], "")?;
        assert!(transfer(&e.document().snapshot, node(4), None, false).is_err());
        Ok(())
    }

    #[test]
    fn a_stop_of_a_monorail_can_be_customized() -> Result<(), String> {
        let mut e = town(&[(node(4), "public_transport=platform|monorail=yes")], "")?;
        let mut stop = read(&e.document().snapshot, node(4)).ok_or("not read")?;
        stop.texts[0] = "A".into();
        let edits = write(&e.document().snapshot, node(4), &stop)?;
        e.apply(edits)?;
        assert_eq!(tags(&e, node(4)), "monorail=yes|name=A|public_transport=platform");
        Ok(())
    }

    #[test]
    fn an_old_tag_still_counts_beside_another_vehicle() -> Result<(), String> {
        for (old, named, new) in [
            ("highway=bus_stop|monorail=yes", "bus monorail", "bus=yes|highway=bus_stop|monorail=yes"),
            ("highway=bus_stop|tram=yes", "bus tram", "bus=yes|highway=bus_stop|tram=yes"),
            ("bus=yes|railway=tram_stop", "bus tram", "bus=yes|highway=bus_stop|railway=tram_stop|tram=yes"),
            // These say which vehicle of its kind it is for.
            ("highway=bus_stop|coach=yes", "coach", "coach=yes|highway=bus_stop"),
            ("railway=stop|subway=yes", "subway", "railway=stop|subway=yes"),
            ("bus=no|highway=bus_stop|tram=yes", "tram", "bus=no|highway=bus_stop|tram=yes"),
        ] {
            let mut e = town(&[(node(4), &format!("{old}|public_transport=platform"))], "")?;
            let data = &e.document().snapshot;
            let stop = read(data, node(4)).ok_or("not read")?;
            let on: Vec<&str> = VEHICLES.into_iter().zip(stop.vehicles).filter(|(_, on)| *on).map(|(v, _)| v).collect();
            let object = live(data, node(4)).ok_or("gone")?;
            assert_eq!(VEHICLES.into_iter().filter(|v| serves(object, v)).collect::<Vec<_>>(), on, "{old}");
            assert_eq!(on.into_iter().collect::<BTreeSet<_>>(), named.split(' ').collect(), "{old}");
            let edits = write(data, node(4), &stop)?;
            e.apply(edits)?;
            let now = tags(&e, node(4));
            assert_eq!(now.split('|').filter(|t| *t != "public_transport=platform").collect::<Vec<_>>().join("|"), new, "{old}");
        }
        Ok(())
    }

    #[test]
    fn without_a_vehicle_an_old_stop_may_be_for_any() -> Result<(), String> {
        for (old, all) in [("highway=bus_stop", true), ("railway=stop", true), ("highway=bus_stop|tram=yes", false)] {
            let e = town(&[(node(4), old)], "")?;
            let object = live(&e.document().snapshot, node(4)).ok_or("gone")?;
            assert!(serves(object, "bus") && serves(object, "coach") == all && serves(object, "subway") == all, "{old}");
        }
        Ok(())
    }

    #[test]
    fn the_vehicles_that_are_chosen_are_read_again() -> Result<(), String> {
        for (old, chosen, new) in [
            ("railway=stop|subway=yes|coach=yes", "coach", "coach=yes|railway=stop|train=no"),
            ("railway=tram_stop|coach=yes", "coach", "coach=yes|railway=tram_stop|tram=no"),
            ("railway=tram_stop|tram=yes|coach=yes", "coach", "coach=yes|railway=tram_stop|tram=no"),
            ("railway=stop", "subway", "railway=stop|subway=yes"),
            ("highway=bus_stop|tram=yes", "tram", "tram=yes"),
            ("highway=bus_stop|railway=tram_stop|coach=yes", "ferry", "ferry=yes|railway=tram_stop|tram=no"),
            ("amenity=ferry_terminal", "tram", "amenity=ferry_terminal|ferry=no|tram=yes"),
        ] {
            let mut e = town(&[(node(4), &format!("{old}|public_transport=platform"))], "")?;
            let mut stop = read(&e.document().snapshot, node(4)).ok_or("not read")?;
            stop.vehicles = VEHICLES.map(|v| v == chosen);
            let edits = write(&e.document().snapshot, node(4), &stop)?;
            e.apply(edits)?;
            let now = tags(&e, node(4));
            assert_eq!(now.split('|').filter(|t| *t != "public_transport=platform").collect::<Vec<_>>().join("|"), new, "{old}");
            assert_eq!(read(&e.document().snapshot, node(4)).map(|s| s.vehicles), Some(stop.vehicles), "{old}");
            assert_eq!(write(&e.document().snapshot, node(4), &stop)?, [], "{old}");
        }
        Ok(())
    }

    #[test]
    fn a_vehicle_that_does_not_stop_is_not_filled_in() -> Result<(), String> {
        let e = town(&[(node(4), "highway=bus_stop|bus=no|name=A")], "")?;
        let stop = read(&e.document().snapshot, node(4)).ok_or("not read")?;
        assert!(!stop.vehicles.contains(&true));
        Ok(())
    }

    #[test]
    fn a_stop_area_says_which_stop_position() -> Result<(), String> {
        let area = |members: &str| {
            format!(
                "<relation id='8'><member type='node' ref='4' role='platform'/>{members}<tag k='type' v='public_transport'/><tag k='public_transport' v='stop_area'/></relation>"
            )
        };
        let of = |id: i64, role: &str| format!("<member type='node' ref='{id}' role='{role}'/>");
        // 1 is about 110 m away, 2 is near and has the name.
        let on = [
            (node(1), "public_transport=stop_position|name=A|zone=3"),
            (node(2), "public_transport=stop_position|name=A|zone=4"),
            (node(4), "highway=bus_stop|name=A"),
        ];
        let e = town(&on, &area(&of(1, "stop")))?;
        let zone = Edit::Tag(node(4), "zone".into(), Some("3".into()));
        assert!(transfer(&e.document().snapshot, node(4), None, false)?.edits.contains(&zone), "that of the area, however far");
        for role in ["stop", ""] {
            let e = town(&on, &area(&of(99, role)))?;
            assert!(transfer(&e.document().snapshot, node(4), None, false).is_err_and(|e| e.contains("stop area is loaded")), "{role}");
        }
        // Another platform that isn't loaded can't be it.
        let e = town(&on, &area(&of(99, "platform")))?;
        assert!(transfer(&e.document().snapshot, node(4), None, false).is_ok());
        Ok(())
    }

    #[test]
    fn a_walking_route_keeps_its_path() -> Result<(), String> {
        let on = [(node(4), "highway=bus_stop|name=A"), (ObjectId::Way(2), "public_transport=platform|highway=footway|name=A")];
        let route = |id, kind: &str| {
            format!(
                "<relation id='{id}'><member type='way' ref='2' role='forward'/><tag k='type' v='route'/><tag k='route' v='{kind}'/></relation>"
            )
        };
        let e = town(&on, &format!("{}{}", route(8, "foot"), route(9, "bus")))?;
        let plan = transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?;
        assert_eq!(plan.notes, [("Routes that now have the platform node", 1)]);
        assert!(plan.edits.iter().all(|e| !matches!(e, Edit::RemoveMember { relation: 8, .. } | Edit::InsertMember { relation: 8, .. })));
        Ok(())
    }

    #[test]
    fn stop_positions_as_near_as_each_other_are_told() -> Result<(), String> {
        let stop = "public_transport=stop_position|name=A";
        let on = [(node(4), "highway=bus_stop|name=A|bus=no"), (ObjectId::Way(2), "public_transport=platform|name=A|bus=yes")];
        let more = |id, lon: &str| {
            format!("<node id='{id}' lat='0' lon='{lon}'><tag k='public_transport' v='stop_position'/><tag k='name' v='A'/></node>")
        };
        let e = town(&[on.as_slice(), &[(node(2), stop)]].concat(), &more(7, "0.00201"))?;
        let plan = transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?;
        // The vehicle the two don't agree on is told too.
        let differ = ("Tags left where they were, as the node has another value", 1);
        assert_eq!(plan.notes, [differ, ("Stop positions left as they are, as they are as near as each other", 2)]);
        assert!(!plan.edits.iter().any(|e| matches!(e, Edit::Tag(id, ..) if [node(2), node(7)].contains(id))));
        assert!(transfer(&e.document().snapshot, node(4), None, false).is_err_and(|e| e.contains("as near")));
        let e = town(&[on.as_slice(), &[(node(2), stop)]].concat(), &more(7, "0.0023"))?;
        assert_eq!(transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?.notes, [differ]);
        Ok(())
    }

    #[test]
    fn each_visit_keeps_its_place_in_the_route() -> Result<(), String> {
        let on = [
            (node(2), "public_transport=stop_position|name=A"),
            (node(4), "highway=bus_stop|name=A"),
            (ObjectId::Way(2), "public_transport=platform"),
        ];
        let member = |m: &str| {
            let (id, role) = m.split_once(':').unwrap_or((m, ""));
            // `s` is the stop position, `w` the platform way, `n` the node and `r` the road.
            let (kind, id) =
                [("s", ("node", 2)), ("w", ("way", 2)), ("n", ("node", 4)), ("r", ("way", 1))].into_iter().find(|(k, _)| *k == id)?.1;
            Some(format!("<member type='{kind}' ref='{id}' role='{role}'/>"))
        };
        for (old, new) in [
            ("s:stop s:stop r", "platform platform -"),
            ("s:stop w:platform s:stop_exit_only w:platform r", "platform platform_exit_only -"),
            ("s:stop n:platform r", "platform -"),
            ("n:platform n:platform s:stop r", "platform platform -"),
            ("s:stop r s:stop", "platform - platform"),
        ] {
            let members: String = old.split(' ').filter_map(member).collect();
            let relation = format!("<relation id='9'>{members}<tag k='type' v='route'/><tag k='route' v='bus'/></relation>");
            let mut e = town(&on, &relation)?;
            transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?.apply(&mut e)?;
            let Some(Element::Relation { members, .. }) = live(&e.document().snapshot, ObjectId::Relation(9)).map(|o| &o.element) else {
                return Err("gone".into());
            };
            let told: Vec<&str> = (members.iter())
                .map(|m| {
                    if m.target == node(4) {
                        m.role.as_deref().unwrap_or_default()
                    } else if m.target == WAY {
                        "-"
                    } else {
                        "?"
                    }
                })
                .collect();
            assert_eq!(told.join(" "), new, "{old}");
        }
        Ok(())
    }

    /// One stop position in the middle of the road, with a platform on each side.
    #[test]
    fn the_routes_of_the_other_side_keep_their_stop() -> Result<(), String> {
        let on = [
            (node(2), "public_transport=stop_position|bus=yes|name=A|ref=1"),
            (node(4), "highway=bus_stop|name=A"),
            (ObjectId::Way(2), "public_transport=platform|name=A"),
        ];
        let other = "<node id='7' lat='0.0001' lon='0.002'><tag k='public_transport' v='platform'/></node>";
        let s = "<member type='node' ref='2' role='stop'/>";
        let ours = "<member type='way' ref='2' role='platform'/>";
        let theirs = "<member type='node' ref='7' role='platform'/>";
        let route = |id: i64, members: &str| {
            format!(
                "<relation id='{id}'>{members}<member type='way' ref='1' role=''/><tag k='type' v='route'/><tag k='route' v='bus'/></relation>"
            )
        };
        let targets = |e: &Editor, id| match live(&e.document().snapshot, ObjectId::Relation(id)).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => members.iter().map(|m| xml::identity(m.target).1).collect(),
            _ => vec![],
        };
        let more = [other, &route(10, &[s, ours].concat()), &route(11, &[s, theirs].concat()), &route(12, s)].concat();
        let mut e = town(&on, &more)?;
        let plan = transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?;
        assert_eq!(
            plan.notes,
            [
                ("Routes that now have the platform node", 1),
                ("Routes that keep the stop position, as they stop there for another platform", 1),
                ("Routes that keep the stop position, as it isn't known for which platform they stop", 1),
                ("Stop positions that keep their details, as another platform uses them too", 1),
            ]
        );
        plan.apply(&mut e)?;
        assert_eq!((targets(&e, 10), targets(&e, 11), targets(&e, 12)), (vec![4, 1], vec![2, 7, 1], vec![2, 1]));
        assert_eq!(tags(&e, node(2)), "bus=yes|name=A|public_transport=stop_position|ref=1");

        // The stop area tells it too, unless each platform has a stop position of its own.
        let area = |more: &str| {
            format!(
                "<relation id='8'>{s}{ours}{theirs}{more}<tag k='type' v='public_transport'/><tag k='public_transport' v='stop_area'/></relation>"
            )
        };
        let own = "<member type='node' ref='1' role='stop'/>";
        for (more, on, new) in
            [("", on.to_vec(), vec![2, 1]), (own, [&on[..], &[(node(1), "public_transport=stop_position")]].concat(), vec![4, 1])]
        {
            let mut e = town(&on, &[other, &route(12, s), &area(more)].concat())?;
            transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?.apply(&mut e)?;
            assert_eq!(targets(&e, 12), new, "{more}");
        }
        Ok(())
    }

    const S: &str = "<member type='node' ref='2' role='stop'/>";
    const OURS: &str = "<member type='way' ref='2' role='platform'/>";
    const THEIRS: &str = "<member type='node' ref='7' role='platform'/>";

    fn line(id: i64, mode: &str, members: &str) -> String {
        format!("<relation id='{id}'>{members}<tag k='type' v='route'/><tag k='route' v='{mode}'/></relation>")
    }

    fn targets(e: &Editor, id: i64) -> Vec<i64> {
        match live(&e.document().snapshot, ObjectId::Relation(id)).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => members.iter().map(|m| xml::identity(m.target).1).collect(),
            _ => vec![],
        }
    }

    /// The platform beside it in the list is that of the stop before or after.
    #[test]
    fn the_platform_of_the_next_stop_does_not_share_this_one() -> Result<(), String> {
        let on = [(node(2), "public_transport=stop_position|bus=yes|name=A"), (node(4), "highway=bus_stop|name=A")];
        let more = "<node id='7' lat='0.0001' lon='0.0023'><tag k='public_transport' v='platform'/></node>
            <node id='8' lat='0' lon='0.0024'><tag k='public_transport' v='stop_position'/></node>";
        let next = "<member type='node' ref='8' role='stop'/>";
        for (members, new) in [([next, THEIRS, S], [8, 7, 4]), ([S, THEIRS, next], [4, 7, 8])] {
            let mut e = town(&on, &[more, &line(10, "bus", &members.concat())].concat())?;
            transfer(&e.document().snapshot, node(4), None, false)?.apply(&mut e)?;
            assert_eq!(targets(&e, 10), new);
            assert_eq!(tags(&e, node(2)), "bus=yes|public_transport=stop_position");
        }
        Ok(())
    }

    #[test]
    fn a_shared_stop_tells_the_vehicles_of_the_routes_that_move() -> Result<(), String> {
        let stop = "public_transport=stop_position|bus=yes|name=A|tram=yes|trolleybus=yes";
        let other = "<node id='7' lat='0.0001' lon='0.002'><tag k='public_transport' v='platform'/></node>";
        // The tram has the stop position in the route, or only the platform, or the node already.
        for (own, new, differ) in [
            ("bus=yes|name=A", "bus=yes|name=A|public_transport=platform|tram=yes", 0),
            ("name=A|tram=no", "name=A|public_transport=platform|tram=no", 1),
        ] {
            for tram in [[S, OURS].concat(), OURS.into(), "<member type='node' ref='4' role='platform'/>".into()] {
                let more = [other, &line(10, "tram", &tram), &line(11, "trolleybus", &[S, THEIRS].concat())].concat();
                let mut e = town(&[(node(2), stop), (node(4), own), (ObjectId::Way(2), "public_transport=platform")], &more)?;
                let plan = transfer(&e.document().snapshot, node(4), Some(ObjectId::Way(2)), false)?;
                assert_eq!(plan.notes.iter().filter(|(text, _)| text.starts_with("Tags left")).map(|(_, n)| *n).sum::<usize>(), differ);
                plan.apply(&mut e)?;
                assert_eq!((tags(&e, node(4)).as_str(), targets(&e, 10), targets(&e, 11)), (new, vec![4], vec![2, 7]));
                assert_eq!(tags(&e, node(2)), "bus=yes|name=A|public_transport=stop_position|tram=yes|trolleybus=yes");
            }
        }
        Ok(())
    }
}
