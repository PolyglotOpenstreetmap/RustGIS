//! The checks of a route, by the numbers PT Assistant's users know. See doc/PTCHECKS.md.
use crate::extra;
use crate::travel::{Travel, travel};
use rustgis_data::osm::model::{Element, Member, NodeId, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::{
    Evidence, Issue, Mode, Passage, Placed, PtStop, Refusal, RouteError, RouteStops, Spot, passage, places_within, route_stops,
};
use rustgis_osm_editor::edit::Edit;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Level {
    Error,
    Warning,
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub test: u8,
    pub level: Level,
    /// The route, stop area or stop it is about.
    pub about: ObjectId,
    /// Positions in the member list, in order. Empty for the object itself.
    pub slots: Vec<usize>,
    /// To be translated.
    pub text: &'static str,
    /// The values it is about: names, refs, keys. Often empty.
    pub detail: String,
    pub fix: Option<Fix>,
    /// Several corrections of which one has to be picked, each with what tells it apart.
    pub choices: Vec<(String, Fix)>,
}

/// Which of the optional checks run.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options {
    /// 6 and 7: a route starts and ends at a stop position, at the end of a way.
    pub ends: bool,
    /// 14 to 17: stop areas, and the stop positions and platforms in none. Only when all routes are
    /// checked, as they aren't about one.
    pub stop_areas: bool,
    /// 30: gaps in bicycle, foot and horse routes.
    pub leisure: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { ends: true, stop_areas: false, leisure: false }
    }
}

/// A correction, worked out again when it is applied.
#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    route: i64,
    /// The members when the route was checked.
    seen: Vec<Member>,
    /// What it does, to be translated.
    pub what: &'static str,
    recipe: Recipe,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Recipe {
    /// Makes a platform node on the road the stop position it is.
    StopPosition(usize),
    /// The whole member list as it should be, and whether that settles `fixme:relation`.
    Members { members: Vec<Member>, sorted: bool },
}

/// The kinds of public transport route that there are no checks for.
pub const UNSUPPORTED: [&str; 4] = ["ferry", "funicular", "aerialway", "minibus"];

/// Why a route wasn't checked, in the order it is told.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum LeftOut {
    /// Not all of it is loaded.
    Incomplete,
    /// It has another version of the scheme than 2.
    OtherVersion,
    /// It has no fixed way.
    OnDemand,
    /// There are no checks for its kind, see [`UNSUPPORTED`].
    Unsupported,
    /// It passes its stops more than [`PASSES`] times.
    TooLarge,
}

#[derive(Debug, Default, PartialEq)]
pub struct Report {
    /// By route, then test, then member.
    pub findings: Vec<Finding>,
    pub checked: usize,
    /// The routes that weren't checked, by why not.
    pub left_out: BTreeMap<LeftOut, Vec<i64>>,
    /// A route with a gap between two stops, and another that could tell how to go on but couldn't be read.
    pub not_compared: Vec<(i64, i64)>,
    /// Bicycle, foot and horse routes looked at for gaps.
    pub leisure: usize,
    pub areas: usize,
    /// Stop areas of which a member that isn't loaded could be the stop position or platform.
    pub incomplete_areas: Vec<i64>,
}

impl Report {
    fn leave_out(&mut self, route: i64, why: LeftOut) {
        self.left_out.entry(why).or_default().push(route);
    }

    /// The routes left out for a reason.
    pub fn without(&self, why: LeftOut) -> &[i64] {
        self.left_out.get(&why).map(Vec::as_slice).unwrap_or_default()
    }

    /// The routes that couldn't be read when looking for a way to close a gap in another, each once.
    pub fn unread(&self) -> Vec<i64> {
        self.not_compared.iter().map(|(_, other)| *other).collect::<BTreeSet<_>>().into_iter().collect()
    }
}

pub(crate) fn tag<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    o.tags.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

pub(crate) fn is(o: &Object, key: &str, value: &str) -> bool {
    tag(o, key) == Some(value)
}

