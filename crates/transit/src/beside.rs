//! The members of a route in two columns: its ways as they are listed, and each stop beside the way
//! it is at. See doc/PTCHECKS.md.
//!
//! Ported by its author from PT Assistant's `StopsBesideWays`, `WaysAtStops` and
//! `UnplacedStopWays`; see doc/PT-ORIGIN.md.
use crate::check::{Fix, Route, complete, is_platform, sources, stop_tags, tag};
use crate::order::{ground, in_order};
use crate::travel::{Drive, Way};
use rustgis_data::osm::model::{Element, Member, NodeId, ObjectId, Snapshot};
use rustgis_data::osm::pt::{Direction, Mode, Place, RouteError, roads_near};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// How far from a stop its way may be when nothing else tells which it is.
const METRES: f64 = 30.;
/// A second way no more than this much further away makes the first a guess.
const ALIKE: f64 = 5.;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    None,
    /// No way of the route passes the stop.
    NoWay,
    /// The stop or some of the ways aren't loaded, so its way isn't known.
    NotLoaded,
    /// The route passes it before or after others that are listed the other way round.
    OutOfOrder,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Row {
    /// Positions in the member list.
    pub way: Option<usize>,
    pub stop: Option<usize>,
    /// The first row of the way. The next ones are for more stops at it.
    pub first: bool,
    pub problem: Problem,
}

#[derive(Debug, Default, PartialEq)]
pub struct Beside {
    pub rows: Vec<Row>,
    /// Which visit a member is, from zero. A stop position and its platform share one.
    pub visits: BTreeMap<usize, usize>,
    /// The ways, by position in the member list, after which there is a gap.
    pub gaps: Vec<usize>,
    /// Everything is loaded, so that every gap is known.
    pub complete: bool,
    /// The ways from the first stop to the last, or from or to the end of the list when that stop has
    /// no way. `None` when neither has one.
    pub served: Option<Range<usize>>,
    /// Ways that are in the route more than once.
    pub repeated: BTreeSet<usize>,
    stops: BTreeSet<usize>,
    count: usize,
}

/// The ways found for the stops that have none.
#[derive(Clone, Debug, PartialEq)]
pub struct Added {
    /// `None` when there is nothing to add.
    pub fix: Option<Fix>,
    pub ways: Vec<i64>,
    /// How many of them are a guess, as there is another way as near.
    pub guesses: usize,
    /// Stops without a suitable way near them, by visit.
    pub without: Vec<usize>,
    /// How many other routes at the stops are too large to look at.
    pub unread: usize,
}

pub(crate) fn read(data: &Snapshot, id: i64) -> Result<Route<'_>, RouteError> {
    let object = data.live(ObjectId::Relation(id)).ok_or(RouteError::Missing)?;
    let Element::Relation { members, .. } = &object.element else { return Err(RouteError::NotRoute) };
    let mode = tag(object, "route").and_then(Mode::of_route).filter(|m| m.public_transport()).ok_or(RouteError::NotRoute)?;
    Route::read(data, id, object, members, mode)
}

/// Why a route can't be laid out or worked on, to be translated.
pub fn refusal(why: RouteError) -> &'static str {
    match why {
        RouteError::TooLarge => "This route has its stops and ways too many times to look at them beside each other",
        _ => "Choose a public transport route",
    }
}

/// How far through the way a spot is, 0 where the route enters it.
pub(crate) fn through(way: &Way<'_>, drive: Option<Drive>, place: &Place) -> f64 {
    let last = way.nodes.len().saturating_sub(1).max(1) as f64;
    let at = place.spot.index as f64 + place.spot.t;
    let Some(drive) = drive else { return at / last };
    let enter = drive.enter as f64;
    let on = if drive.direction == Direction::Forward { at - enter } else { enter - at };
    // Round a closed way past its first node.
    (if on < 0. { on + last } else { on }) / last
}

/// Lays out a public transport route. Refused for any other object, and for one that is too large.
pub fn beside(data: &Snapshot, route: i64) -> Result<Beside, RouteError> {
    read(data, route).map(|r| r.beside_ways())
}

/// Finds ways for the stops without one: those of `selected`, by member, or all when none of them is.
/// It reads the other routes at these stops, and asks `go` before each whether to carry on. `None`
/// when it said no, and for a route that [`beside`] refuses.
pub fn add_ways(data: &Snapshot, route: i64, selected: &BTreeSet<usize>, go: &dyn Fn() -> bool) -> Option<Added> {
    read(data, route).ok()?.ways_to_add(selected, go)
}

pub use crate::missing::Missing;

/// Finds the stops the route passes within `reach` metres and doesn't have. It asks `go` before each
/// stop whether to carry on. Refused for a route that isn't wholly loaded, as the place and the side of
/// a stop follow from the others.
pub fn missing_stops(data: &Snapshot, route: i64, reach: f64, go: &dyn Fn() -> bool) -> Result<Missing, String> {
    crate::line::route(data, route)?;
    read(data, route).map_err(refusal)?.missing(reach, go).ok_or_else(|| "Cancelled".into())
}

/// Reverses the chosen members, or all when fewer than two are chosen: the ways and the stops each
/// among themselves.
pub fn reverse(data: &Snapshot, route: i64, chosen: &BTreeSet<usize>) -> Option<Fix> {
    let route = read(data, route).ok()?;
    let members = route.beside_ways().reversed(route.members, chosen);
    (members != route.members).then(|| route.members_fix("Reverses the ways and the stops", members, false)).flatten()
}

/// Sorts the ways so that fewer gaps are left: all, or those after the member `below`. The stops stay.
/// `None` when that doesn't help.
pub fn sort_ways(data: &Snapshot, route: i64, below: Option<usize>) -> Option<Fix> {
    read(data, route).ok()?.sort_ways(below)
}

/// Puts the stops in the order in which the route passes them. `None` when they are, or when it isn't known.
pub fn sort_stops(data: &Snapshot, route: i64) -> Option<Fix> {
    read(data, route).ok()?.sort_stops()
}

/// Where new members go in their own column.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Put {
    Start,
    /// Before the first chosen member.
    Before,
    /// After the last chosen member.
    After,
    End,
}

