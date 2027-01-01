//! Gaps between two stops: how other routes and the loaded roads get from the one to the other.
use crate::check::{Finding, Fix, Level, Route, is, live, placed, sources, tag};
use crate::travel::{Way, follow, travel};
use rustgis_data::osm::model::{Element, Member, ObjectId};
use rustgis_data::osm::pt::{Limits, Placed, Spot, path};
use std::collections::{BTreeMap, BTreeSet};

/// As many as have a number key in PT Assistant.
const CHOICES: usize = 5;
/// A detour longer than this between two stops isn't proposed.
const LIMITS: Limits = Limits { metres: 10_000., pieces: 20_000 };

/// The way, by position, each visit is at: the first at or after that of the visit before.
fn stations(ways: &[Way<'_>], places: &[Placed]) -> Vec<Option<usize>> {
    let mut from = 0;
    places
        .iter()
        .map(|placed| {
            let slots: BTreeSet<usize> = placed.places.iter().filter_map(|p| p.slot).collect();
            let at = from + ways.get(from..)?.iter().position(|w| slots.contains(&w.slot))?;
            from = at;
            Some(at)
        })
        .collect()
}

impl Route<'_> {
    /// Reports each stretch between two stops that has one of these gaps.
    pub(crate) fn legs(&self, gaps: &[usize], go: &dyn Fn() -> bool, out: &mut Vec<Finding>) {
        let ways = &self.travel.ways;
        let at = stations(ways, &self.places);
        let mut seen = BTreeSet::new();
        for &gap in gaps {
            let from = at.iter().enumerate().rev().find_map(|(v, at)| at.filter(|at| *at < gap).map(|at| (v, at)));
            let to = at.iter().enumerate().find_map(|(v, at)| at.filter(|at| *at >= gap).map(|at| (v, at)));
            let (Some((a, start)), Some((b, end))) = (from, to) else {
                // Before the first stop or after the last there is nothing to go by.
                let slots = [gap.checked_sub(1), Some(gap)].into_iter().flatten().filter_map(|i| ways.get(i)).map(|w| w.slot).collect();
                out.push(self.finding(13, Level::Warning, slots, "Gap in the route, without an automatic fix"));
                continue;
            };
            if !seen.insert((start, end)) || !go() {
                continue;
            }
            let mut found: BTreeMap<Vec<i64>, BTreeSet<String>> = BTreeMap::new();
            for (ids, name) in self.elsewhere(a, b, go) {
                found.entry(ids).or_default().insert(name);
            }
            let mut choices: Vec<(String, Fix)> = vec![];
            // The variant most routes take first.
            let mut order: Vec<_> = found.into_iter().collect();
            order.sort_by_key(|(ids, names)| (std::cmp::Reverse(names.len()), ids.len()));
            for (ids, names) in order {
                if let Some(fix) = self.joined(start, end, &ids, "Takes the ways another route has between these stops") {
                    choices.push((names.into_iter().collect::<Vec<_>>().join(", "), fix));
                }
            }
            if choices.is_empty() {
                // From where the route breaks off, which keeps the ways it has; else from stop to stop.
                let what = "Takes the shortest way over the loaded roads";
                let across = self.across(gap, go).and_then(|(ids, m)| Some((m, self.replaced(gap - 1, gap, &ids, what)?)));
                let whole = || self.by_road(a, b, start, end, go).and_then(|(ids, m)| Some((m, self.replaced(start, end, &ids, what)?)));
                choices.extend(across.or_else(whole).map(|(metres, fix)| (format!("{metres:.0} m"), fix)));
            }
            choices.truncate(CHOICES);
            let slots = ways.iter().take(end + 1).skip(start).map(|w| w.slot).collect();
            let (test, text) = match choices.len() {
                0 => (13, "Problem between two stops, without an automatic fix"),
                1 => (11, "Problem between two stops, with one automatic fix"),
                _ => (12, "Problem between two stops, with several fixes to choose from"),
            };
            let mut finding = self.finding(test, Level::Warning, slots, text);
            finding.detail = [a, b].map(|v| self.stop_name(v)).join(" → ");
            if choices.len() == 1 {
                finding.fix = choices.pop().map(|(_, fix)| fix);
            }
            finding.choices = choices;
            out.push(finding);
        }
    }

    fn stop_name(&self, visit: usize) -> String {
        let targets = self.stops.visits.get(visit).map(sources).unwrap_or_default();
        targets.iter().find_map(|(_, t)| live(self.data, *t).and_then(|o| tag(o, "name"))).unwrap_or("?").to_owned()
    }

    /// The ways of other routes of the same kind from one stop to the next, with the route's ref.
    fn elsewhere(&self, a: usize, b: usize, go: &dyn Fn() -> bool) -> Vec<(Vec<i64>, String)> {
        let targets =
            |v: usize| -> BTreeSet<ObjectId> { self.stops.visits.get(v).map(sources).into_iter().flatten().map(|s| s.1).collect() };
        // The stops between them have no way here; the other route needs the same.
        let wanted: Vec<BTreeSet<ObjectId>> = (a..=b).map(targets).collect();
        let kind = tag(self.object, "route");
        let routes: BTreeSet<i64> = (wanted.first().into_iter().flatten())
            .flat_map(|t| self.data.parents(*t))
            .filter_map(|p| if let ObjectId::Relation(id) = p.parent { Some(id) } else { None })
            .filter(|id| {
                *id != self.id
                    && live(self.data, ObjectId::Relation(*id)).is_some_and(|o| is(o, "type", "route") && tag(o, "route") == kind)
            })
            .collect();
        let mut found = vec![];
        for id in routes {
            if !go() {
                break;
            }
            let Ok((stops, places)) = placed(self.data, id) else {
                self.unread.borrow_mut().insert(id);
                continue;
            };
            let there = travel(self.data, &stops, self.mode);
            let at = stations(&there.ways, &places);
            let visits: Vec<BTreeSet<ObjectId>> = stops.visits.iter().map(|v| sources(v).iter().map(|s| s.1).collect()).collect();
            for (v, visits) in visits.windows(wanted.len()).enumerate() {
                let same = visits.iter().zip(&wanted).all(|(there, here)| !there.is_disjoint(here));
                let (Some(Some(start)), Some(Some(end))) = (at.get(v), at.get(v + wanted.len() - 1)) else { continue };
                if same && !there.gaps.iter().any(|g| g > start && g <= end) {
                    let ids = there.ways.get(*start..=*end).unwrap_or_default().iter().map(|w| w.id).collect();
                    let name =
                        live(self.data, ObjectId::Relation(id)).and_then(|o| tag(o, "ref")).map_or_else(|| id.to_string(), str::to_owned);
                    found.push((ids, name));
                }
            }
        }
        found
    }

    /// The ways before and after a gap, with the shortest path over the loaded roads between them.
    fn across(&self, gap: usize, go: &dyn Fn() -> bool) -> Option<(Vec<i64>, f64)> {
        let (before, after) = (self.travel.ways.get(gap.checked_sub(1)?)?, self.travel.ways.get(gap)?);
        // Without a known direction, as for a way on its own, from either end.
        let ends = |way: &Way<'_>, at: Option<usize>| -> Vec<(i64, Spot)> {
            let all = [0, way.nodes.len().saturating_sub(1)];
            let at = at.map_or(all.to_vec(), |at| vec![at]);
            at.into_iter().map(|index| (way.id, Spot { index, t: 0. })).collect()
        };
        let drive = |at: usize| self.travel.drives.get(at).copied().flatten();
        let from = ends(before, drive(gap - 1).map(|d| d.leave));
        let to = ends(after, drive(gap).map(|d| d.enter));
        let found = path(self.data, self.mode, &from, &to, LIMITS, go).ok().filter(|p| p.breaks.is_empty())?;
        let mut ids: Vec<i64> = found.hops.iter().map(|h| h.way).collect();
        if ids.first() != Some(&before.id) {
            ids.insert(0, before.id);
        }
        if ids.last() != Some(&after.id) {
            ids.push(after.id);
        }
        Some((ids, found.metres))
    }

    /// The way over the loaded roads, from the way of one stop to that of the other.
    fn by_road(&self, a: usize, b: usize, start: usize, end: usize, go: &dyn Fn() -> bool) -> Option<(Vec<i64>, f64)> {
        let on = |v: usize, at: usize| -> Vec<(i64, Spot)> {
            let slot = self.travel.ways.get(at).map(|w| w.slot);
            self.places.get(v).into_iter().flat_map(|p| &p.places).filter(|p| p.slot == slot).map(|p| (p.way, p.spot)).collect()
        };
        let found = path(self.data, self.mode, &on(a, start), &on(b, end), LIMITS, go).ok()?;
        // A turn it may not make isn't a correction.
        found.breaks.is_empty().then(|| (found.hops.iter().map(|h| h.way).collect(), found.metres))
    }

    /// [`Self::replaced`] by the ways of another route. A stop where two ways meet can be on the one
    /// there and on the other here, so the way of either stop stays if that leaves fewer gaps.
    fn joined(&self, start: usize, end: usize, ids: &[i64], what: &'static str) -> Option<Fix> {
        let (first, last) = (self.travel.ways.get(start)?.id, self.travel.ways.get(end)?.id);
        let before = [None, Some(first)].into_iter().filter(|id| id.is_none() || *id != ids.first().copied());
        let found = before.flat_map(|before| {
            let after = [None, Some(last)].into_iter().filter(|id| id.is_none() || *id != ids.last().copied());
            after.filter_map(move |after| {
                let ids: Vec<i64> = before.into_iter().chain(ids.iter().copied()).chain(after).collect();
                self.replacing(start, end, &ids, what)
            })
        });
        // The first of those with the fewest, which adds the least.
        found.min_by_key(|(gaps, _)| *gaps).map(|(_, fix)| fix)
    }

    fn replaced(&self, start: usize, end: usize, ids: &[i64], what: &'static str) -> Option<Fix> {
        self.replacing(start, end, ids, what).map(|(_, fix)| fix)
    }

    /// How many gaps are left, and the route with `ids` in the place of the ways from `start` to `end`. `None` when that leaves as
    /// many gaps, as when a way would have to be split first.
    fn replacing(&self, start: usize, end: usize, ids: &[i64], what: &'static str) -> Option<(usize, Fix)> {
        let ways = &self.travel.ways;
        let mut new: Vec<Way<'_>> = ways.get(..start)?.to_vec();
        for id in ids {
            let object = live(self.data, ObjectId::Way(*id))?;
            let Element::Way { nodes, .. } = &object.element else { return None };
            new.push(Way { slot: 0, id: *id, nodes, object });
        }
        new.extend(ways.get(end + 1..)?);
        let gaps = follow(new, self.mode).gaps.len();
        if gaps >= self.travel.gaps.len() {
            return None;
        }
        let old: BTreeSet<usize> = ways.get(start..=end)?.iter().map(|w| w.slot).collect();
        let first = *old.first()?;
        let mut members = vec![];
        for (slot, member) in self.members.iter().enumerate() {
            if slot == first {
                members.extend(ids.iter().map(|id| Member { target: ObjectId::Way(*id), role: Some(String::new()) }));
            }
            if !old.contains(&slot) {
                members.push(member.clone());
            }
        }
        self.members_fix(what, members, false).map(|fix| (gaps, fix))
    }
}
