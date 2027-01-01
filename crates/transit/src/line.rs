//! Tools for the routes of a line: version 2 of the scheme, the opposite direction and the route
//! master. See doc/PTTOOLS.md. Written from the public description of PT Assistant, not its code.
use crate::check::{is, is_platform, live, stop_tags, tag};
use rustgis_data::osm::model::{Element, Member, NodeId, Object, ObjectId, Position, Snapshot};
use rustgis_data::osm::pt::{Mode, passage};
use rustgis_osm_editor::edit::{Edit, Editor, Operation};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// How far apart the two stops of a pair across the road, or around a crossing, may be, in metres.
const ACROSS: f64 = 200.;

/// What a tool leaves to look at, each to be translated, with how many.
pub type Notes = Vec<(&'static str, usize)>;

/// Changes to apply as one undo step.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub edits: Vec<Edit>,
    /// A relation to create, and the route master it goes in.
    pub new: Option<New>,
    pub notes: Notes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct New {
    pub tags: Vec<(String, String)>,
    pub members: Vec<Member>,
    pub master: Option<i64>,
}

impl Plan {
    /// Applies all of it or nothing. Gives the relation created.
    pub fn apply(self, editor: &mut Editor) -> Result<Option<ObjectId>, String> {
        editor.together(|editor| {
            editor.apply(self.edits)?;
            let Some(new) = self.new else { return Ok(None) };
            let id = editor.geometry(Operation::Relate { tags: new.tags, members: new.members })?;
            if let Some(relation) = new.master {
                let at = members(&editor.document().snapshot, relation).map_or(0, <[Member]>::len);
                editor.apply([Edit::InsertMember { relation, at, member: Member { target: id, role: Some(String::new()) } }])?;
            }
            Ok(Some(id))
        })
    }
}

fn members(data: &Snapshot, relation: i64) -> Option<&[Member]> {
    match &live(data, ObjectId::Relation(relation))?.element {
        Element::Relation { members, .. } => Some(members),
        _ => None,
    }
}

/// A public transport route with its members, all of them loaded.
pub(crate) fn route(data: &Snapshot, id: i64) -> Result<(&Object, &[Member], Mode), String> {
    let object = live(data, ObjectId::Relation(id)).filter(|o| is(o, "type", "route")).ok_or("Choose a route")?;
    let mode = tag(object, "route").and_then(Mode::of_route).filter(|m| m.public_transport()).ok_or("Choose a public transport route")?;
    let members = members(data, id).ok_or("Choose a route")?;
    if !crate::check::complete(data, members) {
        return Err("Not all of the route is loaded. Download its members first.".into());
    }
    Ok((object, members, mode))
}

fn way_nodes(data: &Snapshot, id: ObjectId) -> &[NodeId] {
    match live(data, id).map(|o| &o.element) {
        Some(Element::Way { nodes, .. }) => nodes,
        _ => &[],
    }
}

/// The role a stop has in version 2, or `None` for what isn't one.
fn stop_role(data: &Snapshot, member: &Member) -> Option<String> {
    let role = member.role.as_deref().unwrap_or_default();
    let object = live(data, member.target)?;
    let named = role.contains("stop") || role.contains("platform");
    if !named && !stop_tags(object) {
        return None;
    }
    let position = is(object, "public_transport", "stop_position");
    let platform = !position && (is_platform(object) || is(object, "highway", "bus_stop") || role.contains("platform"));
    let suffix = ["_entry_only", "_exit_only"].into_iter().find(|s| role.ends_with(s)).unwrap_or_default();
    Some(format!("{}{suffix}", if platform { "platform" } else { "stop" }))
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Out,
    Back,
    Both,
}

fn side(role: Option<&str>) -> Side {
    match role.unwrap_or_default() {
        r if r.starts_with("forward") => Side::Out,
        r if r.starts_with("backward") => Side::Back,
        _ => Side::Both,
    }
}

/// The ways of a stretch where the directions differ, from any of the nodes `from` to any of `to`, in
/// the order they are driven. A `forward` way is driven in its own direction and a `backward` way
/// against it, whichever way the route goes.
fn driven(data: &Snapshot, stretch: &[&Member], from: &BTreeSet<NodeId>, to: &BTreeSet<NodeId>) -> Option<Vec<usize>> {
    let ends: Vec<Option<(NodeId, NodeId)>> = (stretch.iter())
        .map(|m| {
            let nodes = way_nodes(data, m.target);
            let (a, b) = (*nodes.first()?, *nodes.last()?);
            Some(if side(m.role.as_deref()) == Side::Back { (b, a) } else { (a, b) })
        })
        .collect();
    let mut start: BTreeMap<NodeId, Vec<usize>> = BTreeMap::new();
    for (at, (a, _)) in ends.iter().enumerate().filter_map(|(at, e)| Some((at, (*e)?))) {
        start.entry(a).or_default().push(at);
    }
    let mut came: BTreeMap<usize, Option<usize>> = BTreeMap::new();
    let mut left: VecDeque<usize> = from.iter().filter_map(|n| start.get(n)).flatten().copied().collect();
    came.extend(left.iter().map(|at| (*at, None)));
    while let Some(at) = left.pop_front() {
        let (_, end) = (*ends.get(at)?)?;
        if to.contains(&end) {
            let (mut path, mut now) = (vec![], Some(at));
            while let Some(at) = now {
                path.push(at);
                now = came.get(&at).copied().flatten();
            }
            path.reverse();
            return Some(path);
        }
        for next in start.get(&end).into_iter().flatten() {
            if !came.contains_key(next) {
                came.insert(*next, Some(at));
                left.push_back(*next);
            }
        }
    }
    None
}

/// The role a way keeps in version 2: all but `forward` and `backward`, which that has no use for. What
/// is added to those stays, as in `forward:hail_and_ride`.
fn way_role(role: Option<&str>) -> &str {
    let role = role.unwrap_or_default();
    match role.strip_prefix("forward").or_else(|| role.strip_prefix("backward")) {
        Some(rest) => rest.strip_prefix([':', '_', '-', ' ']).unwrap_or_default(),
        None => role,
    }
}

/// The ways there and back of a route that has both directions in one relation, and how many
/// ways it can't tell.
fn both_ways(data: &Snapshot, ways: &[Member]) -> (Vec<Member>, Vec<Member>, usize) {
    let plain = |m: &Member| Member { target: m.target, role: Some(way_role(m.role.as_deref()).to_owned()) };
    let one_sided = |m: &Member| side(m.role.as_deref()) != Side::Both;
    let blocks: Vec<&[Member]> = ways.chunk_by(|a, b| one_sided(a) == one_sided(b)).collect();
    // Nodes of the shared stretch beside a block.
    let ground = |at: Option<usize>| -> BTreeSet<NodeId> {
        let block = at.and_then(|at| blocks.get(at)).copied().unwrap_or_default();
        block.iter().flat_map(|m| way_nodes(data, m.target)).copied().collect()
    };
    let (mut out, mut back, mut unsure) = (vec![], vec![], 0);
    for (at, block) in blocks.iter().enumerate() {
        if !block.first().is_some_and(one_sided) {
            out.extend(block.iter().map(plain));
            back.push(block.iter().rev().map(plain).collect::<Vec<_>>());
            continue;
        }
        let (before, after) = (ground(at.checked_sub(1)), ground(Some(at + 1)));
        let stretch: Vec<&Member> = block.iter().collect();
        let there = driven(data, &stretch, &before, &after).unwrap_or_default();
        let here = driven(data, &stretch, &after, &before).unwrap_or_default();
        let pick = |path: &[usize]| path.iter().filter_map(|i| stretch.get(*i)).map(|m| plain(m)).collect::<Vec<_>>();
        let (mut going, mut coming) = (pick(&there), pick(&here));
        // What neither direction drives, such as a loop at the end, is kept in both and told.
        let rest: Vec<Member> = (0..stretch.len())
            .filter(|i| !there.contains(i) && !here.contains(i))
            .filter_map(|i| stretch.get(i))
            .map(|m| plain(m))
            .collect();
        unsure += rest.len();
        going.extend(rest.iter().cloned());
        coming.extend(rest.into_iter().rev());
        out.extend(going);
        back.push(coming);
    }
    (out, back.into_iter().rev().flatten().collect(), unsure)
}

/// Text after which the last stop comes in a route's name.
const ARROWS: [&str; 5] = ["=>", "→", "->", "⇒", " - "];

/// Asked at each object that is gone through whether to carry on.
type Go<'a> = &'a dyn Fn() -> bool;

fn carry_on(go: Go) -> Result<(), String> {
    if go() { Ok(()) } else { Err("Cancelled".into()) }
}

/// The loaded relations.
fn relations<'a>(data: &'a Snapshot, go: Go) -> Result<Vec<&'a Object>, String> {
    let mut found = vec![];
    for o in data.objects() {
        carry_on(go)?;
        if matches!(o.element, Element::Relation { .. }) && live(data, o.id()).is_some() {
            found.push(o);
        }
    }
    Ok(found)
}

