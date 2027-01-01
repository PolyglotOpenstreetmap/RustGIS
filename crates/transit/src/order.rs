//! The order of ways and stops, the gaps and both ends of a route, and what line it belongs to.
use crate::check::{Finding, Level, Options, Recipe, Route, is, live, sources, tag};
use crate::travel::{Travel, Way, follow};
use rustgis_data::osm::model::{Element, Member, NodeId, ObjectId};
use rustgis_data::osm::pt::{Direction, Evidence, Mode, Place, RouteError, Spot, Why, along, passage, roads_near};
use std::collections::{BTreeMap, BTreeSet};

/// A stop is passed on every way of the route this close to it, besides those it is placed on: the
/// nearest carriageway needn't be the one it is served from.
const PASSED: f64 = 30.;
/// Two stops of which the first lies up to this much further on are still in order.
pub(crate) const SLACK: f64 = 20.;

/// Puts ways in an order with fewer gaps, each once. Pieces that already join stay together when `runs`.
/// At a fork it takes the way that comes next in the present order.
fn chain(ways: &[Way<'_>], gaps: &[usize], runs: bool) -> Vec<usize> {
    let mut units: Vec<Vec<usize>> = vec![];
    for i in 0..ways.len() {
        match units.last_mut() {
            Some(unit) if runs && !gaps.contains(&i) => unit.push(i),
            _ => units.push(vec![i]),
        }
    }
    let over = |start: Option<BTreeSet<NodeId>>, unit: &[usize]| {
        unit.iter().try_fold(start, |at, i| {
            let next = ways.get(*i)?.through(at.as_ref());
            (!next.is_empty()).then_some(Some(next))
        })
    };
    // Units by the nodes they can be entered at.
    let mut at: BTreeMap<NodeId, Vec<usize>> = BTreeMap::new();
    for (u, unit) in units.iter().enumerate() {
        for i in unit.first().into_iter().chain(unit.last()) {
            for node in ways.get(*i).map(|w| w.through(None)).unwrap_or_default() {
                at.entry(node).or_default().push(u);
            }
        }
    }
    let mut left: BTreeSet<usize> = (0..units.len()).collect();
    let mut result = vec![];
    while let Some(seed) = left.pop_first() {
        let mut line = units.get(seed).cloned().unwrap_or_default();
        // On from its end, then on from its start.
        for _ in 0..2 {
            let mut reach = over(None, &line).flatten().unwrap_or_default();
            loop {
                let last = line.last().copied().unwrap_or_default();
                let near: BTreeSet<usize> =
                    reach.iter().filter_map(|n| at.get(n)).flatten().copied().filter(|u| left.contains(u)).collect();
                let next = near
                    .into_iter()
                    .filter_map(|u| {
                        let unit = units.get(u)?;
                        let turned: Vec<usize> = unit.iter().rev().copied().collect();
                        [unit.clone(), turned].into_iter().find_map(|unit| {
                            let reach = over(Some(reach.clone()), &unit).flatten()?;
                            Some((unit.first()?.abs_diff(last), u, unit, reach))
                        })
                    })
                    .min_by_key(|(far, u, ..)| (*far, *u));
                let Some((_, u, unit, beyond)) = next else { break };
                left.remove(&u);
                line.extend(unit);
                reach = beyond;
            }
            line.reverse();
        }
        let ahead = line.iter().zip(line.iter().skip(1)).filter(|(a, b)| a < b).count();
        if ahead * 2 + 1 < line.len() {
            line.reverse();
        }
        result.push(line);
    }
    result.concat()
}

/// The longest run of visits that are passed in order, with where each is. `None` for the others.
pub(crate) fn in_order(passes: &[Vec<f64>], slack: f64) -> Vec<Option<f64>> {
    in_order_while(passes, slack, &|| true).unwrap_or_default()
}

/// [`in_order`], asking `go` before each visit whether to carry on; `None` when it said no.
pub(crate) fn in_order_while(passes: &[Vec<f64>], slack: f64, go: &dyn Fn() -> bool) -> Option<Vec<Option<f64>>> {
    // For each pass of each visit: how many are in order up to it, and the one before.
    let mut best: Vec<Vec<(usize, Option<(usize, usize)>)>> = vec![];
    for (v, visit) in passes.iter().enumerate() {
        if !go() {
            return None;
        }
        let row = visit
            .iter()
            .map(|at| {
                let mut most = (1, None);
                for (u, (earlier, counts)) in passes.iter().zip(&best).enumerate().take(v) {
                    for (p, (before, (count, _))) in earlier.iter().zip(counts).enumerate() {
                        if *before <= at + slack && count + 1 > most.0 {
                            most = (count + 1, Some((u, p)));
                        }
                    }
                }
                most
            })
            .collect();
        best.push(row);
    }
    let mut kept = vec![None; passes.len()];
    let ends = best.iter().enumerate().flat_map(|(v, row)| row.iter().enumerate().map(move |(p, (count, _))| (*count, v, p)));
    let mut at = ends.max_by_key(|(count, v, _)| (*count, std::cmp::Reverse(*v))).map(|(_, v, p)| (v, p));
    while let Some((v, p)) = at {
        if let Some(slot) = kept.get_mut(v) {
            *slot = passes.get(v).and_then(|row| row.get(p)).copied();
        }
        at = best.get(v).and_then(|row| row.get(p)).and_then(|(_, before)| *before);
    }
    Some(kept)
}

impl<'a> Route<'a> {
    /// How far along the route each visit is passed. `None` when the direction of a way isn't known.
    pub(crate) fn passes(&self, travel: &Travel<'a>, beside: &[Vec<(i64, Spot)>]) -> Option<Vec<Vec<f64>>> {
        let mut on: BTreeMap<i64, Vec<(f64, f64, Direction, Vec<f64>)>> = BTreeMap::new();
        let mut sum = 0.;
        for (way, drive) in travel.ways.iter().zip(&travel.drives) {
            let drive = (*drive)?;
            let at = along(self.data, way.nodes)?;
            let (enter, leave, length) = (*at.get(drive.enter)?, *at.get(drive.leave)?, *at.last()?);
            on.entry(way.id).or_default().push((sum, enter, drive.direction, at));
            let driven = if drive.direction == Direction::Forward { leave - enter } else { enter - leave };
            sum += if way.closed() && driven <= 0. { driven + length } else { driven };
        }
        let place = |(way, spot): &(i64, Spot)| {
            let passes = on.get(way).into_iter().flatten();
            let spot = *spot;
            passes.filter_map(move |(start, enter, direction, at)| {
                let from = *at.get(spot.index)?;
                let here = from + spot.t * (at.get(spot.index + 1).unwrap_or(&from) - from);
                let driven = if *direction == Direction::Forward { here - enter } else { enter - here };
                // Round a closed way past its first node.
                Some(start + if driven < 0. { driven + at.last()? } else { driven })
            })
        };
        Some(beside.iter().map(|visit| visit.iter().flat_map(place).collect()).collect())
    }

    /// Whether the route has the road of a visit. One across the block isn't it when a road
    /// that the route doesn't have is much closer.
    pub(crate) fn served(&self, visit: usize) -> bool {
        let (Some(visit), Some(placed)) = (self.stops.visits.get(visit), self.places.get(visit)) else { return true };
        let Some(first) = placed.places.first() else { return false };
        let metres = placed.places.iter().map(|p| p.metres).fold(f64::INFINITY, f64::min);
        first.why != Why::Near
            || metres <= PASSED
            || !roads_near(self.data, ground(visit.evidence), self.mode, metres / 2.).iter().any(|p| p.metres < metres / 2.)
    }

    /// For each visit the ways of the route it can be served from. Refused when the route passes
    /// more than `limit` stops on them.
    pub(crate) fn beside(&self, limit: usize) -> Result<Vec<Vec<(i64, Spot)>>, RouteError> {
        let mut ways: BTreeMap<i64, usize> = BTreeMap::new();
        for way in &self.travel.ways {
            *ways.entry(way.id).or_default() += 1;
        }
        let mut left = limit;
        (self.stops.visits.iter().zip(&self.places))
            .map(|(visit, placed)| {
                let mut found: BTreeMap<i64, Spot> = BTreeMap::new();
                if !placed.places.is_empty() {
                    let target = ground(visit.evidence);
                    let near = roads_near(self.data, target, self.mode, PASSED);
                    found.extend(near.iter().filter(|p| ways.contains_key(&p.way)).map(|p| (p.way, p.spot)));
                }
                found.extend(placed.places.iter().map(|p| (p.way, p.spot)));
                let passes = found.keys().filter_map(|way| ways.get(way)).sum();
                left = left.checked_sub(passes).ok_or(RouteError::TooLarge)?;
                Ok(found.into_iter().collect())
            })
            .collect()
    }

    /// The members with those in `slots` in the order of `new`.
    fn reordered(&self, slots: &[usize], new: &[usize]) -> Option<Vec<Member>> {
        let mut members = self.members.to_vec();
        for (to, from) in slots.iter().zip(new) {
            *members.get_mut(*to)? = self.members.get(*from)?.clone();
        }
        Some(members)
    }

    pub(crate) fn members_fix(&self, what: &'static str, members: Vec<Member>, sorted: bool) -> Option<crate::check::Fix> {
        Some(self.fix(what, Recipe::Members { members, sorted }))
    }

    /// The order of the ways, from the one at `from` on, that leaves the fewest gaps: how many, and the
    /// members in it. `None` when no order found has fewer than there are.
    fn sorted(&self, from: usize, beside: &[Vec<(i64, Spot)>]) -> Option<(usize, Vec<Member>)> {
        let ways = &self.travel.ways;
        let gaps = self.travel.gaps.len();
        if gaps == 0 {
            return None;
        }
        // Gaps left, stops out of order, ways against a oneway.
        let score = |order: &[usize]| {
            let travel = follow(order.iter().filter_map(|i| ways.get(*i).copied()).collect(), self.mode);
            let late = self.passes(&travel, beside).map_or(0, |p| misplaced(&p));
            let against = travel.ways.iter().zip(&travel.drives).filter(|(w, d)| d.is_some_and(|d| !open(w, d.direction, self.mode)));
            (travel.gaps.len(), late, against.count())
        };
        let tail = ways.get(from..)?;
        let inside: Vec<usize> = self.travel.gaps.iter().filter_map(|g| g.checked_sub(from)).filter(|g| *g > 0).collect();
        let mut orders: Vec<Vec<usize>> = [true, false].map(|runs| chain(tail, &inside, runs)).into();
        orders.extend(orders.clone().into_iter().map(|o| o.into_iter().rev().collect()));
        let whole = orders.into_iter().map(|o| (0..from).chain(o.into_iter().map(|i| i + from)).collect::<Vec<_>>());
        let ((left, ..), order) = whole.map(|o| (score(&o), o)).min_by_key(|(s, _)| *s).filter(|(s, _)| s.0 < gaps)?;
        let slots: Vec<usize> = ways.iter().map(|w| w.slot).collect();
        let new: Vec<usize> = order.iter().filter_map(|i| slots.get(*i).copied()).collect();
        Some((left, self.reordered(&slots, &new)?))
    }

    /// Sorts the ways on request: all, or those after the member `below`.
    pub(crate) fn sort_ways(&self, below: Option<usize>) -> Option<crate::check::Fix> {
        let from = below.map_or(0, |slot| self.travel.ways.iter().take_while(|w| w.slot <= slot).count());
        let (left, members) = self.sorted(from, &self.near)?;
        self.members_fix("Sorts the ways of the route", members, left == 0)
    }

    /// Sorts the stops on request. `None` when they are in order, or when that isn't known.
    pub(crate) fn sort_stops(&self) -> Option<crate::check::Fix> {
        let mut found = vec![];
        self.stop_order(&self.passes(&self.travel, &self.near)?, &mut found);
        found.into_iter().find_map(|f| f.fix)
    }

    pub(crate) fn order(&self, go: &dyn Fn() -> bool, out: &mut Vec<Finding>) {
        let ways = &self.travel.ways;
        let gaps = self.travel.gaps.len();
        let tagged = is(self.object, "fixme:relation", "order members");
        let slots: Vec<usize> = ways.iter().map(|w| w.slot).collect();
        let sorted = self.sorted(0, &self.near);
        let left = sorted.as_ref().map(|(left, _)| *left);
        let fix = sorted.and_then(|(left, members)| self.members_fix("Sorts the ways of the route", members, left == 0));
        if tagged {
            let mut finding =
                self.finding(18, Level::Warning, vec![], "Route needs to be sorted: it has the tag fixme:relation=order members");
            // Without gaps only the tag is left to take away.
            finding.fix = if gaps == 0 {
                self.members_fix("Removes the tag: the ways are in order", self.members.to_vec(), true)
            } else {
                fix.clone()
            };
            out.push(finding);
        }
        let at_gaps = || self.travel.gaps.iter().filter_map(|i| slots.get(*i).copied()).collect::<Vec<_>>();
        if let Some(left) = left {
            let (test, text) = if left == 0 {
                (4, "Route contains a gap that can be fixed by sorting")
            } else {
                (19, "Route gaps can decrease by sorting members. Further validations will be required")
            };
            let mut finding = self.finding(test, Level::Warning, at_gaps(), text);
            finding.fix = fix;
            out.push(finding);
        } else {
            self.gaps(go, out);
        }
        if gaps == 0
            && let Some(passes) = self.passes(&self.travel, &self.near)
        {
            self.stop_order(&passes, out);
        }
    }

    /// Gaps that sorting doesn't close.
    fn gaps(&self, go: &dyn Fn() -> bool, out: &mut Vec<Finding>) {
        let ways = &self.travel.ways;
        let mut open = vec![];
        for &gap in &self.travel.gaps {
            let (Some(before), Some(after)) = (gap.checked_sub(1).and_then(|i| ways.get(i)), ways.get(gap)) else { continue };
            // The nodes the route comes to and goes on from.
            let node = |at: usize, end: fn(crate::travel::Drive) -> usize| {
                let way = ways.get(at)?;
                match self.travel.drives.get(at)? {
                    Some(drive) => way.nodes.get(end(*drive)).map(|n| BTreeSet::from([*n])),
                    None => Some(way.through(None)),
                }
            };
            let (Some(from), Some(to)) = (node(gap - 1, |d| d.leave), node(gap, |d| d.enter)) else { continue };
            let linking: BTreeSet<i64> = from
                .iter()
                .flat_map(|n| self.data.parents(ObjectId::Node(*n)))
                .filter_map(|p| if let ObjectId::Way(id) = p.parent { Some(id) } else { None })
                .filter(|id| ![before.id, after.id].contains(id) && self.links(*id, &from, &to))
                .collect();
            if let Some(first) = linking.first() {
                let mut finding =
                    self.finding(20, Level::Warning, vec![before.slot, after.slot], "Route gap can be closed by adding a single way");
                // Which of several it is, is for the mapper to say.
                if linking.len() == 1 {
                    let mut members = self.members.to_vec();
                    members.insert(after.slot, Member { target: ObjectId::Way(*first), role: Some(String::new()) });
                    finding.fix = self.members_fix("Adds the missing way", members, false);
                }
                out.push(finding);
                continue;
            }
            let spare = [vec![gap - 1], vec![gap], vec![gap.wrapping_sub(2), gap - 1], vec![gap, gap + 1], vec![gap - 1, gap]];
            let spare = spare.into_iter().find(|spare| self.can_go(spare));
            if let Some(spare) = spare {
                let text = if spare.len() == 1 {
                    "Route gap can be closed by removing a single way"
                } else {
                    "Route gap can be closed by removing two ways"
                };
                let slots: Vec<usize> = spare.iter().filter_map(|i| ways.get(*i)).map(|w| w.slot).collect();
                let left = self.members.iter().enumerate().filter(|(i, _)| !slots.contains(i)).map(|(_, m)| m.clone()).collect();
                let mut finding = self.finding(33, Level::Warning, slots, text);
                finding.fix = self.members_fix("Removes those ways from the route", left, false);
                out.push(finding);
            } else {
                open.push(gap);
            }
        }
        self.legs(&open, go, out);
    }

    /// Whether the route's vehicles can drive a way from one of `from` to one of `to`.
    fn links(&self, id: i64, from: &BTreeSet<NodeId>, to: &BTreeSet<NodeId>) -> bool {
        let Some(object) = live(self.data, ObjectId::Way(id)) else { return false };
        let Element::Way { nodes, .. } = &object.element else { return false };
        let open = passage(object, self.mode);
        let (Some(first), Some(last)) = (nodes.first(), nodes.last()) else { return false };
        if ["public_transport", "highway", "railway"].iter().any(|k| is(object, k, "platform")) {
            return false;
        }
        if first == last {
            return open.any().open() && nodes.iter().any(|n| from.contains(n)) && nodes.iter().any(|n| to.contains(n));
        }
        open.forward.open() && from.contains(first) && to.contains(last)
            || open.backward.open() && from.contains(last) && to.contains(first)
    }

    /// Whether these ways, by position, only make a gap: neither end of the route, nor where a stop is.
    fn can_go(&self, spare: &[usize]) -> bool {
        let ways = &self.travel.ways;
        if spare.iter().any(|i| *i == 0 || *i >= ways.len().saturating_sub(1)) {
            return false;
        }
        let slots: Vec<usize> = spare.iter().filter_map(|i| ways.get(*i)).map(|w| w.slot).collect();
        let gone = |p: &Place| p.slot.is_some_and(|s| slots.contains(&s));
        if self.places.iter().any(|v| !v.places.is_empty() && v.places.iter().all(gone)) {
            return false;
        }
        let left = ways.iter().enumerate().filter(|(i, _)| !spare.contains(i)).map(|(_, w)| *w).collect();
        follow(left, self.mode).gaps.len() < self.travel.gaps.len()
    }

    fn stop_order(&self, passes: &[Vec<f64>], out: &mut Vec<Finding>) {
        let members: Vec<Vec<usize>> = self.stops.visits.iter().map(|v| sources(v).iter().map(|s| s.0).collect()).collect();
        let mut slots = members.concat();
        slots.sort_unstable();
        // The two halves of one stop, each on its own in the list.
        let halves = self.halves(passes);
        if !halves.is_empty() {
            let mut order = members.clone();
            let mut apart = vec![];
            for (stop, platform) in &halves {
                let moved = order.get_mut(*platform).map(std::mem::take).unwrap_or_default();
                apart.extend(moved.iter().chain(members.get(*stop).into_iter().flatten()).copied());
                if let Some(to) = order.get_mut(*stop) {
                    to.extend(moved);
                }
            }
            apart.sort_unstable();
            let mut finding =
                self.finding(35, Level::Warning, apart, "Stop position and platform of a stop are not next to each other in the route");
            finding.fix = self.reordered(&slots, &order.concat()).and_then(|m| self.members_fix("Puts the stops in order", m, false));
            out.push(finding);
            return;
        }
        let kept = in_order(passes, SLACK);
        let late: Vec<usize> =
            kept.iter().zip(passes).enumerate().filter(|(_, (kept, p))| kept.is_none() && !p.is_empty()).map(|(v, _)| v).collect();
        if late.is_empty() {
            return;
        }
        let slots_of = |visits: &[usize]| {
            let mut all: Vec<usize> = visits.iter().filter_map(|v| members.get(*v)).flatten().copied().collect();
            all.sort_unstable();
            all
        };
        let turned: Vec<Vec<f64>> = passes.iter().map(|p| p.iter().map(|at| -at).collect()).collect();
        if misplaced(&turned) < late.len() {
            out.push(self.finding(36, Level::Warning, slots_of(&late), "The ways run the wrong way past some of the stops of the route"));
            return;
        }
        let mut finding = self.finding(34, Level::Warning, slots_of(&late), "Stops are not in the order in which the route passes them");
        // One that is passed twice could go to either place.
        if late.iter().all(|v| passes.get(*v).is_some_and(|p| p.len() == 1)) {
            let mut at = f64::NEG_INFINITY;
            // A stop the route doesn't serve stays behind the one before it.
            let mut order: Vec<(f64, &Vec<usize>)> = vec![];
            for (v, slots) in members.iter().enumerate() {
                let own = kept.get(v).copied().flatten();
                at = own.map_or(at, |own| own.max(at));
                let single = late.contains(&v).then(|| passes.get(v).and_then(|p| p.first()).copied()).flatten();
                order.push((single.unwrap_or(at), slots));
            }
            order.sort_by(|a, b| a.0.total_cmp(&b.0));
            let order: Vec<usize> = order.into_iter().flat_map(|(_, s)| s).copied().collect();
            finding.fix = self.reordered(&slots, &order).and_then(|m| self.members_fix("Puts the stops in order", m, false));
        }
        out.push(finding);
    }

    /// A stop position and a platform that belong together but are visits of their own.
    fn halves(&self, passes: &[Vec<f64>]) -> Vec<(usize, usize)> {
        let areas = |id: ObjectId| -> BTreeSet<ObjectId> {
            let area = |p: &ObjectId| live(self.data, *p).is_some_and(|o| is(o, "public_transport", "stop_area"));
            self.data.parents(id).map(|p| p.parent).filter(area).collect()
        };
        let name = |id: ObjectId| live(self.data, id).and_then(|o| tag(o, "name")).filter(|n| !n.is_empty());
        let (mut stops, mut platforms) = (vec![], vec![]);
        for (v, visit) in self.stops.visits.iter().enumerate() {
            match visit.evidence {
                Evidence::Stop(s) => stops.push((v, areas(s.member.target), name(s.member.target))),
                Evidence::Platform(s) => platforms.push((v, areas(s.member.target), name(s.member.target))),
                Evidence::Pair { .. } => {}
            }
        }
        type Half<'a> = (usize, BTreeSet<ObjectId>, Option<&'a str>);
        let same = |(v, stop_areas, stop): &Half<'_>, (w, platform_areas, platform): &Half<'_>| {
            let near = || passes.get(*v).into_iter().flatten().any(|a| passes.get(*w).into_iter().flatten().any(|b| (a - b).abs() <= 50.));
            (!stop_areas.is_disjoint(platform_areas) || stop.is_some() && stop == platform) && near()
        };
        // For each stop how many platforms go with it, and the last of them; for each platform how many stops.
        let mut pairs: Vec<(usize, usize, usize)> = vec![];
        let mut taken: BTreeMap<usize, usize> = BTreeMap::new();
        for stop in &stops {
            let mut pair = (stop.0, 0, 0);
            for platform in platforms.iter().filter(|p| same(stop, p)) {
                pair = (stop.0, platform.0, pair.2 + 1);
                *taken.entry(platform.0).or_default() += 1;
            }
            pairs.push(pair);
        }
        // Only where neither could belong to another.
        pairs.iter().filter(|(_, p, count)| *count == 1 && taken.get(p) == Some(&1)).map(|(s, p, _)| (*s, *p)).collect()
    }

    pub(crate) fn ends(&self, options: Options, out: &mut Vec<Finding>) {
        let named: Vec<usize> = out.iter().filter(|f| f.about == self.object.id() && f.test == 21).flat_map(|f| f.slots.clone()).collect();
        let texts = [
            [
                "The way of the first stop is not in the route",
                "The first stop of the route does not match the first way",
                "Route should start with a stop position",
                "First way needs to be split",
            ],
            [
                "The way of the last stop is not in the route",
                "The last stop of the route does not match the last way",
                "Route should end with a stop position",
                "Last way needs to be split",
            ],
        ];
        // Which way is first isn't known before the ways are in order and run the right way.
        let unordered = out.iter().any(|f| f.about == self.object.id() && [4, 19, 36].contains(&f.test));
        let count = self.stops.visits.len();
        for (last, [absent, other, without, split]) in [false, true].into_iter().zip(texts) {
            let v = if last { count.saturating_sub(1) } else { 0 };
            let (Some(visit), Some(placed)) = (self.stops.visits.get(v), self.places.get(v)) else { continue };
            let Some(way) = (if last { self.travel.ways.last() } else { self.travel.ways.first() }) else { continue };
            let slots: Vec<usize> = sources(visit).iter().map(|s| s.0).collect();
            if !self.served(v) {
                let mut finding = self.finding(32, Level::Warning, slots, absent);
                let near = roads_near(self.data, ground(visit.evidence), self.mode, 100.);
                // The way of the stop, by preference one that joins the route.
                let ends = way.through(None);
                let joins = |p: &&Place| matches!(live(self.data, ObjectId::Way(p.way)).map(|o| &o.element), Some(Element::Way { nodes, .. }) if nodes.first().into_iter().chain(nodes.last()).any(|n| ends.contains(n)));
                if let Some(add) = near.iter().find(joins).or(near.first()) {
                    let mut members = self.members.to_vec();
                    members.insert(way.slot + usize::from(last), Member { target: ObjectId::Way(add.way), role: Some(String::new()) });
                    finding.fix = self.members_fix("Adds the way of the stop", members, false);
                }
                out.push(finding);
                continue;
            }
            let on = placed.places.iter().find(|p| p.way == way.id);
            let Some(place) = on else {
                // Beside the junction the nearest way can be the next.
                let reach = placed.places.iter().map(|p| p.metres).fold(0., f64::max) + SLACK;
                let close = roads_near(self.data, ground(visit.evidence), self.mode, reach).iter().any(|p| p.way == way.id);
                if !close && !unordered && !slots.iter().any(|s| named.contains(s)) {
                    out.push(self.finding(22, Level::Warning, slots, other));
                }
                continue;
            };
            if !options.ends {
                continue;
            }
            let along = place.spot.index as f64 + place.spot.t;
            if place.why == Why::Near {
                out.push(self.finding(6, Level::Warning, slots, without));
            } else if !way.closed() && along > 0. && along < (way.nodes.len() - 1) as f64 {
                out.push(self.finding(7, Level::Warning, vec![way.slot], split));
            }
        }
    }

    /// What the route's `ref` and mode say beside those of its stops and its line.
    pub(crate) fn lines(&self, out: &mut Vec<Finding>) {
        let plain = |s: &str| s.trim().to_lowercase();
        let Some(own) = tag(self.object, "ref").map(plain).filter(|r| !r.is_empty()) else { return };
        let lacking: Vec<usize> = (self.stops.visits.iter().flat_map(sources))
            .filter(|(_, target)| {
                // An operator's own lines are in a tag of their own where several operators
                // stop: route_ref:De_Lijn beside the route_ref of another.
                let Some(stop) = live(self.data, *target) else { return false };
                let mut refs = stop.tags.iter().filter(|(k, _)| k == "route_ref" || k.starts_with("route_ref:")).peekable();
                refs.peek().is_some() && !refs.any(|(_, refs)| refs.split([';', ',']).any(|r| plain(r) == own))
            })
            .map(|(slot, _)| slot)
            .collect();
        if !lacking.is_empty() {
            let mut finding = self.finding(23, Level::Other, lacking, "The route_ref of a stop doesn't have the route's ref");
            finding.detail = tag(self.object, "ref").unwrap_or_default().to_owned();
            out.push(finding);
        }
        let masters: BTreeSet<ObjectId> = self.data.parents(self.object.id()).map(|p| p.parent).collect();
        for master in masters.into_iter().filter_map(|m| live(self.data, m)).filter(|m| is(m, "type", "route_master")) {
            let differs = |a: Option<&str>, b: Option<&str>| matches!((a, b), (Some(a), Some(b)) if plain(a) != plain(b));
            // 43b runs in the line 43.
            let variant = |r: &str| {
                own.strip_prefix(r).is_some_and(|rest| r.ends_with(|c: char| c.is_ascii_digit()) && rest.chars().all(char::is_alphabetic))
            };
            let mut keys: Vec<&str> = vec![];
            if differs(tag(self.object, "route"), tag(master, "route_master")) {
                keys.push("route");
            }
            if tag(master, "ref").map(plain).is_some_and(|r| !r.is_empty() && r != own && !variant(&r)) {
                keys.push("ref");
            }
            let refs = self.object.tags.iter().filter(|(k, _)| k.starts_with("ref:"));
            keys.extend(refs.filter(|(k, v)| differs(Some(v), tag(master, k))).map(|(k, _)| k.as_str()));
            if let (false, ObjectId::Relation(id)) = (keys.is_empty(), master.id()) {
                let mut finding = self.finding(37, Level::Warning, vec![], "Route in the route_master of another line");
                finding.detail = format!("relation {id}: {}", keys.join(", "));
                out.push(finding);
            }
        }
    }
}

