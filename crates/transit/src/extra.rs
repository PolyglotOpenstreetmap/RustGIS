//! The checks somebody asks for: stop areas (14 to 17), and gaps in bicycle, foot and horse routes
//! (30). See doc/PTCHECKS.md.
use crate::check::{Finding, Level, Report, is, is_platform, stop_tags, tag};
use rustgis_data::osm::model::{Element, Member, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::Mode;
use std::collections::{BTreeMap, BTreeSet};

/// Most routes named in a finding.
const NAMED: usize = 10;

fn finding(test: u8, about: ObjectId, slots: Vec<usize>, text: &'static str) -> Finding {
    Finding { test, level: Level::Warning, about, slots, text, detail: String::new(), fix: None, choices: vec![] }
}

pub(crate) fn stop_position(o: &Object) -> bool {
    is(o, "public_transport", "stop_position")
}

fn stop_area(o: &Object) -> bool {
    matches!(o.element, Element::Relation { .. }) && is(o, "public_transport", "stop_area")
}

/// Whether the stop area checks look at an object: a stop area, a stop position or a platform.
pub fn of_stop_areas(o: &Object) -> bool {
    stop_area(o) || stop_position(o) || is_platform(o)
}

/// What a member is to its stop area.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Stop,
    Platform,
    Other,
    /// Not loaded, and its role doesn't say.
    Unknown,
}

fn part(data: &Snapshot, member: &Member) -> Part {
    let role = member.role.as_deref().unwrap_or_default();
    match data.live(member.target) {
        // The tags say it, whatever the role; a role helps where they don't.
        Some(o) if stop_position(o) => Part::Stop,
        Some(o) if is_platform(o) => Part::Platform,
        _ if role.starts_with("stop") => Part::Stop,
        _ if role.starts_with("platform") => Part::Platform,
        None if role.is_empty() => Part::Unknown,
        _ => Part::Other,
    }
}

/// The loaded public transport routes an object is a member of.
fn routes(data: &Snapshot, id: ObjectId) -> impl Iterator<Item = ObjectId> + '_ {
    data.parents(id).map(|p| p.parent).filter(|p| {
        data.live(*p)
            .is_some_and(|o| is(o, "type", "route") && tag(o, "route").and_then(Mode::of_route).is_some_and(Mode::public_transport))
    })
}

/// Tests 14, 15 and 17 on one stop area. `go` is asked at each member; `None` when it said no.
fn area(data: &Snapshot, id: ObjectId, members: &[Member], go: &dyn Fn() -> bool, report: &mut Report) -> Option<()> {
    let parts: Vec<Part> = members.iter().map(|m| go().then(|| part(data, m))).collect::<Option<_>>()?;
    let slots = |wanted: Part| parts.iter().enumerate().filter(move |(_, p)| **p == wanted).map(|(slot, _)| slot);
    let (no_stop, no_platform) = (slots(Part::Stop).next().is_none(), slots(Part::Platform).next().is_none());
    let incomplete = |report: &mut Report| {
        if let ObjectId::Relation(id) = id {
            report.incomplete_areas.push(id);
        }
    };
    if (no_stop || no_platform) && parts.contains(&Part::Unknown) {
        incomplete(report);
        return Some(());
    }
    if no_stop {
        report.findings.push(finding(14, id, vec![], "Stop area has no stop position"));
    }
    if no_platform {
        report.findings.push(finding(15, id, vec![], "Stop area has no platform"));
    }
    let of = |wanted: Part| -> Option<BTreeSet<ObjectId>> {
        let mut found = BTreeSet::new();
        for member in slots(wanted).filter_map(|slot| members.get(slot)) {
            if !go() {
                return None;
            }
            found.extend(routes(data, member.target));
        }
        Some(found)
    };
    let (stops, platforms) = (of(Part::Stop)?, of(Part::Platform)?);
    // A member that isn't loaded and doesn't say what it is adds its routes to one of the two.
    let unsure = of(Part::Unknown)?;
    // Where routes have only the platforms, or only the stop positions, there is nothing to compare.
    let compared = !stops.is_empty() && !platforms.is_empty();
    let differing: BTreeSet<ObjectId> =
        stops.symmetric_difference(&platforms).filter(|r| compared && !unsure.contains(r)).copied().collect();
    if differing.is_empty() {
        if unsure.iter().any(|r| !(stops.contains(r) && platforms.contains(r))) {
            incomplete(report);
        } else {
            report.areas += 1;
        }
        return Some(());
    }
    report.areas += 1;
    let names: BTreeSet<String> = (differing.iter())
        .filter_map(|r| {
            let ObjectId::Relation(id) = r else { return None };
            Some(data.live(*r).and_then(|o| tag(o, "ref")).filter(|r| !r.is_empty()).map_or_else(|| id.to_string(), str::to_owned))
        })
        .collect();
    let mut slots = vec![];
    for (slot, member) in members.iter().enumerate() {
        if !go() {
            return None;
        }
        if routes(data, member.target).any(|r| differing.contains(&r)) {
            slots.push(slot);
        }
    }
    let mut found = finding(17, id, slots, "Stop positions and platforms of the stop area are in different routes");
    found.detail = names.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    if names.len() > NAMED {
        found.detail += " …";
    }
    report.findings.push(found);
    Some(())
}