/// Adds objects to the route, the ways among the ways and the stops among the stops, with the rows
/// they get. `None` when none of them can be a member.
pub fn insert(data: &Snapshot, route: i64, objects: &[ObjectId], put: Put, chosen: &BTreeSet<usize>) -> Option<(Fix, BTreeSet<usize>)> {
    let route = read(data, route).ok()?;
    let found = route.beside_ways();
    let (mut ways, mut stops) = (vec![], vec![]);
    for object in objects.iter().filter(|id| **id != route.object.id()).filter_map(|id| data.live(*id)) {
        let (platform, node) = (is_platform(object), matches!(object.id(), ObjectId::Node(_)));
        // `public_transport` says which it is, as in the checks. A pole without it is where people wait.
        let role = match () {
            () if node && tag(object, "public_transport") == Some("stop_position") => "stop",
            () if platform || node && tag(object, "highway") == Some("bus_stop") => "platform",
            () if node && stop_tags(object) => "stop",
            () => "",
        };
        let member = Member { target: object.id(), role: Some(role.into()) };
        if platform || node { &mut stops } else { &mut ways }.push(member);
    }
    if ways.is_empty() && stops.is_empty() {
        return None;
    }
    let (way_at, stop_at) = (found.insert_at(false, put, chosen), found.insert_at(true, put, chosen));
    let (way_row, stop_row) =
        (way_at + if stop_at <= way_at { stops.len() } else { 0 }, stop_at + if stop_at > way_at { ways.len() } else { 0 });
    let rows = (way_row..way_row + ways.len()).chain(stop_row..stop_row + stops.len()).collect();
    let mut members = route.members.to_vec();
    members.splice(way_at..way_at, ways);
    members.splice(stop_row..stop_row, stops);
    Some((route.members_fix("Adds members to the route", members, false)?, rows))
}