/// How often a route can pass its stops, all of them together. No real one comes near it. The order of
/// the stops compares each pass with every other, so the time and the memory go up with the square.
pub const PASSES: usize = 1 << 14;

/// What a check looks at, read once.
pub(crate) struct Route<'a> {
    pub(crate) data: &'a Snapshot,
    pub(crate) id: i64,
    pub(crate) object: &'a Object,
    pub(crate) members: &'a [Member],
    pub(crate) mode: Mode,
    pub(crate) stops: RouteStops<'a>,
    pub(crate) places: Vec<Placed>,
    pub(crate) travel: Travel<'a>,
    /// For each visit the ways of the route it can be served from.
    pub(crate) near: Vec<Vec<(i64, Spot)>>,
    /// Other routes that couldn't be read for a comparison.
    pub(crate) unread: RefCell<BTreeSet<i64>>,
}

/// Whether everything the relation needs for a check is loaded.
pub(crate) fn complete(data: &Snapshot, members: &[Member]) -> bool {
    let placed = |n: &NodeId| matches!(data.live(ObjectId::Node(*n)).map(|o| &o.element), Some(Element::Node { position: Some(_), .. }));
    members.iter().all(|m| match data.live(m.target).map(|o| &o.element) {
        Some(Element::Node { id, .. }) => placed(id),
        Some(Element::Way { nodes, .. }) => nodes.len() > 1 && nodes.iter().all(placed),
        Some(Element::Relation { .. }) => true,
        None => false,
    })
}

/// Checks `routes`, or every loaded one. `go` is asked before each whether to carry on; `None` when
/// it said no.
pub fn check(data: &Snapshot, routes: Option<&BTreeSet<i64>>, options: Options, go: &dyn Fn() -> bool) -> Option<Report> {
    check_with(data, routes, options, go, go)
}

/// [`check`], asking `next` before each route, stop area and stop, and `go` within a long one, for a
/// caller that counts them.
pub fn check_with(
    data: &Snapshot,
    routes: Option<&BTreeSet<i64>>,
    options: Options,
    next: &dyn Fn() -> bool,
    go: &dyn Fn() -> bool,
) -> Option<Report> {
    let mut report = Report::default();
    let mut leisure: BTreeMap<(&str, Vec<ObjectId>), i64> = BTreeMap::new();
    // Named routes are looked up; else all objects are gone through.
    let named = routes.map(|r| r.iter().filter_map(|id| data.get(ObjectId::Relation(*id))).collect::<Vec<_>>());
    let all = named.is_none().then(|| data.objects());
    for object in named.into_iter().flatten().chain(all.into_iter().flatten()) {
        let Element::Relation { id, members } = &object.element else { continue };
        if data.live(object.id()).is_none() || !is(object, "type", "route") {
            continue;
        }
        if let Some(kind @ ("bicycle" | "foot" | "horse")) = tag(object, "route") {
            let mut same: Vec<ObjectId> = members.iter().map(|m| m.target).collect();
            same.sort_unstable();
            if let (false, Some(first)) = (same.is_empty(), leisure.insert((kind, same), *id)) {
                let text = "Another route of the same kind has identical members";
                let detail = format!("relation {first}");
                report.findings.push(Finding {
                    test: 31,
                    level: Level::Warning,
                    about: object.id(),
                    slots: vec![],
                    text,
                    detail,
                    fix: None,
                    choices: vec![],
                });
            }
        }
        let Some(mode) = tag(object, "route").and_then(Mode::of_route) else {
            if tag(object, "route").is_some_and(|kind| UNSUPPORTED.contains(&kind)) {
                report.leave_out(*id, LeftOut::Unsupported);
            }
            continue;
        };
        if !mode.public_transport() {
            if options.leisure {
                if !next() {
                    return None;
                }
                match extra::pieces(data, members, go) {
                    Err(extra::No::Stopped) => return None,
                    Err(extra::No::NotLoaded) => report.leave_out(*id, LeftOut::Incomplete),
                    Ok(slots) => {
                        report.leisure += 1;
                        if !slots.is_empty() {
                            let text = "There is a gap in the bicycle, foot or horse route";
                            let (about, detail) = (object.id(), String::new());
                            report.findings.push(Finding {
                                test: 30,
                                level: Level::Warning,
                                about,
                                slots,
                                text,
                                detail,
                                fix: None,
                                choices: vec![],
                            });
                        }
                    }
                }
            }
            continue;
        }
        if is(object, "bus", "on_demand") {
            report.leave_out(*id, LeftOut::OnDemand);
            continue;
        }
        if !next() {
            return None;
        }
        if !is(object, "public_transport:version", "2") {
            report.leave_out(*id, LeftOut::OtherVersion);
            continue;
        }
        if !complete(data, members) {
            report.leave_out(*id, LeftOut::Incomplete);
            continue;
        }
        let route = match Route::read(data, *id, object, members, mode) {
            Ok(route) => route,
            Err(why) => {
                report.leave_out(*id, if why == RouteError::TooLarge { LeftOut::TooLarge } else { LeftOut::Incomplete });
                continue;
            }
        };
        report.checked += 1;
        let start = report.findings.len();
        route.roads(&mut report.findings);
        route.roles(&mut report.findings);
        route.stop_nodes(&mut report.findings);
        route.tags(&mut report.findings);
        route.lines(&mut report.findings);
        route.order(go, &mut report.findings);
        report.not_compared.extend(route.unread.take().into_iter().map(|other| (*id, other)));
        route.ends(options, &mut report.findings);
        report.findings[start..].sort_by(|a, b| (a.test, &a.slots).cmp(&(b.test, &b.slots)));
    }
    if options.stop_areas && routes.is_none() {
        extra::stop_areas(data, next, go, &mut report)?;
    }
    Some(report)
}

