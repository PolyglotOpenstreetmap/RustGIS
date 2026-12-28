//! The checks somebody asks for: stop areas (14 to 17), and gaps in bicycle, foot and horse routes
//! (30). See doc/PTCHECKS.md.
use crate::check::{Finding, Level, Report, is, is_platform, live, stop_tags, tag};
use rustgis_data::osm::model::{Element, Member, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::Mode;
use std::collections::{BTreeMap, BTreeSet};

/// Most routes named in a finding.
const NAMED: usize = 10;

fn finding(test: u8, about: ObjectId, slots: Vec<usize>, text: &'static str) -> Finding {
    Finding { test, level: Level::Warning, about, slots, text, detail: String::new(), fix: None, choices: vec![] }
}

fn stop_position(o: &Object) -> bool {
    is(o, "public_transport", "stop_position")
}

fn stop_area(o: &Object) -> bool {
    matches!(o.element, Element::Relation { .. }) && is(o, "public_transport", "stop_area")
}

/// Whether the stop area checks look at an object: a stop area, a stop position or a platform.
pub fn of_stop_areas(o: &Object) -> bool {
    stop_area(o) || matches!(tag(o, "public_transport"), Some("stop_position" | "platform"))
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
    match live(data, member.target) {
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
        live(data, *p)
            .is_some_and(|o| is(o, "type", "route") && tag(o, "route").and_then(Mode::of_route).is_some_and(Mode::public_transport))
    })
}