impl Route<'_> {
    /// For each visit, where in the ways it is: which one, and how far through it. A stop on two ways
    /// is at the one that keeps the stops in order.
    pub(crate) fn spots(&self) -> Vec<Option<(usize, f64)>> {
        self.spots_while(&|| true).unwrap_or_default()
    }

    /// [`Self::spots`], asking `go` at each visit whether to carry on; `None` when it said no.
    pub(crate) fn spots_while(&self, go: &dyn Fn() -> bool) -> Option<Vec<Option<(usize, f64)>>> {
        let ways = &self.travel.ways;
        let all: Vec<Vec<f64>> = (self.places.iter().enumerate())
            .map(|(visit, placed)| {
                if !go() {
                    return None;
                }
                // A road across the block isn't the stop's, as in test 10.
                if !self.served(visit) {
                    return Some(vec![]);
                }
                let mut found: Vec<f64> = (placed.places.iter())
                    .filter_map(|p| {
                        let at = ways.iter().position(|w| Some(w.slot) == p.slot)?;
                        let part = through(ways.get(at)?, self.travel.drives.get(at).copied().flatten(), p);
                        // Below 1, or the end of a way would be the start of the next.
                        Some(at as f64 + part.clamp(0., 0.999))
                    })
                    .collect();
                found.sort_by(f64::total_cmp);
                Some(found)
            })
            .collect::<Option<_>>()?;
        let kept = crate::order::in_order_while(&all, 0., go)?;
        let mut before = 0.;
        let spots = (kept.into_iter().zip(&all))
            .map(|(kept, all)| {
                let near = |a: &&f64, b: &&f64| (**a - before).abs().total_cmp(&(**b - before).abs());
                let at = kept.or_else(|| all.iter().min_by(near).copied())?;
                before = at;
                Some((at.floor() as usize, at.fract()))
            })
            .collect();
        Some(spots)
    }

    fn beside_ways(&self) -> Beside {
        let ways = &self.travel.ways;
        let slot = |at: usize| ways.get(at).map(|w| w.slot);
        let mut result = Beside { complete: complete(self.data, self.members), count: self.members.len(), ..Beside::default() };
        for (v, visit) in self.stops.visits.iter().enumerate() {
            result.visits.extend(sources(visit).iter().map(|(slot, _)| (*slot, v)));
        }
        // A node that isn't known as a stop goes with the stops too.
        let nodes = self.members.iter().enumerate().filter(|(_, m)| matches!(m.target, ObjectId::Node(_)));
        result.stops = nodes.map(|(slot, _)| slot).chain(result.visits.keys().copied()).collect();

        let spots = self.spots();
        // Which way a stop is at when its place in the order is wrong is still known.
        let late: BTreeSet<usize> = (self.passes(&self.travel, &self.near))
            .map(|passes| {
                let kept = in_order(&passes, crate::order::SLACK);
                kept.iter().zip(&passes).enumerate().filter(|(_, (k, p))| k.is_none() && !p.is_empty()).map(|(v, _)| v).collect()
            })
            .unwrap_or_default();

        let mut at_way: BTreeMap<usize, Vec<(f64, usize)>> = BTreeMap::new();
        // A stop without a way comes after the one it is listed after.
        let mut after: BTreeMap<Option<usize>, Vec<usize>> = BTreeMap::new();
        let mut previous = None;
        for &stop in &result.stops {
            let spot = result.visits.get(&stop).and_then(|v| spots.get(*v).copied().flatten());
            match spot.and_then(|(at, part)| Some((slot(at)?, part))) {
                Some((way, part)) => {
                    at_way.entry(way).or_default().push((part, stop));
                    previous = Some(stop);
                }
                None => after.entry(previous).or_default().push(stop),
            }
        }
        let unknown = !result.complete;
        let mut rows = vec![];
        let without = |stops: Option<Vec<usize>>, rows: &mut Vec<Row>| {
            let problem = if unknown { Problem::NotLoaded } else { Problem::NoWay };
            rows.extend(stops.into_iter().flatten().map(|stop| Row { way: None, stop: Some(stop), first: false, problem }));
        };
        without(after.remove(&None), &mut rows);
        // Those after the last stop with a way go below the ways, where theirs are to be added.
        let at_end = after.remove(&previous);
        for way in (0..self.members.len()).filter(|slot| !result.stops.contains(slot)) {
            let Some(stops) = at_way.get_mut(&way) else {
                rows.push(Row { way: Some(way), stop: None, first: true, problem: Problem::None });
                continue;
            };
            stops.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            for (n, (_, stop)) in stops.iter().enumerate() {
                let wrong = result.visits.get(stop).is_some_and(|v| late.contains(v));
                let problem = if wrong { Problem::OutOfOrder } else { Problem::None };
                rows.push(Row { way: Some(way), stop: Some(*stop), first: n == 0, problem });
                without(after.remove(&Some(*stop)), &mut rows);
            }
        }
        without(at_end, &mut rows);
        result.rows = rows;

        // Where a way between them isn't loaded nothing is known about a gap.
        let loaded = |a: usize, b: usize| {
            !(a + 1..b).any(
                |slot| matches!(self.members.get(slot), Some(m) if matches!(m.target, ObjectId::Way(_)) && !result.stops.contains(&slot)),
            )
        };
        result.gaps = (self.travel.gaps.iter())
            .filter_map(|&at| Some((slot(at.checked_sub(1)?)?, slot(at)?)))
            .filter(|(a, b)| loaded(*a, *b))
            .map(|(a, _)| a)
            .collect();

        let mut seen: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
        for way in ways {
            seen.entry(way.id).or_default().push(way.slot);
        }
        result.repeated = seen.values().filter(|slots| slots.len() > 1).flatten().copied().collect();
        if spots.len() > 1
            && let (Some(first), Some(last)) = (spots.first(), spots.last())
            && (first.is_some() || last.is_some())
            // Of all stops with a way, as either end can be without.
            && spots.iter().flatten().next().map(|s| s.0) <= spots.iter().flatten().next_back().map(|s| s.0)
        {
            // A loop at the end can pass the stop twice: all of it belongs to the route.
            let passes = |spot: &Option<(usize, f64)>| spot.and_then(|(at, _)| ways.get(at)).and_then(|w| seen.get(&w.id));
            let start = passes(first).and_then(|s| s.first()).copied().unwrap_or(0);
            let end = passes(last).and_then(|s| s.last()).map_or(result.count, |slot| slot + 1);
            result.served = Some(start..end);
        }
        result
    }

    /// The way of a stop that isn't in the route, and whether that is a guess.
    fn way_near(&self, visit: usize, others: &BTreeMap<i64, Other<'_>>) -> Option<(i64, bool)> {
        let stop = self.stops.visits.get(visit)?;
        let target = ground(stop.evidence);
        let mut near = roads_near(self.data, target, self.mode, METRES);
        near.retain(|p| p.metres <= METRES);
        // The ways its own stop position is on; at a junction the nearest of the platform.
        let own = self.places.get(visit).map(|p| p.elsewhere.as_slice()).unwrap_or_default();
        if let [only] = own {
            return Some((*only, false));
        }
        if !own.is_empty() {
            // Each of the other routes here has one or two of them; the one most have is no guess.
            let here = self.others_at(&sources(stop));
            let count =
                |way: i64| here.iter().filter_map(|id| others.get(id)).filter(|(o, _)| o.travel.ways.iter().any(|w| w.id == way)).count();
            let most = own.iter().map(|way| count(*way)).max().unwrap_or(0);
            let mut best = own.iter().filter(|way| most > 0 && count(**way) == most);
            if let (Some(way), None) = (best.next(), best.next()) {
                return Some((*way, false));
            }
            let best = near.iter().find(|p| own.contains(&p.way)).map(|p| p.way).or(own.first().copied())?;
            return Some((best, true));
        }
        // What most routes that stop here use.
        let mut used: BTreeMap<i64, usize> = BTreeMap::new();
        for (other, spots) in self.others_at(&sources(stop)).iter().filter_map(|id| others.get(id)) {
            let here = other.stops.visits.iter().position(|v| sources(v).iter().any(|s| sources(stop).iter().any(|t| s.1 == t.1)));
            let spot = here.and_then(|v| spots.get(v).copied().flatten());
            if let Some(way) = spot.and_then(|(at, _)| other.travel.ways.get(at)) {
                *used.entry(way.id).or_default() += 1;
            }
        }
        let most = used.values().max().copied().unwrap_or(0);
        let mut most_used = used.iter().filter(|(_, n)| **n == most).map(|(id, _)| *id);
        if let Some(way) = most_used.next() {
            return Some((way, most_used.next().is_some()));
        }
        let first = near.first()?;
        Some((first.way, near.get(1).is_some_and(|p| p.metres <= first.metres + ALIKE)))
    }

    /// Other routes that have one of these objects as a member.
    fn others_at(&self, sources: &[(usize, ObjectId)]) -> BTreeSet<i64> {
        let parents = sources.iter().flat_map(|(_, target)| self.data.parents(*target));
        parents.filter_map(|p| if let ObjectId::Relation(id) = p.parent { Some(id) } else { None }).filter(|id| *id != self.id).collect()
    }

    fn ways_to_add(&self, selected: &BTreeSet<usize>, go: &dyn Fn() -> bool) -> Option<Added> {
        let spots = self.spots();
        let without_way: Vec<usize> = (0..self.stops.visits.len()).filter(|v| spots.get(*v).copied().flatten().is_none()).collect();
        let chosen = |v: &usize| self.stops.visits.get(*v).is_some_and(|s| sources(s).iter().any(|(slot, _)| selected.contains(slot)));
        let own: Vec<usize> = without_way.iter().copied().filter(chosen).collect();
        let wanted = if own.is_empty() { without_way } else { own };

        // Each of the other routes once, as most stop at several of these.
        let at: Vec<(usize, ObjectId)> = wanted.iter().filter_map(|v| self.stops.visits.get(*v)).flat_map(sources).collect();
        let mut others: BTreeMap<i64, Other<'_>> = BTreeMap::new();
        let mut unread = 0;
        for id in self.others_at(&at) {
            if !go() {
                return None;
            }
            match read(self.data, id) {
                Ok(other) if other.mode == self.mode => {
                    let spots = other.spots();
                    others.insert(id, (other, spots));
                }
                Err(RouteError::TooLarge) => unread += 1,
                _ => {}
            }
        }
        let mut added = Added { fix: None, ways: vec![], guesses: 0, without: vec![], unread };
        let (mut before, mut after) = (BTreeMap::<usize, Vec<i64>>::new(), BTreeMap::<usize, Vec<i64>>::new());
        let mut at_end = vec![];
        for visit in wanted {
            let Some((way, guess)) = self.way_near(visit, &others) else {
                added.without.push(visit);
                continue;
            };
            // Two stops at one way, or a way the route has elsewhere: adding it again wouldn't help.
            if added.ways.contains(&way) || self.travel.ways.iter().any(|w| w.id == way) {
                continue;
            }
            added.ways.push(way);
            added.guesses += usize::from(guess);
            match self.slot_for(visit, way, &spots) {
                Slot::Before(at) => before.entry(at).or_default().push(way),
                Slot::After(at) => after.entry(at).or_default().push(way),
                Slot::End => at_end.push(way),
            }
        }
        if added.ways.is_empty() {
            return Some(added);
        }
        let member = |way: &i64| Member { target: ObjectId::Way(*way), role: Some(String::new()) };
        let last = self.travel.ways.last().map(|w| w.slot);
        let mut members = vec![];
        for (slot, own) in self.members.iter().enumerate() {
            members.extend(before.get(&slot).into_iter().flatten().map(member));
            members.push(own.clone());
            members.extend(after.get(&slot).into_iter().flatten().map(member));
            if Some(slot) == last {
                members.extend(at_end.iter().map(member));
            }
        }
        if last.is_none() {
            members.extend(at_end.iter().map(member));
        }
        added.fix = self.members_fix("Adds the ways next to the stops", members, false);
        Some(added)
    }

    /// Where the way found for a stop goes: beside a way it touches between the stops before and after,
    /// else where the stop is in the order of the stops.
    fn slot_for(&self, visit: usize, way: i64, spots: &[Option<(usize, f64)>]) -> Slot {
        let ways = &self.travel.ways;
        let at = |v: usize| spots.get(v).copied().flatten().map(|s| s.0);
        let previous = (0..visit).rev().find_map(at);
        let next = (visit + 1..spots.len()).find_map(at);
        let (from, to) = (previous.unwrap_or(0), next.unwrap_or(ways.len().saturating_sub(1)));
        let nodes: BTreeSet<NodeId> = match self.data.live(ObjectId::Way(way)).map(|o| &o.element) {
            Some(Element::Way { nodes, .. }) => nodes.iter().copied().collect(),
            _ => BTreeSet::new(),
        };
        for (k, own) in ways.iter().enumerate().take(to + 1).skip(from) {
            let touched: Vec<usize> = own.nodes.iter().enumerate().filter(|(_, n)| nodes.contains(n)).map(|(i, _)| i).collect();
            if touched.is_empty() {
                continue;
            }
            let ahead = match self.travel.drives.get(k).copied().flatten() {
                Some(drive) => touched.iter().all(|i| *i == drive.enter),
                // Without a direction the order of the stops tells: before the way of the next one.
                None => previous.is_none() || next == Some(k) && previous != next,
            };
            return if ahead { Slot::Before(own.slot) } else { Slot::After(own.slot) };
        }
        let slot = |at: usize| ways.get(at).map(|w| w.slot);
        match (previous, next) {
            (_, None) => Slot::End,
            (None, Some(_)) => slot(0).map_or(Slot::End, Slot::Before),
            // Into the first gap there, else after the way nearest the stop.
            (Some(_), Some(_)) => {
                let gap = self.travel.gaps.iter().find(|g| **g > from && **g <= to).and_then(|g| g.checked_sub(1));
                let nearest = || {
                    let target = self.stops.visits.get(visit).map(|v| ground(v.evidence))?;
                    let near = roads_near(self.data, target, self.mode, 500.);
                    near.iter()
                        .find_map(|p| ways.iter().enumerate().take(to.max(from + 1)).skip(from).find(|(_, w)| w.id == p.way))
                        .map(|(k, _)| k)
                };
                slot(gap.or_else(nearest).unwrap_or(from)).map_or(Slot::End, Slot::After)
            }
        }
    }
}