impl<'a> Route<'a> {
    pub(crate) fn read(data: &'a Snapshot, id: i64, object: &'a Object, members: &'a [Member], mode: Mode) -> Result<Self, RouteError> {
        // This only bounds the memory: it also counts the ways at a stop that the route doesn't have.
        let (stops, places) = (route_stops(data, id)?, places_within(data, id, 4 * PASSES)?);
        // A way may come by the same stop many times, which `beside` counts as once.
        if places.iter().map(|placed| placed.places.len()).sum::<usize>() > PASSES {
            return Err(RouteError::TooLarge);
        }
        let travel = travel(data, &stops, mode);
        let mut route = Self { data, id, object, members, mode, stops, places, travel, near: vec![], unread: RefCell::default() };
        route.near = route.beside(PASSES)?;
        Ok(route)
    }

    pub(crate) fn finding(&self, test: u8, level: Level, slots: Vec<usize>, text: &'static str) -> Finding {
        Finding { test, level, about: self.object.id(), slots, text, detail: String::new(), fix: None, choices: vec![] }
    }

    fn roads(&self, out: &mut Vec<Finding>) {
        let (mut unsuited, mut works, mut against) = (vec![], vec![], vec![]);
        for (way, drive) in self.travel.ways.iter().zip(&self.travel.drives) {
            let open = passage(way.object, self.mode);
            // Without a known direction only what holds for both is said.
            match drive.map_or(open.any(), |d| open.get(d.direction)) {
                Passage::No(Refusal::Construction) => works.push(way.slot),
                Passage::No(Refusal::Oneway) => against.push(way.slot),
                Passage::No(Refusal::Kind | Refusal::Access) => unsuited.push(way.slot),
                Passage::Yes | Passage::Limited => {}
            }
        }
        for (test, level, slots, text) in [
            (1, Level::Warning, unsuited, "Route type does not match the type of the road it passes on"),
            (2, Level::Warning, works, "Road is under construction"),
            (3, Level::Warning, against, "Route passes a oneway road in the wrong direction"),
        ] {
            if !slots.is_empty() {
                out.push(self.finding(test, level, slots, text));
            }
        }
    }