/// The arrow most loaded names have, as mappers of an area agree on one.
fn arrow(data: &Snapshot, own: Option<&str>, go: Go) -> Result<&'static str, String> {
    let of = |name: &str| ARROWS.into_iter().take(4).find(|a| name.contains(a));
    if let Some(arrow) = own.and_then(of) {
        return Ok(arrow);
    }
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for o in relations(data, go)?.into_iter().filter(|o| is(o, "type", "route")) {
        if let Some(arrow) = tag(o, "name").and_then(of) {
            *seen.entry(arrow).or_default() += 1;
        }
    }
    let most = seen.values().max().copied().unwrap_or_default();
    Ok(ARROWS.into_iter().take(4).find(|a| most > 0 && seen.get(a) == Some(&most)).unwrap_or("=>"))
}

/// What a name starts with: the kind of vehicle in the mapper's own language where the present name
/// has it, and the number.
fn title(object: &Object) -> String {
    let number = tag(object, "ref").unwrap_or_default().trim();
    let word = tag(object, "name")
        .and_then(|name| name.split_once(char::is_whitespace))
        .filter(|(word, rest)| !number.is_empty() && word.chars().all(char::is_alphabetic) && rest.trim_start().starts_with(number));
    let kind = tag(object, "route").or_else(|| tag(object, "route_master")).unwrap_or_default().replace('_', " ");
    let mut letters = kind.chars();
    let usual = letters.next().map(|c| c.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default();
    let word = word.map_or(usual, |(word, _)| word.to_owned());
    if number.is_empty() { word } else { format!("{word} {number}") }
}

/// The name version 2 asks for, from the number, `from` and `to`; `None` without those.
fn full_name(data: &Snapshot, object: &Object, from: Option<&str>, to: Option<&str>, go: Go) -> Result<Option<String>, String> {
    let (Some(from), Some(to)) = (from.filter(|s| !s.is_empty()), to.filter(|s| !s.is_empty())) else { return Ok(None) };
    Ok(Some(format!("{}: {from} {} {to}", title(object), arrow(data, tag(object, "name"), go)?)))
}

/// The names of the first and the last of the stops.
fn end_names<'a>(data: &'a Snapshot, stops: &[Member]) -> (Option<&'a str>, Option<&'a str>) {
    let name = |m: &Member| live(data, m.target).and_then(|o| tag(o, "name")).filter(|n| !n.is_empty());
    (stops.iter().find_map(name), stops.iter().rev().find_map(name))
}