/// Another route, with where its stops are.
type Other<'a> = (Route<'a>, Vec<Option<(usize, f64)>>);

enum Slot {
    Before(usize),
    After(usize),
    End,
}

impl Beside {
    pub fn is_stop(&self, slot: usize) -> bool {
        self.stops.contains(&slot)
    }

    /// Whether the way is before the first or after the last stop.
    pub fn beyond(&self, way: usize) -> bool {
        self.served.as_ref().is_some_and(|served| !served.contains(&way)) && !self.is_stop(way)
    }

    /// Connected from the first way to the last, with each stop at one of them, in order, and none beyond.
    pub fn whole(&self) -> bool {
        let ways = |r: &Row| r.way.is_some();
        self.complete
            && self.gaps.is_empty()
            && self.rows.iter().any(ways)
            && self.rows.iter().any(|r| r.stop.is_some())
            && self.rows.iter().all(|r| r.problem == Problem::None && !r.way.is_some_and(|w| self.beyond(w)))
    }

    pub fn without_way(&self) -> bool {
        self.rows.iter().any(|r| r.problem == Problem::NoWay)
    }

    /// The first or the last stop: a stop position together with its platform. Empty without stops.
    pub fn end_stop(&self, last: bool) -> BTreeSet<usize> {
        let Some(&end) = (if last { self.stops.last() } else { self.stops.first() }) else { return BTreeSet::new() };
        let Some(visit) = self.visits.get(&end) else { return BTreeSet::from([end]) };
        self.visits.iter().filter(|(_, v)| *v == visit).map(|(slot, _)| *slot).collect()
    }

    /// Whether the ways don't end where the stops do: no way gets to the first or the last stop, or
    /// there are ways beyond it.
    pub fn end_wrong(&self, last: bool) -> bool {
        let stop = self.end_stop(last);
        let past = |way: usize| self.served.as_ref().is_some_and(|s| if last { way >= s.end } else { way < s.start });
        (self.rows.iter()).any(|r| r.problem == Problem::NoWay && r.stop.is_some_and(|s| stop.contains(&s)) || r.way.is_some_and(past))
    }