fn misplaced(passes: &[Vec<f64>]) -> usize {
    in_order(passes, SLACK).iter().zip(passes).filter(|(kept, p)| kept.is_none() && !p.is_empty()).count()
}

fn open(way: &Way<'_>, direction: Direction, mode: Mode) -> bool {
    passage(way.object, mode).get(direction).open()
}

/// What stands beside the road: the platform when there is one.
pub(crate) fn ground(evidence: Evidence<'_>) -> ObjectId {
    match evidence {
        Evidence::Stop(s) | Evidence::Platform(s) => s.member.target,
        Evidence::Pair { platform, .. } => platform.member.target,
    }
}

#[cfg(test)]
mod tests {
    use crate::check::{Options, Report, check};
    use rustgis_data::osm::{model::*, xml};
    use rustgis_osm_editor::edit::Editor;

    /// Ways 1 to 5 east along one street, nodes 1 to 6 some 111 m apart, platforms 11 to 15 beside
    /// the middle of each, a spur 6 at node 3 and a route over `members`.
    fn street(members: &str, more: &str) -> Result<xml::Document, String> {
        let mut text = String::from("<osm version='0.6'>");
        for n in 1..=6 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        text += "<node id='7' lat='0.001' lon='0.003'/>";
        for n in 1..=5 {
            text += &format!(
                "<node id='1{n}' lat='0.0001' lon='0.00{n}5'><tag k='public_transport' v='platform'/><tag k='name' v='S{n}'/></node>"
            );
            text += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/></way>", n + 1);
        }
        text += "<way id='6'><nd ref='3'/><nd ref='7'/><tag k='highway' v='primary'/></way><relation id='9'>";
        for m in members.split(' ') {
            let (kind, role) = if m.len() == 2 { ("node", "platform") } else { ("way", "") };
            text += &format!("<member type='{kind}' ref='{m}' role='{role}'/>");
        }
        text += &format!(
            "<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='ref' v='43b'/><tag k='public_transport:version' v='2'/>{more}</osm>"
        );
        xml::read(text.as_bytes()).map_err(|e| e.to_string())
    }