fn set(tags: &mut Vec<(String, String)>, key: &str, value: Option<&str>) {
    match (tags.iter_mut().find(|(k, _)| k == key), value) {
        (Some((_, old)), Some(value)) => value.clone_into(old),
        (None, Some(value)) => tags.push((key.into(), value.into())),
        (Some(_), None) => tags.retain(|(k, _)| k != key),
        (None, None) => {}
    }
}

/// The edits that give a relation other tags and members.
fn replace(object: &Object, id: i64, tags: &[(String, String)], old: &[Member], new: Vec<Member>) -> Vec<Edit> {
    let mut edits: Vec<Edit> = (object.tags.iter())
        .filter(|(k, _)| !tags.iter().any(|(other, _)| other == k))
        .map(|(k, _)| Edit::Tag(object.id(), k.clone(), None))
        .collect();
    edits.extend(tags.iter().filter(|t| !object.tags.contains(t)).map(|(k, v)| Edit::Tag(object.id(), k.clone(), Some(v.clone()))));
    if old != new {
        edits.extend((0..old.len()).rev().map(|at| Edit::RemoveMember { relation: id, at }));
        edits.extend(new.into_iter().enumerate().map(|(at, member)| Edit::InsertMember { relation: id, at, member }));
    }
    edits
}

/// The route master of a route, when it is loaded.
fn master_of(data: &Snapshot, route: i64) -> Option<i64> {
    data.parents(ObjectId::Relation(route)).find_map(|p| match p.parent {
        ObjectId::Relation(id) => live(data, p.parent).filter(|o| is(o, "type", "route_master")).map(|_| id),
        _ => None,
    })
}

/// Tags that are about one variant or one direction and don't belong to another route.
fn own(key: &str) -> bool {
    ["note", "fixme", "gtfs:", "converted_by", "distance", "duration", "roundtrip", "wikidata", "ref:trips"]
        .iter()
        .any(|k| key.starts_with(k))
}

/// The tags of the route the other way.
fn turned(data: &Snapshot, object: &Object, from: Option<&str>, to: Option<&str>, go: Go) -> Result<Vec<(String, String)>, String> {
    let mut tags: Vec<_> = object.tags.iter().filter(|(k, _)| !own(k)).cloned().collect();
    set(&mut tags, "from", from);
    set(&mut tags, "to", to);
    if let Some(via) = tag(object, "via") {
        let via: Vec<&str> = via.split(';').map(str::trim).rev().collect();
        set(&mut tags, "via", Some(&via.join(";")));
    }
    // A name in another language would be of the first direction.
    tags.retain(|(k, _)| !k.starts_with("name:") && !k.starts_with("from:") && !k.starts_with("to:"));
    if let Some(name) = full_name(data, object, from, to, go)? {
        set(&mut tags, "name", Some(&name));
    }
    Ok(tags)
}

/// Brings a route to version 2: the stops first and then the ways, with the roles of that version, its
/// `from`, `to` and name where they lack. A route with both directions in one gets a second
/// relation for the way back. `go` is asked at each object gone through whether to carry on.
pub fn to_version_2(data: &Snapshot, id: i64, go: Go) -> Result<Plan, String> {
    let (object, old, _) = route(data, id)?;
    if is(object, "public_transport:version", "2") {
        return Err("The route has version 2 already".into());
    }
    let (mut stops, mut ways) = (vec![], vec![]);
    for member in old {
        match stop_role(data, member) {
            Some(role) => stops.push((side(member.role.as_deref()), Member { target: member.target, role: Some(role) })),
            None => ways.push(member.clone()),
        }
    }
    let of = |side: Side| -> Vec<Member> { stops.iter().filter(|(s, _)| *s != side).map(|(_, m)| m.clone()).collect() };
    let two = stops.iter().any(|(s, _)| *s != Side::Both) || ways.iter().any(|m| side(m.role.as_deref()) != Side::Both);
    let kept = ways.iter().filter(|m| !way_role(m.role.as_deref()).is_empty()).count();
    let (out, back, unsure) = both_ways(data, &ways);
    let mut stops_out = of(Side::Back);
    let mut stops_back = of(Side::Out);
    stops_back.reverse();
    let mut plan = Plan::default();
    let mut tags = object.tags.clone();
    set(&mut tags, "public_transport:version", Some("2"));
    let (first, last) = end_names(data, &stops_out);
    let (from, to) = (tag(object, "from").or(first), tag(object, "to").or(last));
    set(&mut tags, "from", from);
    set(&mut tags, "to", to);
    let named = tag(object, "name").is_some_and(|n| ARROWS.iter().take(4).any(|a| n.contains(a)));
    if !named && let Some(name) = full_name(data, object, from, to, go)? {
        set(&mut tags, "name", Some(&name));
    }
    if two {
        let mut other = turned(data, object, to, from, go)?;
        set(&mut other, "public_transport:version", Some("2"));
        stops_back.extend(back);
        plan.new = Some(New { tags: other, members: stops_back, master: master_of(data, id) });
        let shared = stops.iter().filter(|(s, _)| *s == Side::Both).count();
        plan.notes.extend([
            ("Stops of which the direction isn't known, now in both routes", shared),
            ("Ways of which the direction isn't known, now in both routes", unsure),
        ]);
    }
    plan.notes.push(("Ways that keep a role other than forward and backward", kept));
    stops_out.extend(out);
    plan.edits = replace(object, id, &tags, old, stops_out);
    plan.notes.retain(|(_, n)| *n > 0);
    Ok(plan)
}