fn area(data: &Snapshot, id: ObjectId, members: &[Member], report: &mut Report) {
    let parts: Vec<Part> = members.iter().map(|m| part(data, m)).collect();
    let slots = |wanted: Part| parts.iter().enumerate().filter(move |(_, p)| **p == wanted).map(|(slot, _)| slot);
    let (no_stop, no_platform) = (slots(Part::Stop).next().is_none(), slots(Part::Platform).next().is_none());
    if (no_stop || no_platform) && parts.contains(&Part::Unknown) {
        if let ObjectId::Relation(id) = id {
            report.incomplete_areas.push(id);
        }
        return;
    }
    report.areas += 1;
    if no_stop {
        report.findings.push(finding(14, id, vec![], "Stop area has no stop position"));
    }
    if no_platform {
        report.findings.push(finding(15, id, vec![], "Stop area has no platform"));
    }
    let of = |wanted: Part| -> BTreeSet<ObjectId> {
        slots(wanted).filter_map(|slot| members.get(slot)).flat_map(|m| routes(data, m.target)).collect()
    };
    let (stops, platforms) = (of(Part::Stop), of(Part::Platform));
    // Where routes have only the platforms, or only the stop positions, there is nothing to compare.
    if stops.is_empty() || platforms.is_empty() || stops == platforms {
        return;
    }
    let differing: Vec<ObjectId> = stops.symmetric_difference(&platforms).copied().collect();
    let names: BTreeSet<String> = (differing.iter())
        .filter_map(|r| {
            let ObjectId::Relation(id) = r else { return None };
            Some(live(data, *r).and_then(|o| tag(o, "ref")).filter(|r| !r.is_empty()).map_or_else(|| id.to_string(), str::to_owned))
        })
        .collect();
    let concerned = |m: &Member| routes(data, m.target).any(|r| differing.contains(&r));
    let slots = members.iter().enumerate().filter(|(_, m)| concerned(m)).map(|(slot, _)| slot).collect();
    let mut found = finding(17, id, slots, "Stop positions and platforms of the stop area are in different routes");
    found.detail = names.iter().take(NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    if names.len() > NAMED {
        found.detail += " …";
    }
    report.findings.push(found);
}

/// Tests 14 to 17, on all that is loaded. `go` is asked before each stop area, stop position and
/// platform; `None` when it said no.
pub(crate) fn stop_areas(data: &Snapshot, go: &dyn Fn() -> bool, report: &mut Report) -> Option<()> {
    for object in data.objects().filter(|o| of_stop_areas(o)) {
        if !go() {
            return None;
        }
        let id = object.id();
        if live(data, id).is_none() {
            continue;
        }
        match &object.element {
            Element::Relation { members, .. } if stop_area(object) => area(data, id, members, report),
            _ => {
                if stop_tags(object) && !data.parents(id).any(|p| live(data, p.parent).is_some_and(stop_area)) {
                    report.findings.push(finding(16, id, vec![], "Stop position or platform is in no stop area"));
                }
            }
        }
    }
    Some(())
}

/// The nodes of the ways of a member, those of a relation's members included; `None` when one isn't
/// loaded.
fn nodes_of(data: &Snapshot, member: ObjectId) -> Option<BTreeSet<ObjectId>> {
    let (mut nodes, mut seen, mut left) = (BTreeSet::new(), BTreeSet::new(), vec![member]);
    while let Some(id) = left.pop() {
        if !seen.insert(id) {
            continue;
        }
        match &live(data, id)?.element {
            Element::Node { .. } => {}
            Element::Way { nodes: way, .. } => nodes.extend(way.iter().map(|n| ObjectId::Node(*n))),
            Element::Relation { members, .. } => left.extend(members.iter().map(|m| m.target)),
        }
    }
    Some(nodes)
}

/// The slots where a bicycle, foot or horse route goes on without a way there: the first of each
/// piece but the first piece. The order of the members doesn't matter, as many such routes
/// aren't sorted and have branches. `None` when not all of it is loaded.
pub(crate) fn pieces(data: &Snapshot, members: &[Member]) -> Option<Vec<usize>> {
    // Which slot stands for the piece of each.
    let mut piece: Vec<usize> = (0..members.len()).collect();
    fn root(piece: &mut [usize], mut slot: usize) -> usize {
        while let Some(up) = piece.get(slot).copied().filter(|up| *up != slot) {
            let above = piece.get(up).copied().unwrap_or(up);
            if let Some(p) = piece.get_mut(slot) {
                *p = above;
            }
            slot = above;
        }
        slot
    }
    let (mut at, mut on) = (BTreeMap::new(), vec![]);
    for (slot, member) in members.iter().enumerate() {
        // The ways beside the main route don't have to join each other.
        let role = member.role.as_deref().unwrap_or_default();
        if matches!(role, "alternative" | "alternate" | "excursion" | "approach" | "connection" | "detour" | "link") {
            continue;
        }
        let nodes = nodes_of(data, member.target)?;
        if nodes.is_empty() {
            continue;
        }
        on.push(slot);
        for node in nodes {
            let first = *at.entry(node).or_insert(slot);
            let (a, b) = (root(&mut piece, first), root(&mut piece, slot));
            // The lowest slot stands for the piece.
            if let Some(p) = piece.get_mut(a.max(b)) {
                *p = a.min(b);
            }
        }
    }
    Some(on.into_iter().filter(|slot| root(&mut piece, *slot) == *slot).skip(1).collect())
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
        // The road the stop is on may be in a bicycle route.
        let cycle = relation(22, &[platform], &[("type", "route"), ("route", "bicycle")]);
        let report = report(&format!("{S}{P}{whole}{}{cycle}", bus(20, &[stop, platform], "42")))?;
        assert!(report.findings.iter().all(|f| f.test != 17), "{report:?}");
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
            // A gap inside a stage is the stage's own.
            (&[("relation", 31, ""), way(2)], Some(vec![])),
            (&[way(1), way(99)], None),
        ] {
            for kind in ["bicycle", "hiking", "horse"] {
                let report = report(&format!("{land}{}", relation(9, members, &[("type", "route"), ("route", kind)])))?;
                let expected = found.iter().filter(|slots| !slots.is_empty()).map(|slots| (30, ObjectId::Relation(9), slots.clone()));
                assert_eq!(tests(&report), expected.collect::<Vec<_>>(), "{members:?}");
                assert_eq!((report.leisure, report.incomplete.len()), if found.is_some() { (1, 0) } else { (0, 1) });
            }
        }
        // A relation that holds itself.
        let own = relation(9, &[("relation", 9, ""), way(1)], &[("type", "route"), ("route", "foot")]);
        assert_eq!(tests(&report(&format!("{land}{own}"))?), []);
        Ok(())
    }
}