    /// The way before the next or the previous gap, seen from the chosen members.
    pub fn next_gap(&self, chosen: &BTreeSet<usize>, forward: bool) -> Option<usize> {
        let member = if forward { chosen.last() } else { chosen.first() };
        let Some(&member) = member else { return if forward { self.gaps.first() } else { self.gaps.last() }.copied() };
        if !self.is_stop(member) {
            return if forward { self.gaps.iter().find(|g| **g > member) } else { self.gaps.iter().rev().find(|g| **g < member) }.copied();
        }
        // The gap after the way of a stop is still to come.
        let row = self.rows.iter().position(|r| r.stop == Some(member)).unwrap_or(0);
        let way = self.rows.iter().take(row + 1).rev().find_map(|r| r.way);
        let Some(way) = way else { return if forward { self.gaps.first().copied() } else { None } };
        if forward { self.gaps.iter().find(|g| **g >= way) } else { self.gaps.iter().rev().find(|g| **g < way) }.copied()
    }

    /// Where members go in the column of the stops or of the ways. When only members of the other
    /// column are chosen, it is beside those.
    fn insert_at(&self, stops: bool, put: Put, chosen: &BTreeSet<usize>) -> usize {
        let own = || (0..self.count).filter(|slot| self.is_stop(*slot) == stops);
        // Stops are listed before the ways.
        let start = || own().next().unwrap_or(if stops { 0 } else { self.count });
        let end = || own().next_back().map_or(if stops { 0 } else { self.count }, |slot| slot + 1);
        let before = match put {
            Put::Start => return start(),
            Put::End => return end(),
            Put::Before => true,
            Put::After => false,
        };
        let mut picked = own().filter(|slot| chosen.contains(slot));
        if let Some(slot) = if before { picked.next() } else { picked.next_back() } {
            return if before { slot } else { slot + 1 };
        }
        let column = |row: &Row| if stops { row.stop } else { row.way };
        let other = |row: &Row| if stops { row.way } else { row.stop }.is_some_and(|slot| chosen.contains(&slot));
        let rows = if before {
            self.rows.iter().position(other).and_then(|first| self.rows.get(first..))
        } else {
            self.rows.iter().rposition(other).and_then(|last| self.rows.get(..=last))
        };
        // Nothing on that side: at the other end of the column.
        let mut slots = rows.unwrap_or(&self.rows).iter().filter_map(column);
        if before { slots.min().unwrap_or_else(end) } else { slots.by_ref().max().map_or_else(start, |slot| slot + 1) }
    }

    /// Whether the chosen members can move by one place and stay among those of their column.
    pub fn can_move(&self, chosen: &BTreeSet<usize>, up: bool) -> bool {
        let stays = |from: &usize| {
            let to = if up { from.checked_sub(1) } else { Some(from + 1).filter(|to| *to < self.count) };
            to.is_some_and(|to| chosen.contains(&to) || self.is_stop(to) == self.is_stop(*from))
        };
        !chosen.is_empty() && chosen.iter().all(stays)
    }