pub(crate) fn position(data: &Snapshot, id: ObjectId) -> Option<Position> {
    let node = match id {
        ObjectId::Node(node) => node,
        _ => *way_nodes(data, id).first()?,
    };
    match live(data, ObjectId::Node(node))?.element {
        Element::Node { position, .. } => position,
        _ => None,
    }
}

/// How far east of `a` a point is, in 1e-7 degrees, across the date line the short way round.
pub(crate) fn east(a: Position, b: Position) -> i64 {
    (b.lon_e7 - a.lon_e7 + 1_800_000_000).rem_euclid(3_600_000_000) - 1_800_000_000
}

pub(crate) fn metres(a: Position, b: Position) -> f64 {
    let lat = |p: Position| p.lat_e7 as f64 / 1e7;
    let east = east(a, b) as f64 / 1e7 * lat(a).to_radians().cos();
    (lat(a) - lat(b)).hypot(east) * 111_195.
}

/// The loaded stops by name.
fn by_name<'a>(data: &'a Snapshot, go: Go) -> Result<BTreeMap<&'a str, Vec<&'a Object>>, String> {
    let mut found: BTreeMap<&str, Vec<&Object>> = BTreeMap::new();
    for o in data.objects() {
        carry_on(go)?;
        if matches!(o.element, Element::Relation { .. }) || !stop_tags(o) {
            continue;
        }
        if let (Some(name), Some(_)) = (tag(o, "name").filter(|n| !n.is_empty()), live(data, o.id())) {
            found.entry(name).or_default().push(o);
        }
    }
    Ok(found)
}

/// Whether two routes may be of one line: the same mode and number, or neither has a number, and no
/// contradiction in the network and the operator.
fn alike(a: &Object, b: &Object) -> bool {
    let mode = |o| tag(o, "route").or_else(|| tag(o, "route_master"));
    let differs = |key| matches!((tag(a, key), tag(b, key)), (Some(a), Some(b)) if a != b);
    mode(a) == mode(b) && tag(a, "ref") == tag(b, "ref") && !differs("network") && !differs("operator")
}

/// Whether two routes are of one line: they have a number, and the network or the operator is the same.
fn one_line(a: &Object, b: &Object) -> bool {
    let both = |key| tag(a, key).is_some() && tag(b, key).is_some();
    alike(a, b) && both("ref") && (both("network") || both("operator"))
}

/// Where a route starts and ends: as tagged, or the names of its first and last stop.
fn ends<'a>(data: &'a Snapshot, object: &'a Object, members: &[Member]) -> (Option<&'a str>, Option<&'a str>) {
    let stops: Vec<Member> = members.iter().filter(|m| stop_role(data, m).is_some()).cloned().collect();
    let (first, last) = end_names(data, &stops);
    (tag(object, "from").or(first), tag(object, "to").or(last))
}