    fn roles(&self, out: &mut Vec<Finding>) {
        let mut slots: BTreeSet<usize> = (self.stops.issues.iter())
            .filter(|(_, issue)| matches!(issue, Issue::UnsupportedRole | Issue::NonNodeStop | Issue::DuplicateTag))
            .map(|(at, _)| at.position)
            .collect();
        for visit in &self.stops.visits {
            for source in sources(visit) {
                // A stop without a role, or a role on something that isn't a stop.
                let tagged = self.data.live(source.1).is_some_and(stop_tags);
                if visit.inferred_from_tag && self.members.get(source.0).and_then(|m| m.role.as_deref()).unwrap_or_default().is_empty()
                    || !tagged
                {
                    slots.insert(source.0);
                }
            }
        }
        for other in &self.stops.other {
            let fits = match self.data.live(other.member.target).map(|o| &o.element) {
                Some(Element::Way { .. }) => true,
                Some(Element::Relation { members, .. }) => members.iter().all(|m| matches!(m.target, ObjectId::Way(_))),
                _ => false,
            };
            if !fits {
                slots.insert(other.occurrence.position);
            }
        }
        if !slots.is_empty() {
            out.push(self.finding(5, Level::Warning, slots.into_iter().collect(), "Relation member roles do not match tags"));
        }
    }

    /// Whether a road or track runs through the node.
    fn on_road(&self, node: ObjectId) -> bool {
        self.data.parents(node).filter_map(|at| self.data.live(at.parent)).any(|o| {
            matches!(o.element, Element::Way { .. })
                && !is_platform(o)
                && (tag(o, "highway").is_some() || tag(o, "railway").is_some() || is(o, "route", "ferry"))
        })
    }

    fn stop_nodes(&self, out: &mut Vec<Finding>) {
        let (mut loose, mut unserved, mut seen) = (vec![], vec![], BTreeSet::new());
        for (at, visit) in self.stops.visits.iter().enumerate() {
            // The first and the last are test 32.
            if !self.served(at) && at > 0 && at + 1 < self.places.len() {
                unserved.extend(sources(visit).first().map(|s| s.0));
            }
            for (slot, target) in sources(visit) {
                let Some(o) = self.data.live(target).filter(|o| matches!(o.element, Element::Node { .. })) else { continue };
                let on_road = self.on_road(target);
                if is(o, "public_transport", "stop_position") && !on_road {
                    loose.push(slot);
                }
                if is(o, "public_transport", "platform") && on_road && seen.insert(target) {
                    let mut finding = self.finding(9, Level::Warning, vec![slot], "Platform should not be part of a way");
                    finding.fix =
                        Some(self.fix("Makes the platform a stop position, with the role stop in its routes", Recipe::StopPosition(slot)));
                    out.push(finding);
                }
            }
        }
        if !loose.is_empty() {
            out.push(self.finding(8, Level::Warning, loose, "Stop_position is not part of a way"));
        }
        if !unserved.is_empty() {
            out.push(self.finding(10, Level::Warning, unserved, "Stop not served"));
        }
    }

    fn tags(&self, out: &mut Vec<Finding>) {
        let first = "The name of the first stop does not match the \"from\" tag of the route";
        let last = "The name of the last stop does not match the \"to\" tag of the route";
        for (visit, key, text) in [(self.stops.visits.first(), "from", first), (self.stops.visits.last(), "to", last)] {
            let (Some(visit), Some(value)) = (visit, tag(self.object, key)) else { continue };
            let at = sources(visit);
            let named: Vec<&Object> = at.iter().filter_map(|s| self.data.live(s.1)).collect();
            let names: Vec<&str> = named
                .iter()
                .flat_map(|o| &o.tags)
                .filter(|(k, _)| k == "name" || k.starts_with("name:"))
                .map(|(_, v)| v.as_str())
                .collect();
            // `from=Leuven` for the stop "Leuven Station perron 3".
            let same = |a: &str| {
                let (a, b) = (a.trim().to_lowercase(), value.trim().to_lowercase());
                a.contains(&b) || b.contains(&a)
            };
            if let (Some(name), false) = (names.first(), names.iter().any(|n| same(n))) {
                let mut finding = self.finding(21, Level::Warning, at.iter().map(|s| s.0).collect(), text);
                finding.detail = format!("{name} / {value}");
                out.push(finding);
            }
        }
    }