/// Tests 14 to 17, on all that is loaded. `next` is asked before each stop area, stop position and
/// platform, and `go` at each member of a stop area; `None` when one said no.
pub(crate) fn stop_areas(data: &Snapshot, next: &dyn Fn() -> bool, go: &dyn Fn() -> bool, report: &mut Report) -> Option<()> {
    for object in data.objects().filter(|o| of_stop_areas(o)) {
        if !next() {
            return None;
        }
        let id = object.id();
        if data.live(id).is_none() {
            continue;
        }
        match &object.element {
            Element::Relation { members, .. } if stop_area(object) => area(data, id, members, go, report)?,
            _ => {
                if stop_tags(object) && !data.parents(id).any(|p| data.live(p.parent).is_some_and(stop_area)) {
                    report.findings.push(finding(16, id, vec![], "Stop position or platform is in no stop area"));
                }
            }
        }
    }
    Some(())
}

/// Why the pieces of a route aren't known.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum No {
    NotLoaded,
    Stopped,
}

/// Whether a member is beside the main route, where the ways don't have to join each other.
fn aside(member: &Member) -> bool {
    let role = member.role.as_deref().unwrap_or_default();
    matches!(role, "alternative" | "alternate" | "excursion" | "approach" | "connection" | "detour" | "link")
}

/// Whether test 30 looks at an object itself: a bicycle, foot or horse route.
fn leisure(o: &Object) -> bool {
    is(o, "type", "route") && tag(o, "route").and_then(Mode::of_route).is_some_and(|m| !m.public_transport())
}

/// The nodes of each way of a member, those on the main route of a relation included. The ways of a
/// stage that is a route of its own are taken together, as a gap in it is reported there. Asks `go`
/// before each object.
fn nodes_of(data: &Snapshot, member: ObjectId, go: &dyn Fn() -> bool) -> Result<Vec<BTreeSet<ObjectId>>, No> {
    // With each object, the place in `parts` of the stage it is in.
    let (mut parts, mut seen, mut left) = (Vec::<BTreeSet<ObjectId>>::new(), BTreeSet::new(), vec![(member, None)]);
    while let Some((id, stage)) = left.pop() {
        if !seen.insert((id, stage)) {
            continue;
        }
        if !go() {
            return Err(No::Stopped);
        }
        let object = data.live(id).ok_or(No::NotLoaded)?;
        match &object.element {
            Element::Node { .. } => {}
            Element::Way { nodes, .. } => {
                let nodes = nodes.iter().map(|n| ObjectId::Node(*n));
                match stage.and_then(|at: usize| parts.get_mut(at)) {
                    Some(part) => part.extend(nodes),
                    None => parts.push(nodes.collect()),
                }
            }
            Element::Relation { members, .. } => {
                let stage = stage.or_else(|| {
                    leisure(object).then(|| {
                        parts.push(BTreeSet::new());
                        parts.len() - 1
                    })
                });
                left.extend(members.iter().filter(|m| !aside(m)).map(|m| (m.target, stage)));
            }
        }
    }
    parts.retain(|nodes| !nodes.is_empty());
    Ok(parts)
}