    fn report(data: &Snapshot) -> Result<Report, String> {
        check(data, None, Options { ends: false, ..Options::default() }, &|| true).ok_or("stopped".into())
    }

    fn members(data: &Snapshot) -> String {
        let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(9)).map(|o| &o.element) else { return String::new() };
        let ids = members.iter().map(|m| xml::identity(m.target).1.to_string());
        ids.collect::<Vec<_>>().join(" ")
    }

    /// The tests that report, the members after the first fix, and that nothing is left then.
    fn fixed(before: &str, more: &str, tests: &[u8], after: &str) -> Result<(), String> {
        let doc = street(before, more)?;
        let old = xml::write(&doc).map_err(|e| e.to_string())?;
        let found = report(&doc.snapshot)?;
        assert_eq!(found.findings.iter().map(|f| f.test).collect::<Vec<_>>(), tests, "{before}: {found:?}");
        let fix = found.findings.first().and_then(|f| f.fix.clone()).ok_or("no fix")?;
        let mut editor = Editor::new(doc)?;
        editor.apply(fix.edits(&editor.document().snapshot)?)?;
        assert_eq!(members(&editor.document().snapshot), after, "{before}");
        assert_eq!(report(&editor.document().snapshot)?.findings, [], "{before}");
        assert!(editor.undo());
        assert_eq!(xml::write(editor.document()).map_err(|e| e.to_string())?, old);
        Ok(())
    }

    const END: &str = "</relation>";

    #[test]
    fn each_fault_of_order_is_found_and_put_right() -> Result<(), String> {
        for good in ["11 13 15 1 2 3 4 5", "15 13 11 5 4 3 2 1", "11 15 1 2 6 6 3 4 5"] {
            assert_eq!(report(&street(good, END)?.snapshot)?.findings, [], "{good}");
        }
        // Sorting, with the stops telling which end is first.
        fixed("11 13 15 1 2 4 3 5", END, &[4], "11 13 15 1 2 3 4 5")?;
        fixed("11 13 15 4 2 5 1 3", END, &[4], "11 13 15 1 2 3 4 5")?;
        fixed("15 13 11 1 3 2 4 5", END, &[4], "15 13 11 5 4 3 2 1")?;
        let tag = "<tag k='fixme:relation' v='order members'/></relation>";
        fixed("11 15 1 3 2 4 5", tag, &[4, 18], "11 15 1 2 3 4 5")?;
        fixed("11 15 1 2 3 4 5", tag, &[18], "11 15 1 2 3 4 5")?;
        // A way missing, and one too many.
        fixed("11 15 1 2 4 5", END, &[20], "11 15 1 2 3 4 5")?;
        fixed("11 15 1 2 6 3 4 5", END, &[33], "11 15 1 2 3 4 5")?;
        // Stops out of order, and past the end of the ways.
        fixed("11 14 13 15 1 2 3 4 5", END, &[34], "11 13 14 15 1 2 3 4 5")?;
        fixed("11 13 15 1 2 3 4", END, &[32], "11 13 15 1 2 3 4 5")?;
        Ok(())
    }

    #[test]
    fn a_gap_between_two_stops_takes_the_ways_of_another_route_or_the_roads() -> Result<(), String> {
        // Two ways are missing: over the loaded roads.
        fixed("11 15 1 2 5", END, &[11], "11 15 1 2 3 4 5")?;
        // Another route goes by way of 7 between the same stops.
        let road = "<node id='8' lat='0.001' lon='0.0045'/><way id='7'><nd ref='3'/><nd ref='8'/><tag k='highway' v='primary'/></way><way id='8'><nd ref='8'/><nd ref='5'/><tag k='highway' v='primary'/></way>";
        let other = |id: i64, ways: &str| {
            let ways: String = ways.split(' ').map(|w| format!("<member type='way' ref='{w}' role=''/>")).collect();
            format!(
                "<relation id='{id}'><member type='node' ref='11' role='platform'/><member type='node' ref='15' role='platform'/>{ways}<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='ref' v='{id}'/><tag k='public_transport:version' v='2'/></relation>"
            )
        };
        let same = other(30, "1 2 3 4 5");
        fixed("11 15 1 2 5", &format!("</relation>{same}"), &[11], "11 15 1 2 3 4 5")?;
        let doc = street("11 15 1 2 5", &format!("</relation>{road}{same}{}{}", other(31, "1 2 7 8 5"), other(32, "1 2 7 8 5")))?;
        let found = report(&doc.snapshot)?.findings;
        let twelve: Vec<_> = found.iter().filter(|f| f.about == ObjectId::Relation(9)).collect();
        assert_eq!(twelve.iter().map(|f| f.test).collect::<Vec<_>>(), [12], "{found:?}");
        assert_eq!(twelve[0].choices.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["31, 32", "30"]);
        assert_eq!(twelve[0].detail, "S1 → S5");
        assert!(twelve[0].fix.is_none());
        let mut editor = Editor::new(doc)?;
        editor.apply(twelve[0].choices[0].1.edits(&editor.document().snapshot)?)?;
        assert_eq!(members(&editor.document().snapshot), "11 15 1 2 7 8 5");
        // Nothing leads there.
        let alone = "</relation><node id='40' lat='1' lon='1'/><node id='41' lat='1' lon='1.001'/><way id='40'><nd ref='40'/><nd ref='41'/><tag k='highway' v='primary'/></way>";
        let found = report(&street("11 15 1 2 40 40 40 5", alone)?.snapshot)?.findings;
        assert!(found.iter().all(|f| f.test != 13), "a way round by the roads: {found:?}");
        Ok(())
    }

    #[test]
    fn a_stop_where_two_ways_meet_keeps_its_own_way() -> Result<(), String> {
        // The second stop is on the last way of the gap in the other routes, and here on the way after it.
        let mut text = String::from("<osm version='0.6'>");
        for n in 1..=7 {
            let lat = if n == 7 { 0.001 } else { 0. };
            text += &format!("<node id='{n}' lat='{lat}' lon='0.00{n}'><tag k='name' v='S{n}'/></node>");
        }
        for (id, a, b) in [(1, 1, 2), (2, 2, 3), (3, 3, 4), (4, 4, 5), (5, 5, 6), (6, 2, 7), (7, 7, 4)] {
            text += &format!("<way id='{id}'><nd ref='{a}'/><nd ref='{b}'/><tag k='highway' v='primary'/></way>");
        }
        for (id, ways) in [(9, "1 4 5"), (10, "1 2 3 4 5"), (11, "1 6 7 4 5"), (12, "1 6 7 4 5")] {
            let stops: String = [2, 4, 6].map(|n| format!("<member type='node' ref='{n}' role='stop'/>")).concat();
            let ways: String = ways.split(' ').map(|w| format!("<member type='way' ref='{w}' role=''/>")).collect();
            text += &format!(
                "<relation id='{id}'>{stops}{ways}<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='ref' v='{id}'/><tag k='public_transport:version' v='2'/></relation>"
            );
        }
        text += "</osm>";
        let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
        let found = report(&doc.snapshot)?.findings;
        let gap: Vec<_> = found.iter().filter(|f| f.about == ObjectId::Relation(9) && f.test == 12).collect();
        assert_eq!(gap.len(), 1, "{found:?}");
        assert_eq!(gap[0].choices.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["11, 12", "10"]);
        for (choice, after) in gap[0].choices.iter().zip(["2 4 6 1 6 7 4 5", "2 4 6 1 2 3 4 5"]) {
            let mut editor = Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)?;
            editor.apply(choice.1.edits(&editor.document().snapshot)?)?;
            assert_eq!(members(&editor.document().snapshot), after);
        }
        Ok(())
    }

    #[test]
    fn what_cannot_be_put_right_has_no_fix() -> Result<(), String> {
        for (members, tests) in [("11 12 14 15 5 4 3 2 1", &[36][..]), ("12 14 1 2 3 4", &[22]), ("13 15 1 2 3 4 5", &[22])] {
            let found = report(&street(members, END)?.snapshot)?.findings;
            assert_eq!(found.iter().map(|f| f.test).collect::<Vec<_>>(), tests, "{members}: {found:?}");
            assert!(found.iter().all(|f| f.fix.is_none()));
        }
        Ok(())
    }

    #[test]
    fn a_stop_has_the_ref_in_any_of_its_route_refs() -> Result<(), String> {
        for (tags, tests) in [
            ("", &[][..]),
            ("<tag k='route_ref' v='21;43B'/>", &[]),
            ("<tag k='route_ref' v='21'/>", &[23]),
            // Two operators: the route is one of the second.
            ("<tag k='route_ref' v='21'/><tag k='route_ref:De_Lijn' v='7;43b'/>", &[]),
            ("<tag k='route_ref:De_Lijn' v='43b'/>", &[]),
            ("<tag k='route_ref:De_Lijn' v='7'/>", &[23]),
            // Not a list of refs of this stop.
            ("<tag k='route_reference' v='7'/>", &[]),
        ] {
            let text = xml::write(&street("11 15 1 2 3 4 5", END)?).map_err(|e| e.to_string())?;
            let text = String::from_utf8(text).map_err(|e| e.to_string())?;
            let with = text.replacen("<tag k=\"name\" v=\"S1\"/>", &format!("<tag k='name' v='S1'/>{tags}"), 1);
            assert!(tags.is_empty() || with != text, "{text}");
            let found = report(&xml::read(with.as_bytes()).map_err(|e| e.to_string())?.snapshot)?.findings;
            assert_eq!(found.iter().map(|f| f.test).collect::<Vec<_>>(), tests, "{tags}");
            assert!(found.iter().all(|f| f.level == crate::check::Level::Other), "{tags}");
        }
        Ok(())
    }

    #[test]
    fn the_line_of_a_route_and_twins() -> Result<(), String> {
        let master = |tags: &str| {
            format!(
                "</relation><relation id='10'><member type='relation' ref='9' role=''/><tag k='type' v='route_master'/>{tags}</relation>"
            )
        };
        for (tags, tests) in [
            ("<tag k='ref' v='43'/><tag k='route_master' v='bus'/>", &[][..]),
            ("<tag k='ref' v='4'/>", &[37]),
            ("<tag k='ref' v='43b'/><tag k='route_master' v='tram'/>", &[37]),
        ] {
            let found = report(&street("11 15 1 2 3 4 5", &master(tags))?.snapshot)?.findings;
            assert_eq!(found.iter().map(|f| f.test).collect::<Vec<_>>(), tests, "{tags}");
        }
        let walk = |id: i64, way: i64| {
            format!(
                "<relation id='{id}'><member type='way' ref='{way}' role=''/><tag k='type' v='route'/><tag k='route' v='foot'/></relation>"
            )
        };
        for (way, tests) in [(1, &[31][..]), (2, &[])] {
            let found = report(&street("11 15 1 2 3 4 5", &format!("</relation>{}{}", walk(20, 1), walk(21, way)))?.snapshot)?.findings;
            assert_eq!(found.iter().map(|f| f.test).collect::<Vec<_>>(), tests);
        }
        Ok(())
    }

    #[test]
    fn the_ends_are_optional() -> Result<(), String> {
        let doc = street("11 15 1 2 3 4 5", END)?;
        let found = check(&doc.snapshot, None, Options::default(), &|| true).ok_or("stopped")?.findings;
        assert_eq!(found.iter().map(|f| f.test).collect::<Vec<_>>(), [6, 6]);
        Ok(())
    }
}