    pub(crate) fn fix(&self, what: &'static str, recipe: Recipe) -> Fix {
        Fix { what, route: self.id, seen: self.members.to_vec(), recipe }
    }
}

/// The members of a visit, by slot.
pub(crate) fn sources(visit: &PtStop<'_>) -> Vec<(usize, ObjectId)> {
    let mut found: Vec<_> = match visit.evidence {
        Evidence::Stop(s) | Evidence::Platform(s) => vec![s],
        Evidence::Pair { stop, platform } => vec![stop, platform],
    }
    .into_iter()
    .map(|s| (s.occurrence.position, s.member.target))
    .collect();
    found.sort_unstable();
    found
}

pub(crate) fn is_platform(o: &Object) -> bool {
    ["public_transport", "highway", "railway"].iter().any(|k| is(o, k, "platform"))
}

pub(crate) fn stop_tags(o: &Object) -> bool {
    is_platform(o)
        || is(o, "public_transport", "stop_position")
        || is(o, "highway", "bus_stop")
        || matches!(tag(o, "railway"), Some("stop" | "halt" | "tram_stop" | "platform_edge"))
}

impl Fix {
    pub fn route(&self) -> i64 {
        self.route
    }

    /// The edits on the snapshot of now. Refused when the route has other members than it had.
    pub fn edits(&self, data: &Snapshot) -> Result<Vec<Edit>, String> {
        let changed = || "The route changed since it was checked. Check it again.".to_owned();
        let object = data.live(ObjectId::Relation(self.route)).ok_or_else(changed)?;
        let Element::Relation { members, .. } = &object.element else { return Err(changed()) };
        if *members != self.seen {
            return Err(changed());
        }
        match &self.recipe {
            Recipe::Members { members: wanted, sorted } => {
                let relation = self.route;
                let start = members.iter().zip(wanted).take_while(|(a, b)| a == b).count();
                let most = members.len().min(wanted.len()) - start;
                let end = members.iter().rev().zip(wanted.iter().rev()).take(most).take_while(|(a, b)| a == b).count();
                let mut edits: Vec<Edit> = (start..members.len() - end).rev().map(|at| Edit::RemoveMember { relation, at }).collect();
                let new = wanted.iter().enumerate().take(wanted.len() - end).skip(start);
                edits.extend(new.map(|(at, m)| Edit::InsertMember { relation, at, member: m.clone() }));
                if *sorted && is(object, "fixme:relation", "order members") {
                    edits.push(Edit::Tag(object.id(), "fixme:relation".into(), None));
                }
                Ok(edits)
            }
            Recipe::StopPosition(slot) => {
                let member = members.get(*slot).ok_or_else(changed)?;
                data.live(member.target).filter(|o| is(o, "public_transport", "platform")).ok_or_else(changed)?;
                let mut edits = vec![Edit::Tag(member.target, "public_transport".into(), Some("stop_position".into()))];
                // The node is the platform of other routes too.
                for at in data.parents(member.target) {
                    let (ObjectId::Relation(relation), Some(o)) = (at.parent, data.live(at.parent)) else { continue };
                    let Element::Relation { members, .. } = &o.element else { continue };
                    let role = members.get(at.position).and_then(|m| m.role.as_deref()).unwrap_or_default();
                    if let Some(rest) = role.strip_prefix("platform")
                        && is(o, "type", "route")
                    {
                        edits.push(Edit::Role { relation, at: at.position, role: Some(format!("stop{rest}")) });
                    }
                }
                Ok(edits)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::xml;
    use rustgis_osm_editor::edit::Editor;

    const QUIET: Options = Options { ends: false, stop_areas: false, leisure: false };

    /// A street 1-2-3 east along the equator, in two ways, and a platform beside each end.
    fn town(change: &[(&str, &str)]) -> Result<xml::Document, String> {
        let mut text = r#"<osm version="0.6">
            <node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="0.001"/><node id="3" lat="0" lon="0.002"/>
            <node id="4" lat="0.0001" lon="0.0002"><tag k="public_transport" v="platform"/><tag k="name" v="Oost"/></node>
            <node id="5" lat="0.0001" lon="0.0018"><tag k="public_transport" v="platform"/><tag k="name" v="West"/></node>
            <way id="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary"/></way>
            <way id="2"><nd ref="2"/><nd ref="3"/><tag k="highway" v="primary"/></way>
            <relation id="7"><member type="node" ref="4" role="platform"/><member type="node" ref="5" role="platform"/>
            <member type="way" ref="1" role=""/><member type="way" ref="2" role=""/>
            <tag k="type" v="route"/><tag k="route" v="bus"/><tag k="public_transport:version" v="2"/>
            <tag k="from" v="Oost"/><tag k="to" v="West"/></relation></osm>"#
            .to_owned();
        for (a, b) in change {
            assert_eq!(text.matches(a).count(), 1, "{a}");
            text = text.replace(a, b);
        }
        xml::read(text.as_bytes()).map_err(|e| e.to_string())
    }

    fn found(change: &[(&str, &str)]) -> Result<Vec<(u8, Vec<usize>)>, String> {
        let doc = town(change)?;
        let report = check(&doc.snapshot, None, QUIET, &|| true).ok_or("stopped")?;
        assert_eq!(report.checked, 1, "{report:?}");
        Ok(report.findings.into_iter().map(|f| (f.test, f.slots)).collect())
    }

    const WAY2: &str = r#"<nd ref="3"/><tag k="highway" v="primary"/>"#;

    #[test]
    fn a_good_route_gives_nothing_and_each_fault_its_number() -> Result<(), String> {
        assert_eq!(found(&[])?, []);
        for (from, to, expected) in [
            (WAY2, r#"<nd ref="3"/><tag k="highway" v="footway"/>"#, (1, vec![3])),
            (WAY2, r#"<nd ref="3"/><tag k="highway" v="primary"/><tag k="bus" v="no"/>"#, (1, vec![3])),
            (WAY2, r#"<nd ref="3"/><tag k="highway" v="construction"/>"#, (2, vec![3])),
            (WAY2, r#"<nd ref="3"/><tag k="highway" v="primary"/><tag k="oneway" v="-1"/>"#, (3, vec![3])),
            (r#"ref="5" role="platform""#, r#"ref="5" role="platfrom""#, (5, vec![1])),
            (r#"ref="5" role="platform""#, r#"ref="5" role="""#, (5, vec![1])),
            (r#"<tag k="public_transport" v="platform"/><tag k="name" v="West"/>"#, r#"<tag k="name" v="West"/>"#, (5, vec![1])),
            (
                r#"lat="0.0001" lon="0.0018"><tag k="public_transport" v="platform"/>"#,
                r#"lat="0.01" lon="0.0018"><tag k="public_transport" v="platform"/>"#,
                (32, vec![1]),
            ),
            (r#"k="to" v="West""#, r#"k="to" v="Noord""#, (21, vec![1])),
            (r#"k="to" v="West""#, r#"k="fixme:relation" v="order members""#, (18, vec![])),
        ] {
            // Without its last stop the route ends at another.
            let all = found(&[(from, to)])?;
            assert_eq!(all.first(), Some(&expected), "{to}");
            assert!(all.len() == 1 || to.contains("platfrom"), "{to}: {all:?}");
        }
        // Clean ones that are close to each.
        for (from, to) in [
            (WAY2, r#"<nd ref="3"/><tag k="highway" v="footway"/><tag k="bus" v="yes"/>"#),
            (WAY2, r#"<nd ref="3"/><tag k="highway" v="primary"/><tag k="oneway" v="yes"/>"#),
            (WAY2, r#"<nd ref="3"/><tag k="highway" v="service"/><tag k="access" v="private"/>"#),
            (r#"k="to" v="West""#, r#"k="to" v="west station""#),
            (r#"ref="5" role="platform""#, r#"ref="5" role="platform_exit_only""#),
        ] {
            assert_eq!(found(&[(from, to)])?, [], "{to}");
        }
        Ok(())
    }

    #[test]
    fn a_stop_position_belongs_on_a_road() -> Result<(), String> {
        let stop = |lat: &str| {
            [
                (
                    r#"<node id="5" lat="0.0001" lon="0.0018"><tag k="public_transport" v="platform"/>"#.to_owned(),
                    format!(r#"<node id="5" lat="{lat}" lon="0.0018"><tag k="public_transport" v="stop_position"/>"#),
                ),
                (r#"ref="5" role="platform""#.to_owned(), r#"ref="5" role="stop""#.to_owned()),
            ]
        };
        let change = stop("0");
        let change: Vec<_> = change.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(found(&change)?, [(8, vec![1])]);
        let mut on = change.clone();
        on.push((r#"<nd ref="2"/><nd ref="3"/>"#, r#"<nd ref="2"/><nd ref="5"/><nd ref="3"/>"#));
        assert_eq!(found(&on)?, []);
        Ok(())
    }

    #[test]
    fn a_platform_on_the_road_is_made_a_stop_position_once_and_undone() -> Result<(), String> {
        let doc = town(&[(r#"<nd ref="2"/><nd ref="3"/>"#, r#"<nd ref="2"/><nd ref="5"/><nd ref="3"/>"#)])?;
        let before = xml::write(&doc).map_err(|e| e.to_string())?;
        let report = check(&doc.snapshot, None, QUIET, &|| true).ok_or("stopped")?;
        assert_eq!(report.findings.iter().map(|f| f.test).collect::<Vec<_>>(), [9]);
        let fix = report.findings[0].fix.clone().ok_or("no fix")?;
        let mut editor = Editor::new(doc)?;
        let edits = fix.edits(&editor.document().snapshot)?;
        editor.apply(edits)?;
        assert_eq!(check(&editor.document().snapshot, None, QUIET, &|| true).ok_or("stopped")?.findings, []);
        assert!(fix.edits(&editor.document().snapshot).is_err(), "the role changed, so it was checked before");
        assert!(editor.undo());
        assert_eq!(xml::write(editor.document()).map_err(|e| e.to_string())?, before);
        assert!(fix.edits(&editor.document().snapshot).is_ok());
        Ok(())
    }

    #[test]
    fn routes_left_out_are_named() -> Result<(), String> {
        let doc = town(&[(r#"<nd ref="2"/><nd ref="3"/>"#, r#"<nd ref="2"/><nd ref="99"/>"#)])?;
        let report = check(&doc.snapshot, None, QUIET, &|| true).ok_or("stopped")?;
        assert_eq!((report.checked, report.without(LeftOut::Incomplete), &report.findings[..]), (0, &[7][..], &[][..]));
        let doc = town(&[(r#"k="public_transport:version" v="2""#, r#"k="public_transport:version" v="1""#)])?;
        assert_eq!(check(&doc.snapshot, None, QUIET, &|| true).ok_or("stopped")?.without(LeftOut::OtherVersion), [7]);
        let demand = town(&[(r#"k="public_transport:version" v="2""#, r#"k="bus" v="on_demand""#)])?;
        assert_eq!(
            check(&demand.snapshot, None, QUIET, &|| true),
            Some(Report { left_out: BTreeMap::from([(LeftOut::OnDemand, vec![7])]), ..Report::default() })
        );
        assert_eq!(check(&doc.snapshot, Some(&BTreeSet::from([8])), QUIET, &|| true), Some(Report::default()));
        assert_eq!(check(&doc.snapshot, None, QUIET, &|| false), None);
        for (kind, unsupported) in [("ferry", vec![7]), ("aerialway", vec![7]), ("power", vec![])] {
            let doc = town(&[(r#"k="route" v="bus""#, &format!(r#"k="route" v="{kind}""#))])?;
            let report = check(&doc.snapshot, None, QUIET, &|| true).ok_or("stopped")?;
            assert_eq!(report.without(LeftOut::Unsupported), unsupported, "{kind}");
            assert_eq!((report.checked, report.left_out.len()), (0, unsupported.len()), "{kind}");
        }
        Ok(())
    }
}