/// The slots where a bicycle, foot or horse route goes on without a way there: the first of each
/// piece but the first piece. The order of the members doesn't matter, as many such routes
/// aren't sorted and have branches.
pub(crate) fn pieces(data: &Snapshot, members: &[Member], go: &dyn Fn() -> bool) -> Result<Vec<usize>, No> {
    fn root(piece: &mut [usize], mut part: usize) -> usize {
        while let Some(up) = piece.get(part).copied().filter(|up| *up != part) {
            let above = piece.get(up).copied().unwrap_or(up);
            if let Some(p) = piece.get_mut(part) {
                *p = above;
            }
            part = above;
        }
        part
    }
    // The slot of each part, and which part stands for the piece it is in.
    let (mut slots, mut piece, mut at) = (vec![], vec![], BTreeMap::new());
    for (slot, member) in members.iter().enumerate().filter(|(_, m)| !aside(m)) {
        for nodes in nodes_of(data, member.target, go)? {
            let part = piece.len();
            piece.push(part);
            slots.push(slot);
            for node in nodes {
                let first = *at.entry(node).or_insert(part);
                let (a, b) = (root(&mut piece, first), root(&mut piece, part));
                // The lowest part stands for the piece.
                if let Some(p) = piece.get_mut(a.max(b)) {
                    *p = a.min(b);
                }
            }
        }
    }
    let mut starts: Vec<usize> =
        (slots.iter().enumerate()).filter(|(part, _)| root(&mut piece, *part) == *part).skip(1).map(|(_, slot)| *slot).collect();
    starts.dedup();
    Ok(starts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{Options, check};
    use rustgis_data::osm::xml;

    const ALL: Options = Options { ends: false, stop_areas: true, leisure: true };

    fn report(body: &str) -> Result<Report, String> {
        let doc = xml::read(format!("<osm version='0.6'>{body}</osm>").as_bytes()).map_err(|e| e.to_string())?;
        // Nothing of it without being asked.
        let quiet = check(&doc.snapshot, None, Options { ends: false, ..Options::default() }, &|| true).ok_or("stopped")?;
        assert!(quiet.findings.iter().all(|f| !matches!(f.test, 14..=17 | 30)), "{quiet:?}");
        assert_eq!((quiet.areas, quiet.leisure), (0, 0));
        assert_eq!(check(&doc.snapshot, None, ALL, &|| false), None);
        check(&doc.snapshot, None, ALL, &|| true).ok_or("stopped".into())
    }

    fn tests(report: &Report) -> Vec<(u8, ObjectId, Vec<usize>)> {
        report.findings.iter().map(|f| (f.test, f.about, f.slots.clone())).collect()
    }

    const S: &str = "<node id='1' lat='0' lon='0'><tag k='public_transport' v='stop_position'/></node>";
    const P: &str = "<node id='2' lat='0' lon='0.0001'><tag k='public_transport' v='platform'/></node>";

    fn relation(id: i64, members: &[(&str, i64, &str)], tags: &[(&str, &str)]) -> String {
        let members: String = members.iter().map(|(t, r, role)| format!("<member type='{t}' ref='{r}' role='{role}'/>")).collect();
        let tags: String = tags.iter().map(|(k, v)| format!("<tag k='{k}' v='{v}'/>")).collect();
        format!("<relation id='{id}'>{members}{tags}</relation>")
    }

    fn area(members: &[(&str, i64, &str)]) -> String {
        relation(9, members, &[("type", "public_transport"), ("public_transport", "stop_area")])
    }

    #[test]
    fn what_a_stop_area_lacks() -> Result<(), String> {
        let node = |id| ObjectId::Node(rustgis_data::osm::model::NodeId(id));
        let nine = ObjectId::Relation(9);
        let (stop, platform) = (("node", 1, "stop"), ("node", 2, "platform"));
        for (members, found) in [
            (&[stop, platform][..], vec![]),
            // Without roles the tags say it.
            (&[("node", 1, ""), ("node", 2, "")], vec![]),
            (&[platform], vec![(14, nine), (16, node(1))]),
            (&[stop], vec![(15, nine), (16, node(2))]),
            (&[], vec![(14, nine), (15, nine), (16, node(1)), (16, node(2))]),
            // What isn't loaded counts by its role.
            (&[stop, platform, ("node", 99, "")], vec![]),
            (&[("node", 99, "stop"), platform], vec![(16, node(1))]),
        ] {
            let report = report(&format!("{S}{P}{}", area(members)))?;
            let mut got: Vec<_> = tests(&report).into_iter().map(|(test, about, _)| (test, about)).collect();
            got.sort_unstable();
            assert_eq!(got, found, "{members:?}");
            assert_eq!((report.areas, report.incomplete_areas.len()), (1, 0));
        }
        // Without a role it could be the stop position.
        let unsure = report(&format!("{P}{}", area(&[platform, ("node", 99, "")])))?;
        assert_eq!((unsure.areas, &unsure.incomplete_areas[..], unsure.findings.len()), (0, &[9][..], 0));
        // A platform by its older tag is one.
        let old = P.replace("public_transport", "highway");
        assert_eq!(tests(&report(&old)?), [(16, node(2), vec![])]);
        // A deleted stop area holds nothing.
        let gone = area(&[stop, platform]).replacen("<relation", "<relation action='delete'", 1);
        assert_eq!(tests(&report(&format!("{S}{P}{gone}"))?), [(16, node(1), vec![]), (16, node(2), vec![])]);
        Ok(())
    }

    #[test]
    fn the_routes_of_a_stop_area() -> Result<(), String> {
        let bus =
            |id, members: &[(&str, i64, &str)], name: &str| relation(id, members, &[("type", "route"), ("route", "bus"), ("ref", name)]);
        let (stop, platform) = (("node", 1, "stop"), ("node", 2, "platform"));
        let whole = area(&[stop, platform]);
        for (first, second, found) in [
            (&[stop, platform][..], &[stop, platform][..], None),
            (&[stop, platform], &[platform], Some("43")),
            (&[stop, platform], &[stop], Some("43")),
            (&[stop], &[platform], Some("42, 43")),
            // Routes that have only the platforms are fine.
            (&[platform], &[platform], None),
            (&[stop], &[stop], None),
        ] {
            let report = report(&format!("{S}{P}{whole}{}{}", bus(20, first, "42"), bus(21, second, "43")))?;
            let seventeen: Vec<_> = report.findings.iter().filter(|f| f.test == 17).map(|f| (f.about, &*f.detail)).collect();
            assert_eq!(seventeen, found.map(|d| (ObjectId::Relation(9), d)).into_iter().collect::<Vec<_>>(), "{first:?} {second:?}");
        }
        // What isn't loaded may be the platform the second route has, but not the one of a third.
        let open = area(&[stop, platform, ("node", 99, "")]);
        let (both, late) = (&[stop, platform][..], &[stop, ("node", 99, "")][..]);
        let unsure = report(&format!("{S}{P}{open}{}{}", bus(20, both, "42"), bus(21, late, "43")))?;
        assert_eq!((unsure.areas, &unsure.incomplete_areas[..], unsure.findings.len()), (0, &[9][..], 0));
        let third = report(&format!("{S}{P}{open}{}{}{}", bus(20, both, "42"), bus(21, late, "43"), bus(22, &[stop], "44")))?;
        assert_eq!((third.areas, third.findings.iter().map(|f| (f.test, &*f.detail)).collect::<Vec<_>>()), (1, vec![(17, "44")]));
        let same = report(&format!("{S}{P}{open}{}", bus(20, &[stop, platform, ("node", 99, "")], "42")))?;
        assert_eq!((same.areas, same.findings.len()), (1, 0));
        // The road the stop is on may be in a bicycle route.
        let cycle = relation(22, &[platform], &[("type", "route"), ("route", "bicycle")]);
        let report = report(&format!("{S}{P}{whole}{}{cycle}", bus(20, &[stop, platform], "42")))?;
        assert!(report.findings.iter().all(|f| f.test != 17), "{report:?}");
        Ok(())
    }

    #[test]
    fn a_stop_area_can_be_stopped_at_each_member() -> Result<(), String> {
        let (stop, platform) = (("node", 1, "stop"), ("node", 2, "platform"));
        let bus = |id, members: &[_]| relation(id, members, &[("type", "route"), ("route", "bus")]);
        let body = format!("{S}{P}{}{}{}", area(&[stop, platform]), bus(20, &[stop]), bus(21, &[platform]));
        let doc = xml::read(format!("<osm version='0.6'>{body}</osm>").as_bytes()).map_err(|e| e.to_string())?;
        // Each of the two is looked at for what it is, its routes, and whether it is concerned.
        for stop in 0..=6 {
            let looks = std::cell::Cell::new(0);
            let go = || looks.replace(looks.get() + 1) < stop;
            let mut report = Report::default();
            let done = stop_areas(&doc.snapshot, &|| true, &go, &mut report);
            let found = report.findings.iter().any(|f| f.test == 17);
            assert_eq!((done.is_some(), found), (stop == 6, stop == 6), "{stop}");
        }
        Ok(())
    }

    #[test]
    fn gaps_in_bicycle_foot_and_horse_routes() -> Result<(), String> {
        let mut land: String = (1..=6).map(|n| format!("<node id='{n}' lat='0' lon='0.00{n}'/>")).collect();
        for n in 1..=5 {
            land += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='path'/></way>", n + 1);
        }
        // Ways 1 and 2 in a relation of their own, which has a gap inside in the second.
        land += &relation(30, &[("way", 1, ""), ("way", 2, "")], &[]);
        land += &relation(31, &[("way", 1, ""), ("way", 5, "")], &[]);
        // Its main way is loaded, what is beside it isn't; and one where that would close a gap.
        land += &relation(32, &[("way", 1, ""), ("way", 99, "alternative")], &[]);
        land += &relation(33, &[("way", 1, ""), ("way", 2, "alternative")], &[]);
        let way = |id| ("way", id, "");
        for (members, found) in [
            (&[way(1), way(2), way(3)][..], Some(vec![])),
            // In any order.
            (&[way(3), way(1), way(2)], Some(vec![])),
            (&[way(1), way(3), way(5)], Some(vec![1, 2])),
            (&[way(1), way(2), way(4), way(5)], Some(vec![2])),
            (&[way(1), way(2), ("way", 5, "alternative")], Some(vec![])),
            (&[way(1), ("node", 6, "guidepost"), way(2)], Some(vec![])),
            (&[("relation", 30, ""), way(3)], Some(vec![])),
            (&[("relation", 30, ""), way(4)], Some(vec![1])),
            // A gap inside a relation that isn't a route, which nothing else reports.
            (&[("relation", 31, ""), way(2)], Some(vec![0])),
            (&[way(2), ("relation", 31, "")], Some(vec![1])),
            (&[("relation", 31, ""), way(2), way(3), way(4)], Some(vec![])),
            (&[("relation", 32, ""), way(2)], Some(vec![])),
            (&[("relation", 33, ""), way(3)], Some(vec![1])),
            (&[way(1), way(99)], None),
        ] {
            for kind in ["bicycle", "hiking", "horse"] {
                let report = report(&format!("{land}{}", relation(9, members, &[("type", "route"), ("route", kind)])))?;
                let expected = found.iter().filter(|slots| !slots.is_empty()).map(|slots| (30, ObjectId::Relation(9), slots.clone()));
                assert_eq!(tests(&report), expected.collect::<Vec<_>>(), "{members:?}");
                assert_eq!(
                    (report.leisure, report.without(crate::check::LeftOut::Incomplete).len()),
                    if found.is_some() { (1, 0) } else { (0, 1) }
                );
            }
        }
        // A gap inside a stage that is a route is the stage's own, also where a way of it is a member too.
        let stage = relation(31, &[way(1), way(5)], &[("type", "route"), ("route", "hiking")]);
        let whole = land.replace(&relation(31, &[way(1), way(5)], &[]), &stage);
        for members in [&[("relation", 31, ""), way(2)][..], &[way(1), ("relation", 31, ""), way(2)], &[("relation", 34, "")]] {
            let holder = relation(34, &[("relation", 31, ""), way(1)], &[]);
            let route = relation(9, members, &[("type", "route"), ("route", "hiking")]);
            assert_eq!(tests(&report(&format!("{whole}{holder}{route}"))?), [(30, ObjectId::Relation(31), vec![1])], "{members:?}");
        }
        // Within a route it can be stopped at each object, which isn't counted as a route.
        let doc = xml::read(
            format!(
                "<osm version='0.6'>{land}{}</osm>",
                relation(9, &[way(1), ("relation", 30, "")], &[("type", "route"), ("route", "foot")])
            )
            .as_bytes(),
        );
        let doc = doc.map_err(|e| e.to_string())?;
        for stop in 0..=4 {
            let (routes, looks) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let next = || routes.replace(routes.get() + 1) < 9;
            let go = || looks.replace(looks.get() + 1) < stop;
            let done = crate::check::check_with(&doc.snapshot, None, ALL, &next, &go);
            assert_eq!((done.is_some(), routes.get()), (stop == 4, 1), "{stop}");
        }
        // A relation that holds itself.
        let own = relation(9, &[("relation", 9, ""), way(1)], &[("type", "route"), ("route", "foot")]);
        assert_eq!(tests(&report(&format!("{land}{own}"))?), []);
        Ok(())
    }
}