    fn reversed(&self, members: &[Member], chosen: &BTreeSet<usize>) -> Vec<Member> {
        let mut result = members.to_vec();
        for stops in [false, true] {
            let slots: Vec<usize> =
                (0..members.len()).filter(|s| self.is_stop(*s) == stops && (chosen.len() < 2 || chosen.contains(s))).collect();
            for (to, from) in slots.iter().zip(slots.iter().rev()) {
                if let (Some(to), Some(from)) = (result.get_mut(*to), members.get(*from)) {
                    *to = from.clone();
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::check::{LeftOut, Options, check};
    use rustgis_data::osm::xml;
    use rustgis_osm_editor::edit::Editor;

    /// Ways 1 to 5 east along one street, nodes 1 to 6 some 111 m apart, platforms 11 to 15 beside
    /// the middle of each, 16 far from any road, and route 9 over `members`: a number of two figures
    /// is a platform, `s3` node 3 as a stop, and the others are ways.
    fn street(members: &str, more: &str) -> Result<xml::Document, String> {
        let mut text =
            String::from("<osm version='0.6'><node id='16' lat='0.01' lon='0.0035'><tag k='public_transport' v='platform'/></node>");
        for n in 1..=6 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        for n in 1..=5 {
            text += &format!("<node id='1{n}' lat='0.0001' lon='0.00{n}5'><tag k='public_transport' v='platform'/></node>");
            text += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/></way>", n + 1);
        }
        text += &format!("{}{more}</osm>", relation(9, members));
        xml::read(text.as_bytes()).map_err(|e| e.to_string())
    }

    fn relation(id: i64, members: &str) -> String {
        let members: String = (members.split_whitespace())
            .map(|m| match (m.strip_prefix('s'), m.len()) {
                (Some(n), _) => format!("<member type='node' ref='{n}' role='stop'/>"),
                (_, 2) if m != "99" => format!("<member type='node' ref='{m}' role='platform'/>"),
                _ => format!("<member type='way' ref='{m}' role=''/>"),
            })
            .collect();
        format!(
            "<relation id='{id}'>{members}<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/></relation>"
        )
    }

    fn names(members: &[Member]) -> Vec<String> {
        members.iter().map(|m| xml::identity(m.target).1.to_string()).collect()
    }

    fn members(data: &Snapshot) -> Vec<Member> {
        match data.get(ObjectId::Relation(9)).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => members.clone(),
            _ => vec![],
        }
    }

    /// The rows as `way:stop`, with `!` for a stop without a way, `?` for one that isn't known and `~`
    /// for one out of order.
    fn rows(doc: &xml::Document) -> Result<(String, Beside), String> {
        let found = beside(&doc.snapshot, 9).map_err(refusal)?;
        let names = names(&members(&doc.snapshot));
        let name = |slot: Option<usize>| slot.and_then(|s| names.get(s)).cloned().unwrap_or_default();
        let row = |r: &Row| {
            let way = if r.first || r.way.is_none() { name(r.way) } else { "\"".into() };
            let sign = match r.problem {
                Problem::None => "",
                Problem::NoWay => "!",
                Problem::NotLoaded => "?",
                Problem::OutOfOrder => "~",
            };
            format!("{way}:{}{sign}", name(r.stop))
        };
        Ok((found.rows.iter().map(row).collect::<Vec<_>>().join(" "), found))
    }

    fn after(doc: xml::Document, fix: Option<Fix>) -> Result<String, String> {
        let mut editor = Editor::new(doc)?;
        editor.apply(fix.ok_or("nothing to do")?.edits(&editor.document().snapshot)?)?;
        Ok(names(&members(&editor.document().snapshot)).join(" "))
    }

    #[test]
    fn each_stop_is_beside_its_way() -> Result<(), String> {
        let (text, found) = rows(&street("11 13 15 1 2 3 4 5", "")?)?;
        assert_eq!(text, "1:11 2: 3:13 4: 5:15");
        assert!(found.whole() && !found.without_way() && found.gaps.is_empty());
        // A gap, a way before the first stop, and one twice in the route.
        let (text, found) = rows(&street("12 15 1 2 4 5", "")?)?;
        assert_eq!(text, "1: 2:12 4: 5:15");
        assert_eq!((found.gaps.as_slice(), found.beyond(2), found.beyond(3), found.beyond(0)), ([3].as_slice(), true, false, false));
        assert!(!found.whole());
        let (_, found) = rows(&street("11 15 1 2 2 3 4 5", "")?)?;
        assert_eq!(found.repeated, BTreeSet::from([3, 4]));
        // Two stops at one way, and a stop position with its platform.
        let more = "<relation id='30'><member type='node' ref='3' role='stop'/><member type='node' ref='12' role='platform'/><tag k='type' v='public_transport'/><tag k='public_transport' v='stop_area'/></relation>";
        let (text, found) = rows(&street("s3 12 15 1 2 3 4 5", more)?)?;
        assert_eq!(text, "1: 2:3 \":12 3: 4: 5:15");
        assert_eq!(found.visits, BTreeMap::from([(0, 0), (1, 0), (2, 1)]));
        Ok(())
    }

    #[test]
    fn what_is_wrong_with_a_stop_is_told() -> Result<(), String> {
        // Without a way it comes after the stop it is listed after.
        let (text, found) = rows(&street("11 16 13 15 1 2 3 4 5", "")?)?;
        assert_eq!(text, "1:11 :16! 2: 3:13 4: 5:15");
        assert!(found.without_way() && !found.whole());
        assert_eq!(rows(&street("16 11 15 1 2 3 4 5", "")?)?.0, ":16! 1:11 2: 3: 4: 5:15");
        let (text, _) = rows(&street("11 14 13 15 1 2 3 4 5", "")?)?;
        assert!(text.contains('~'), "{text}");
        // With a way that isn't loaded neither the stop nor the gap is certain.
        let (text, found) = rows(&street("11 16 15 1 2 99 4 5", "")?)?;
        assert_eq!(text, "1:11 :16? 2: 99: 4: 5:15");
        assert!(found.gaps.is_empty() && !found.complete && !found.whole());
        assert_eq!(beside(&street("11 1", "")?.snapshot, 8), Err(RouteError::Missing));
        Ok(())
    }

    /// A small file with a route that would take a lot of memory and time, on its own and beside another.
    #[test]
    fn a_route_that_is_too_large_is_told() -> Result<(), String> {
        // Stop 7 is only on way 6, a few metres past way 1: its own place is one, but it is passed on both.
        let turn = "<node id='7' lat='0' lon='0.0021'/><node id='8' lat='0.001' lon='0.0021'/>
            <way id='6'><nd ref='2'/><nd ref='7'/><nd ref='8'/><tag k='highway' v='primary'/></way>";
        let times = |n: usize| [["s7"].repeat(n), ["1"].repeat(n), vec!["6"]].concat().join(" ");
        assert!(beside(&street(&times(100), turn)?.snapshot, 9).is_ok());
        let doc = street(&times(150), turn)?;
        assert_eq!(beside(&doc.snapshot, 9), Err(RouteError::TooLarge));
        assert!(missing_stops(&doc.snapshot, 9, 30., &|| true).is_err_and(|e| e.contains("too many times")));
        let seen =
            |doc: &xml::Document, id| check(&doc.snapshot, Some(&BTreeSet::from([id])), Options::default(), &|| true).ok_or("stopped");
        let report = seen(&doc, 9)?;
        assert_eq!((report.checked, report.without(LeftOut::TooLarge), &report.findings[..]), (0, &[9][..], &[][..]));
        // Route 9 lacks two ways, and 10 could tell which.
        let large = relation(9, &["11 15 1 2 3 4 5 ", &["11"].repeat(150).join(" "), " ", &["1"].repeat(150).join(" ")].concat());
        let doc = street("11 15 1 4 5", &large.replacen("id='9'", "id='10'", 1))?;
        let report = seen(&doc, 9)?;
        assert_eq!((report.checked, report.left_out.len(), report.not_compared), (1, 0, vec![(9, 10)]));
        // The same when it is only passed too often: its stop is placed on way 6 alone.
        let members = [&["s7"].repeat(150).join(" "), " 15 6 ", &["1"].repeat(150).join(" "), " 2 3 4 5"].concat();
        let near = [turn, &relation(10, &members)].concat();
        assert_eq!(seen(&street("s7 15 6 4 5", &near)?, 9)?.not_compared, [(9, 10)]);
        // Exactly as often as it may, and once more.
        let passed = |ways: usize| street(&[["s2"].repeat(128), ["1"].repeat(ways)].concat().join(" "), "");
        assert!(read(&passed(128)?.snapshot, 9).is_ok());
        assert_eq!(read(&passed(129)?.snapshot, 9).err(), Some(RouteError::TooLarge));
        // One way that comes by its stop 128 times: passed once, and with a place for each.
        let winding = format!(
            "<node id='7' lat='0' lon='0.002'/><way id='6'>{}<tag k='highway' v='primary'/></way>",
            "<nd ref='7'/><nd ref='1'/>".repeat(128)
        );
        let winding = |stops: usize| street(&[vec!["s7"; stops], vec!["6"]].concat().join(" "), &winding);
        assert!(read(&winding(128)?.snapshot, 9).is_ok());
        assert_eq!(read(&winding(129)?.snapshot, 9).err(), Some(RouteError::TooLarge));
        let added = |doc: &xml::Document| add_ways(&doc.snapshot, 9, &BTreeSet::new(), &|| true).ok_or("stopped");
        assert_eq!(added(&street("11 15 4 5", &large.replacen("id='9'", "id='10'", 1))?)?.unread, 1);
        assert_eq!(added(&street("11 15 4 5", "")?)?.unread, 0);
        Ok(())
    }

    #[test]
    fn a_stop_at_the_end_without_a_way_is_below_the_ways() -> Result<(), String> {
        let (text, found) = rows(&street("11 13 15 1 2 3 4", "")?)?;
        assert_eq!(text, "1:11 2: 3:13 4: :15!");
        // What goes before or after it goes to the end of the ways.
        assert_eq!(found.insert_at(false, Put::Before, &BTreeSet::from([2])), 7);
        assert_eq!(found.insert_at(false, Put::After, &BTreeSet::from([2])), 7);
        // One at the start is above them, and so are all when none has a way.
        let (text, found) = rows(&street("11 13 2 3", "")?)?;
        assert_eq!(text, ":11! 2: 3:13");
        assert_eq!(found.insert_at(false, Put::After, &BTreeSet::from([0])), 2);
        assert_eq!(rows(&street("16 1", "")?)?.0, ":16! 1:");
        Ok(())
    }

    #[test]
    fn the_first_and_the_last_stop_are_found_and_whether_the_ways_end_there() -> Result<(), String> {
        // The stop position and its platform are one stop.
        let more = "<relation id='30'><member type='node' ref='3' role='stop'/><member type='node' ref='12' role='platform'/><tag k='type' v='public_transport'/><tag k='public_transport' v='stop_area'/></relation>";
        let found = rows(&street("s3 12 15 1 2 3 4 5", more)?)?.1;
        assert_eq!((found.end_stop(false), found.end_stop(true)), (BTreeSet::from([0, 1]), BTreeSet::from([2])));
        let wrong = |members: &str| -> Result<_, String> {
            let found = rows(&street(members, "")?)?.1;
            Ok((found.end_wrong(false), found.end_wrong(true)))
        };
        assert_eq!(wrong("11 13 1 2 3")?, (false, false));
        assert_eq!(wrong("11 13 1 2 3 4")?, (false, true), "a way too many at the end");
        assert_eq!(wrong("12 13 1 2 3")?, (true, false), "and at the start");
        assert_eq!(wrong("11 13 1 2")?, (false, true), "too few at the end");
        assert_eq!(wrong("11 13 2 3")?, (true, false), "and at the start");
        // One end is judged without the other: a way too many here, and too few there.
        assert_eq!(wrong("12 15 1 2 3 4")?, (true, true));
        assert!(rows(&street("12 15 1 2 3 4", "")?)?.1.beyond(2));
        assert_eq!(wrong("11 14 2 3 4 5")?, (true, true));
        assert!(rows(&street("11 14 2 3 4 5", "")?)?.1.beyond(5));
        // Nothing is beyond stops that are listed the other way round.
        assert_eq!(wrong("16 13 12 1 2 3 4")?, (true, false));
        assert_eq!(wrong("11 16 13 1 2 3")?, (false, false), "another stop has none");
        assert_eq!(wrong("1 2")?, (false, false), "no stops");
        assert!(rows(&street("1 2", "")?)?.1.end_stop(true).is_empty());
        Ok(())
    }

    #[test]
    fn the_way_of_a_stop_is_added_in_its_place() -> Result<(), String> {
        let add = |before: &str, more: &str, chosen: &[usize]| -> Result<(String, usize, usize), String> {
            let doc = street(before, more)?;
            let added = add_ways(&doc.snapshot, 9, &chosen.iter().copied().collect(), &|| true).ok_or("no route")?;
            Ok((after(doc, added.fix)?, added.guesses, added.without.len()))
        };
        // It joins a way of the route, on either side.
        assert_eq!(add("11 13 15 1 2 4 5", "", &[])?.0, "11 13 15 1 2 3 4 5");
        assert_eq!(add("11 13 15 2 3 4 5", "", &[])?.0, "11 13 15 1 2 3 4 5");
        assert_eq!(add("11 13 15 1 2 3 4", "", &[])?.0, "11 13 15 1 2 3 4 5");
        // Beside a way on its own, which has no direction yet: before that of the next stop.
        assert_eq!(add("11 12 13 14 1 4", "", &[])?.0, "11 12 13 14 1 2 3 4");
        assert_eq!(add("14 13 12 11 4 1", "", &[])?.0, "14 13 12 11 4 3 2 1");
        // It joins none: where its stop is in the order of the stops.
        assert_eq!(add("11 13 15 1 5", "", &[])?.0, "11 13 15 1 3 5");
        // No ways yet, and one stop that has no road.
        assert_eq!(add("11 16 13 15", "", &[])?, ("11 16 13 15 1 3 5".into(), 0, 1));
        // At a junction the way that all routes here have, whichever of them the stop is put at.
        let fork = "<node id='23' lat='0.001' lon='0.004'/><way id='6'><nd ref='4'/><nd ref='23'/><tag k='highway' v='primary'/></way>";
        assert_eq!(add("11 s4 15 1 5", fork, &[])?.1, 1);
        let routes = format!("{fork}{}{}", relation(10, "s4 3 4"), relation(12, "s4 6 4"));
        assert_eq!(add("11 s4 15 1 5", &routes, &[])?, ("11 4 15 1 4 5".into(), 0, 0));
        // Only for the chosen stop.
        assert_eq!(add("11 13 15", "", &[1])?.0, "11 13 15 3");
        // Beside a parallel road the choice is a guess, unless another route tells.
        let road = "<node id='21' lat='0.0002' lon='0.003'/><node id='22' lat='0.0002' lon='0.004'/><way id='7'><nd ref='21'/><nd ref='22'/><tag k='highway' v='primary'/></way>";
        assert_eq!(add("11 13 15 1 5", road, &[])?.1, 1);
        assert_eq!(add("11 13 15 1 5", &format!("{road}{}", relation(10, "13 7")), &[])?, ("11 13 15 1 7 5".into(), 0, 0));
        Ok(())
    }

    #[test]
    fn gaps_moves_and_reversal_keep_to_their_column() -> Result<(), String> {
        let doc = street("11 13 15 1 3 5", "")?;
        let (_, found) = rows(&doc)?;
        assert_eq!(found.gaps, [3, 4]);
        let set = |s: &[usize]| s.iter().copied().collect::<BTreeSet<_>>();
        let next = |chosen: &[usize], forward| found.next_gap(&set(chosen), forward);
        assert_eq!((next(&[], true), next(&[], false)), (Some(3), Some(4)));
        assert_eq!((next(&[3], true), next(&[4], true), next(&[4], false)), (Some(4), None, Some(3)));
        // From a stop, the gap after its way.
        assert_eq!((next(&[0], true), next(&[1], true), next(&[1], false)), (Some(3), Some(4), Some(3)));
        assert!(found.can_move(&set(&[1]), true) && !found.can_move(&set(&[2]), false) && !found.can_move(&set(&[3]), true));
        assert!(!found.can_move(&set(&[5]), false) && !found.can_move(&set(&[]), true));
        assert_eq!(after(street("11 13 15 1 3 5", "")?, reverse(&doc.snapshot, 9, &set(&[])))?, "15 13 11 5 3 1");
        assert_eq!(after(street("11 13 15 1 3 5", "")?, reverse(&doc.snapshot, 9, &set(&[3, 4])))?, "11 13 15 3 1 5");
        Ok(())
    }

    #[test]
    fn a_selection_goes_to_its_own_column() -> Result<(), String> {
        let add = |members: &str, objects: &[i64], put, chosen: &[usize]| -> Result<_, String> {
            let doc = street(members, "")?;
            let id = |n: &i64| if *n > 9 { ObjectId::Node(NodeId(*n)) } else { ObjectId::Way(*n) };
            let objects: Vec<ObjectId> = objects.iter().map(id).collect();
            let (fix, rows) = insert(&doc.snapshot, 9, &objects, put, &chosen.iter().copied().collect()).ok_or("nothing")?;
            let mut editor = Editor::new(doc)?;
            editor.apply(fix.edits(&editor.document().snapshot)?)?;
            let Some(Element::Relation { members, .. }) = editor.document().snapshot.get(ObjectId::Relation(9)).map(|o| &o.element) else {
                return Err("no route".into());
            };
            let new: Vec<ObjectId> = rows.iter().filter_map(|r| members.get(*r)).map(|m| m.target).collect();
            assert!(new.len() == objects.len() && objects.iter().all(|o| new.contains(o)), "{new:?}");
            Ok(members.iter().map(|m| rustgis_data::osm::xml::identity(m.target).1.to_string()).collect::<Vec<_>>().join(" "))
        };
        let route = "11 13 1 3";
        assert_eq!(add(route, &[2, 12], Put::Start, &[])?, "12 11 13 2 1 3");
        assert_eq!(add(route, &[2, 12], Put::End, &[])?, "11 13 12 1 3 2");
        assert_eq!(add(route, &[2, 12], Put::After, &[0, 2])?, "11 12 13 1 2 3");
        assert_eq!(add(route, &[2, 12], Put::Before, &[1, 3])?, "11 12 13 1 2 3");
        // Beside what is chosen in the other column.
        assert_eq!(add(route, &[12], Put::After, &[2])?, "11 12 13 1 3");
        assert_eq!(add(route, &[2], Put::Before, &[1])?, "11 13 1 2 3");
        assert_eq!(add("", &[2, 12], Put::Before, &[])?, "12 2");
        assert!(add(route, &[99], Put::End, &[]).is_err(), "an object that isn't loaded");
        Ok(())
    }

    #[test]
    fn a_stop_gets_the_role_its_tags_say() -> Result<(), String> {
        for (tags, role) in [
            (&[("highway", "bus_stop")][..], "platform"),
            (&[("public_transport", "platform"), ("highway", "bus_stop")], "platform"),
            (&[("public_transport", "stop_position")], "stop"),
            (&[("public_transport", "stop_position"), ("highway", "bus_stop")], "stop"),
            (&[("railway", "tram_stop")], "stop"),
        ] {
            let tags: String = tags.iter().map(|(k, v)| format!("<tag k='{k}' v='{v}'/>")).collect();
            let doc = street("1", &format!("<node id='77' lat='0' lon='0.001'>{tags}</node>"))?;
            let stop = ObjectId::Node(NodeId(77));
            let (fix, rows) = insert(&doc.snapshot, 9, &[stop], Put::End, &BTreeSet::new()).ok_or("nothing")?;
            let mut editor = Editor::new(doc)?;
            editor.apply(fix.edits(&editor.document().snapshot)?)?;
            let members = members(&editor.document().snapshot);
            let given = rows.first().and_then(|row| members.get(*row)).and_then(|m| m.role.as_deref());
            assert_eq!(given, Some(role), "{tags}");
        }
        Ok(())
    }

    #[test]
    fn ways_are_sorted_from_a_member_on() -> Result<(), String> {
        let sort = |members: &str, below| -> Result<Option<String>, String> {
            let doc = street(members, "")?;
            let Some(fix) = sort_ways(&doc.snapshot, 9, below) else { return Ok(None) };
            let mut editor = Editor::new(doc)?;
            editor.apply(fix.edits(&editor.document().snapshot)?)?;
            let Some(Element::Relation { members, .. }) = editor.document().snapshot.get(ObjectId::Relation(9)).map(|o| &o.element) else {
                return Err("no route".into());
            };
            Ok(Some(members.iter().map(|m| rustgis_data::osm::xml::identity(m.target).1.to_string()).collect::<Vec<_>>().join(" ")))
        };
        assert_eq!(sort("11 15 1 3 2 5 4", None)?.as_deref(), Some("11 15 1 2 3 4 5"));
        // The ways up to the chosen one stay where they are, gap and all.
        assert_eq!(sort("11 15 2 1 5 3 4", Some(3))?.as_deref(), Some("11 15 2 1 5 4 3"));
        assert_eq!(sort("11 15 1 2 3", None)?, None);
        assert_eq!(sort("11 15 1 3 2", Some(4))?, None);
        Ok(())
    }
}