/// Creates the route the other way: the ways in reverse, and for each stop the one of the same name
/// nearby, across the road, that the route doesn't have. The first and the last stop are kept where
/// there is no other. Ways that can't be driven back are left out, so that the checks show the gap.
/// `go` is asked at each object gone through whether to carry on.
pub fn opposite(data: &Snapshot, id: i64, go: Go) -> Result<Plan, String> {
    let (object, old, mode) = route(data, id)?;
    if !is(object, "public_transport:version", "2") {
        return Err("Convert the route to version 2 first".into());
    }
    let (mut stops, mut ways) = (vec![], vec![]);
    for member in old {
        match stop_role(data, member) {
            Some(_) => stops.push(member),
            None => ways.push(member),
        }
    }
    let (from, to) = ends(data, object, old);
    let (Some(from), Some(to)) = (from, to) else { return Err("The route needs from and to, or stops with a name".into()) };
    if from == to {
        return Err("The route ends where it starts, so it has no opposite direction".into());
    }
    // The ends say enough where the network and the operator aren't tagged.
    let exists = |o: &&Object| {
        let Element::Relation { members, .. } = &o.element else { return false };
        is(o, "type", "route") && alike(object, o) && ends(data, o, members) == (Some(to), Some(from))
    };
    if relations(data, go)?.iter().any(exists) {
        return Err("The opposite direction is loaded already".into());
    }
    let mut plan = Plan::default();
    let taken: BTreeSet<ObjectId> = stops.iter().map(|m| m.target).collect();
    let names = by_name(data, go)?;
    let path = crate::beside::read(data, id).ok();
    let is_left = |id| path.as_ref().and_then(|path| path.is_left(id));
    let (mut new, mut missing, mut kept, mut unsure, mut used) = (vec![], 0, 0, 0, BTreeSet::new());
    // A stop the route passes twice has the same one across the road both times.
    let mut chosen: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();
    let count = stops.len();
    for (at, member) in stops.into_iter().rev().enumerate() {
        carry_on(go)?;
        let across = chosen.get(&member.target).copied().or_else(|| {
            let (stop, here) = (live(data, member.target)?, position(data, member.target)?);
            let kind = |o: &Object| is(o, "public_transport", "stop_position");
            // A second object for the same platform isn't the one across. Between tracks one may be on the
            // same side, and stop positions have none.
            let here_left = if kind(stop) { None } else { is_left(member.target) };
            let other_side = |id| match (here_left, here_left.and_then(|_| is_left(id))) {
                (Some(a), Some(b)) if a != b => Some(true),
                (Some(_), Some(_)) if !mode.rail() => Some(false),
                _ => None,
            };
            (names.get(tag(stop, "name")?)?.iter())
                .filter(|o| !taken.contains(&o.id()) && !used.contains(&o.id()) && kind(o) == kind(stop))
                .filter_map(|o| Some((metres(here, position(data, o.id())?), o.id())))
                .filter(|(far, _)| *far <= ACROSS)
                .map(|(far, id)| (if kind(stop) { Some(true) } else { other_side(id) }, far, id))
                .filter(|(across, ..)| *across != Some(false))
                .min_by(|a, b| a.0.is_none().cmp(&b.0.is_none()).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)))
                .map(|(across, _, id)| {
                    unsure += usize::from(across.is_none());
                    id
                })
        });
        let mut turned = member.clone();
        // Where one could only get on, one can only get off.
        turned.role = member.role.as_deref().map(|role| match role.rsplit_once('_').and_then(|(a, _)| a.rsplit_once('_')) {
            Some((base, "entry")) => format!("{base}_exit_only"),
            Some((base, "exit")) => format!("{base}_entry_only"),
            _ => role.to_owned(),
        });
        match across {
            Some(other) => {
                used.insert(other);
                chosen.insert(member.target, other);
                turned.target = other;
            }
            None if at == 0 || at + 1 == count => kept += 1,
            None => {
                missing += 1;
                continue;
            }
        }
        new.push(turned);
    }
    let mut against = 0;
    for member in ways.into_iter().rev() {
        let nodes = way_nodes(data, member.target);
        let closed = nodes.len() > 2 && nodes.first() == nodes.last();
        let oneway = live(data, member.target).is_some_and(|o| {
            let open = passage(o, mode);
            open.forward.open() != open.backward.open()
        });
        if oneway && !closed {
            against += 1;
        } else {
            new.push(member.clone());
        }
    }
    plan.new = Some(New { tags: turned(data, object, Some(to), Some(from), go)?, members: new, master: master_of(data, id) });
    plan.notes = vec![
        ("Stops without one of the same name across the road, left out", missing),
        ("First or last stop used for both directions", kept),
        ("Stops by name only, as it isn't known on which side of the route they are", unsure),
        ("Oneway roads left out, as they can't be driven back", against),
    ];
    plan.notes.retain(|(_, n)| *n > 0);
    Ok(plan)
}

/// Puts the loaded routes of a line in a route master: the one that is there, or a new one. `go` is
/// asked at each object gone through whether to carry on.
pub fn master(data: &Snapshot, id: i64, go: Go) -> Result<Plan, String> {
    let object = live(data, ObjectId::Relation(id)).filter(|o| is(o, "type", "route")).ok_or("Choose a route")?;
    let Some(kind) = tag(object, "route").filter(|k| Mode::of_route(k).is_some_and(Mode::public_transport)) else {
        return Err("Choose a public transport route".into());
    };
    if tag(object, "ref").is_none_or(|r| r.trim().is_empty()) {
        return Err("The route needs a ref, to find the others of its line".into());
    }
    if master_of(data, id).is_some() {
        return Err("The route is in a route master already".into());
    }
    let mut line: Vec<(i64, &Object)> = vec![];
    let mut there = vec![];
    for o in relations(data, go)? {
        let Element::Relation { id: other, .. } = o.element else { continue };
        if !(other == id || one_line(object, o)) {
            continue;
        }
        if is(o, "type", "route_master") {
            there.push(other);
        } else if is(o, "type", "route") && is(o, "public_transport:version", "2") | (other == id) && master_of(data, other).is_none() {
            line.push((other, o));
        }
    }
    let member = |id: i64| Member { target: ObjectId::Relation(id), role: Some(String::new()) };
    let found = vec![("Routes put in the route master", line.len())];
    match there[..] {
        [] => {}
        [relation] => {
            let at = members(data, relation).map_or(0, <[Member]>::len);
            let edits = line.iter().enumerate().map(|(i, (id, _))| Edit::InsertMember { relation, at: at + i, member: member(*id) });
            return Ok(Plan { edits: edits.collect(), new: None, notes: found });
        }
        _ => return Err("Several route masters of this line are loaded. Add the route to the right one.".into()),
    }
    let mut tags: Vec<(String, String)> =
        [("type", "route_master"), ("route_master", kind)].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
    tags.push(("name".into(), title(object)));
    // What all routes of the line have the same is the line's.
    let shared = |k: &str| {
        ["ref", "operator", "network", "colour", "text_colour", "school", "on_demand"]
            .iter()
            .any(|key| k == *key || k.strip_prefix(key).is_some_and(|rest| rest.starts_with(':')))
    };
    let common = object.tags.iter().filter(|(k, v)| shared(k) && !own(k) && line.iter().all(|(_, o)| is(o, k, v)));
    tags.extend(common.cloned());
    let members = line.iter().map(|(id, _)| member(*id)).collect();
    Ok(Plan { edits: vec![], new: Some(New { tags, members, master: None }), notes: found })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Options, check};
    use rustgis_data::osm::xml;

    /// Streets 1 to 5 east along one line; 6 and 7 go around street 3, north of it. Platforms 11 to 15
    /// are south of the streets and 21 to 25, with the same names, north.
    fn town(relations: &str) -> Result<Editor, String> {
        let mut text = String::from("<osm version='0.6'><node id='8' lat='0.001' lon='0.0035'/>");
        for n in 1..=6 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        for n in 1..=5 {
            for (row, lat) in [(1, "-0.0001"), (2, "0.0001")] {
                text += &format!(
                    "<node id='{row}{n}' lat='{lat}' lon='0.00{n}5'><tag k='public_transport' v='platform'/><tag k='name' v='S{n}'/></node>"
                );
            }
            let oneway = if n == 3 { "<tag k='oneway' v='yes'/>" } else { "" };
            text += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/>{oneway}</way>", n + 1);
        }
        text += "<way id='6'><nd ref='8'/><nd ref='4'/><tag k='highway' v='primary'/></way><way id='7'><nd ref='8'/><nd ref='3'/><tag k='highway' v='primary'/></way>";
        Editor::new(xml::read(format!("{text}{relations}</osm>").as_bytes()).map_err(|e| e.to_string())?)
    }

    fn relation(id: i64, members: &str, tags: &str) -> String {
        let mut text = format!("<relation id='{id}'>");
        for m in members.split_whitespace() {
            let (id, role) = m.split_once(':').unwrap_or((m, ""));
            let kind = if id.len() == 2 { "node" } else { "way" };
            text += &format!("<member type='{kind}' ref='{id}' role='{role}'/>");
        }
        for (k, v) in tags.split('|').filter_map(|t| t.split_once('=')) {
            text += &format!("<tag k='{k}' v='{v}'/>");
        }
        text + "</relation>"
    }

    fn told(e: &Editor, id: i64) -> String {
        let role = |m: &Member| m.role.as_deref().filter(|r| !r.is_empty()).map(|r| format!(":{r}")).unwrap_or_default();
        let one = |m: &Member| format!("{}{}", xml::identity(m.target).1, role(m));
        members(&e.document().snapshot, id).unwrap_or_default().iter().map(one).collect::<Vec<_>>().join(" ")
    }

    fn value(e: &Editor, id: i64, key: &str) -> String {
        live(&e.document().snapshot, ObjectId::Relation(id)).and_then(|o| tag(o, key)).unwrap_or("-").to_owned()
    }

    /// Applies it, and shows that one undo takes all of it back.
    fn done(e: &mut Editor, plan: Plan) -> Result<Option<ObjectId>, String> {
        let text = |e: &Editor| xml::write(e.document()).map_err(|e| e.to_string());
        let before = text(e)?;
        plan.clone().apply(e)?;
        assert!(e.undo() && text(e)? == before && !e.undo());
        plan.apply(e)
    }

    const BUS: &str = "type=route|route=bus|ref=7|network=N|operator=O";
    const V2: &str = "type=route|route=bus|ref=7|network=N|operator=O|public_transport:version=2|from=S1|to=S5|name=Bus 7: S1 → S5";

    #[test]
    fn a_route_of_one_direction_gets_version_2() -> Result<(), String> {
        let mut e = town(&relation(9, "1 11:stop 2 13 3", &format!("{BUS}|name=Lijn 7")))?;
        let plan = to_version_2(&e.document().snapshot, 9, &|| true)?;
        assert_eq!((&plan.new, &plan.notes[..]), (&None, &[][..]));
        done(&mut e, plan)?;
        assert_eq!(told(&e, 9), "11:platform 13:platform 1 2 3");
        assert_eq!((value(&e, 9, "from"), value(&e, 9, "to"), value(&e, 9, "name")), ("S1".into(), "S3".into(), "Lijn 7: S1 => S3".into()));
        let options = Options { ends: false, ..Options::default() };
        let report = check(&e.document().snapshot, None, options, &|| true).ok_or("stopped")?;
        assert_eq!((report.checked, &report.findings[..]), (1, &[][..]));
        assert!(to_version_2(&e.document().snapshot, 9, &|| true).is_err_and(|e| e.contains("already")));
        Ok(())
    }

    #[test]
    fn a_route_of_both_directions_becomes_two() -> Result<(), String> {
        // There along street 3, back over 6 and 7: 6 is drawn west to east and 7 east to west.
        let members = "11:forward_stop 21:backward_stop 15 1 2 3:forward 6:backward 7:forward 4 5";
        let mut e = town(&relation(9, members, &format!("{BUS}|fixme=look|note=old")))?;
        let plan = to_version_2(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, [("Stops of which the direction isn't known, now in both routes", 1)]);
        let id = done(&mut e, plan)?;
        assert_eq!(id, Some(ObjectId::Relation(-1)));
        assert_eq!(told(&e, 9), "11:platform 15:platform 1 2 3 4 5");
        assert_eq!(told(&e, -1), "15:platform 21:platform 5 4 6 7 2 1");
        assert_eq!((value(&e, 9, "name"), value(&e, -1, "name")), ("Bus 7: S1 => S5".into(), "Bus 7: S5 => S1".into()));
        assert_eq!((value(&e, 9, "note"), value(&e, -1, "note"), value(&e, -1, "fixme")), ("old".into(), "-".into(), "-".into()));
        // A loop at the end, of which nothing says who drives it.
        let e = town(&relation(9, "1 2 3:forward", BUS))?;
        assert_eq!(
            to_version_2(&e.document().snapshot, 9, &|| true)?.notes,
            [("Ways of which the direction isn't known, now in both routes", 1)]
        );
        Ok(())
    }

    #[test]
    fn a_way_keeps_a_role_that_is_not_a_direction() -> Result<(), String> {
        let note = "Ways that keep a role other than forward and backward";
        let mut e = town(&relation(9, "1:hail_and_ride 11:stop 2 13 3", BUS))?;
        let plan = to_version_2(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, [(note, 1)]);
        done(&mut e, plan)?;
        assert_eq!(told(&e, 9), "11:platform 13:platform 1:hail_and_ride 2 3");
        let mut e =
            town(&relation(9, "11:forward_stop 21:backward_stop 1:alternate 2 3:forward:hail_and_ride 6:backward 7:forward 4 5", BUS))?;
        let plan = to_version_2(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, [(note, 2)]);
        done(&mut e, plan)?;
        assert_eq!(told(&e, 9), "11:platform 1:alternate 2 3:hail_and_ride 4 5");
        assert_eq!(told(&e, -1), "21:platform 5 4 6 7 2 1:alternate");
        Ok(())
    }

    #[test]
    fn the_opposite_direction_uses_the_stops_across_the_road() -> Result<(), String> {
        let line = relation(8, "", "type=route_master|route_master=bus|ref=7")
            .replace("</relation>", "<member type='relation' ref='9' role=''/></relation>");
        let route = relation(9, "11:platform_entry_only 12:platform 15:platform 1 2 3 4 5", &format!("{V2}|via=S2;S4|gtfs:shape_id=1"));
        let mut e = town(&format!("{line}{route}"))?;
        let plan = opposite(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, [("Oneway roads left out, as they can't be driven back", 1)]);
        done(&mut e, plan)?;
        assert_eq!(told(&e, -1), "25:platform 22:platform 21:platform_exit_only 5 4 2 1");
        assert_eq!((value(&e, -1, "from"), value(&e, -1, "to"), value(&e, -1, "via")), ("S5".into(), "S1".into(), "S4;S2".into()));
        assert_eq!((value(&e, -1, "name"), value(&e, -1, "gtfs:shape_id")), ("Bus 7: S5 → S1".into(), "-".into()));
        assert_eq!(told(&e, 8), "9 -1", "it is in the route master too");
        assert!(opposite(&e.document().snapshot, 9, &|| true).is_err_and(|e| e.contains("loaded already")));
        assert!(opposite(&e.document().snapshot, -1, &|| true).is_err_and(|e| e.contains("loaded already")));
        Ok(())
    }

    #[test]
    fn the_source_is_seen_without_network_and_operator() -> Result<(), String> {
        for tags in [V2.replace("|network=N|operator=O", ""), V2.replace("|ref=7|network=N|operator=O", "")] {
            let mut e = town(&relation(9, "11:platform 15:platform 1 2", &tags))?;
            let plan = opposite(&e.document().snapshot, 9, &|| true)?;
            plan.apply(&mut e)?;
            for id in [9, -1] {
                assert!(opposite(&e.document().snapshot, id, &|| true).is_err_and(|e| e.contains("loaded already")), "{id} {tags}");
            }
        }
        // One of another operator is another line's.
        let other = V2.replace("from=S1|to=S5", "from=S5|to=S1").replace("operator=O", "operator=P");
        let e = town(&format!("{}{}", relation(9, "11:platform 15:platform 1", V2), relation(10, "1", &other)))?;
        assert!(opposite(&e.document().snapshot, 9, &|| true).is_ok());
        Ok(())
    }

    #[test]
    fn a_stop_passed_twice_is_passed_twice_the_other_way() -> Result<(), String> {
        let mut e = town(&relation(9, "11:platform 12:platform 14:platform 12:platform 15:platform 1 2 4 5", V2))?;
        let plan = opposite(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, []);
        plan.apply(&mut e)?;
        assert_eq!(told(&e, -1), "25:platform 22:platform 24:platform 22:platform 21:platform 5 4 2 1");
        Ok(())
    }

    #[test]
    fn a_second_object_for_the_same_platform_is_not_the_one_across() -> Result<(), String> {
        // 41 is 5 m from platform 12, on its side; 22 is 22 m away across the road.
        let more = |name: &str| {
            format!("<node id='41' lat='-0.0001' lon='0.00255'><tag k='public_transport' v='platform'/><tag k='name' v='{name}'/></node>")
        };
        let route = relation(9, "11:platform 12:platform 14:platform 1 2 4 5", &V2.replace("to=S5", "to=S4"));
        let e = town(&format!("{}{route}", more("S2")))?;
        let plan = opposite(&e.document().snapshot, 9, &|| true)?;
        let of = |plan: &Plan| plan.new.iter().flat_map(|n| &n.members).take(3).map(|m| xml::identity(m.target).1).collect::<Vec<_>>();
        assert_eq!((of(&plan), &plan.notes[..]), (vec![24, 22, 21], &[][..]));
        // Without the one across it is left out.
        let mut e = e;
        e.apply([Edit::Tag(ObjectId::Node(NodeId(22)), "name".into(), None)])?;
        let plan = opposite(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, [("Stops without one of the same name across the road, left out", 1)]);
        // Where the direction of the route isn't known, it is told that the name is all there is.
        let e = town(&relation(9, "12:platform 2", V2))?;
        let plan = opposite(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, [("Stops by name only, as it isn't known on which side of the route they are", 1)]);
        Ok(())
    }

    #[test]
    fn a_source_without_from_and_to_is_seen_by_its_stops() -> Result<(), String> {
        let mut e = town(&relation(9, "11:platform 15:platform 1 2", &V2.replace("|from=S1|to=S5", "")))?;
        opposite(&e.document().snapshot, 9, &|| true)?.apply(&mut e)?;
        assert_eq!((value(&e, 9, "from"), value(&e, -1, "from")), ("-".into(), "S5".into()));
        assert!(opposite(&e.document().snapshot, -1, &|| true).is_err_and(|e| e.contains("loaded already")));
        Ok(())
    }

    #[test]
    fn stops_across_the_date_line_are_near() {
        let at = |lon_e7| Position { lat_e7: 0, lon_e7 };
        let (west, east) = (at(1_799_999_000), at(-1_799_999_000));
        assert!((metres(west, east) - 22.2).abs() < 0.1 && (metres(east, west) - 22.2).abs() < 0.1);
        assert_eq!((super::east(west, east), super::east(east, west)), (2000, -2000));
    }

    #[test]
    fn each_tool_can_be_stopped_at_every_object() -> Result<(), String> {
        let old = relation(8, "11:stop 12 1 2", &V2.replace("|public_transport:version=2", "").replace("|name=Bus 7: S1 → S5", ""));
        let e = town(&format!("{}{old}", relation(9, "11:platform 15:platform 1 2", V2)))?;
        let data = &e.document().snapshot;
        type Tool = fn(&Snapshot, i64, Go) -> Result<Plan, String>;
        for (tool, id) in [(to_version_2 as Tool, 8), (opposite, 9), (master, 9)] {
            let looks = std::cell::Cell::new(0);
            tool(data, id, &|| looks.replace(looks.get() + 1) < usize::MAX)?;
            assert!(looks.get() >= data.objects().count(), "{}", looks.get());
            for stop in 0..looks.get() {
                let seen = std::cell::Cell::new(0);
                let go = || seen.replace(seen.get() + 1) < stop;
                assert!(tool(data, id, &go).is_err_and(|e| e == "Cancelled"), "{stop} of {}", looks.get());
            }
        }
        Ok(())
    }

    #[test]
    fn stops_without_one_across_are_told() -> Result<(), String> {
        // The names across are taken away, but for the second stop, which is too far.
        let text = |e: &Editor| xml::write(e.document()).map_err(|e| e.to_string());
        let e = town(&relation(9, "11:platform 13:platform 15:platform 1 2", V2))?;
        let gone: Vec<Edit> = [21, 23, 25].map(|n| Edit::Tag(ObjectId::Node(NodeId(n)), "name".into(), None)).into();
        let mut e = Editor::new(xml::read(&text(&e)?).map_err(|e| e.to_string())?)?;
        e.apply(gone)?;
        let plan = opposite(&e.document().snapshot, 9, &|| true)?;
        let new = plan.new.clone().ok_or("no route")?;
        assert_eq!(new.members.iter().map(|m| xml::identity(m.target).1).collect::<Vec<_>>(), [15, 11, 2, 1]);
        assert_eq!(
            plan.notes,
            [("Stops without one of the same name across the road, left out", 1), ("First or last stop used for both directions", 2)]
        );
        for (members, tags) in [
            ("1 2", BUS.to_owned()),
            ("1 99", V2.to_owned()),
            ("1 2", V2.replace("to=S5", "to=S1")),
            ("1 2", V2.replace("|from=S1|to=S5", "")),
            ("1 2", V2.replace("route=bus", "route=foot")),
        ] {
            let e = town(&relation(9, members, &tags))?;
            assert!(opposite(&e.document().snapshot, 9, &|| true).is_err(), "{members} {tags}");
        }
        Ok(())
    }

    #[test]
    fn routes_of_a_line_go_in_its_route_master() -> Result<(), String> {
        let back = V2.replace("from=S1|to=S5", "from=S5|to=S1");
        let other = V2.replace("ref=7", "ref=8");
        let elsewhere = V2.replace("network=N", "network=M");
        let routes = format!(
            "{}{}{}{}",
            relation(9, "1", &format!("{V2}|colour=red|ref:x=5")),
            relation(10, "1", &format!("{back}|colour=blue|ref:x=5")),
            relation(12, "1", &other),
            relation(13, "1", &elsewhere)
        );
        let mut e = town(&routes)?;
        let plan = master(&e.document().snapshot, 9, &|| true)?;
        assert_eq!(plan.notes, [("Routes put in the route master", 2)]);
        done(&mut e, plan)?;
        assert_eq!(told(&e, -1), "9 10");
        let made = live(&e.document().snapshot, ObjectId::Relation(-1)).ok_or("no route master")?;
        let tags: Vec<_> = made.tags.iter().map(|(k, v)| format!("{k}={v}")).collect();
        assert_eq!(tags.join("|"), "type=route_master|route_master=bus|name=Bus 7|ref=7|network=N|operator=O|ref:x=5");
        assert!(master(&e.document().snapshot, 9, &|| true).is_err_and(|e| e.contains("already")));
        // One that is loaded is used.
        let there = |id| relation(id, "", "type=route_master|route_master=bus|ref=7|operator=O");
        let mut e = town(&format!("{routes}{}", there(20)))?;
        let plan = master(&e.document().snapshot, 10, &|| true)?;
        assert_eq!(done(&mut e, plan)?, None);
        assert_eq!(told(&e, 20), "9 10");
        let e = town(&format!("{routes}{}{}", there(20), there(21)))?;
        assert!(master(&e.document().snapshot, 9, &|| true).is_err_and(|e| e.contains("Several")));
        Ok(())
    }
}
