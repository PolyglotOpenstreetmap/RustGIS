//! The cheapest way to drive between two points over the loaded ways. See doc/PTROADS.md.
use super::near::{Spot, metres, point};
use super::pairing::{live, unique};
use super::{super::model::NodeId, *};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The longest path looked for.
    pub metres: f64,
    /// Pieces of road between two nodes looked at.
    pub pieces: usize,
}

/// One way driven in one direction, by the indices of its first and last node on the path. A path that
/// starts or ends between two nodes counts to the node beyond.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Hop {
    pub way: i64,
    pub direction: Direction,
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    pub hops: Vec<Hop>,
    pub metres: f64,
    /// Turn restrictions along ways that this path breaks: the search doesn't know them.
    pub breaks: Vec<i64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoPath {
    /// The loaded ways don't join the two points for this mode.
    Unconnected,
    /// The search met [`Limits`] first.
    Limited,
    Cancelled,
}

/// Arrived at the node at `to` of `way`, driving in `forward` order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct State {
    way: i64,
    to: usize,
    forward: bool,
}

/// How much more a metre costs where only some may drive.
const LIMITED: f64 = 3.;

struct Search<'a> {
    data: &'a Snapshot,
    mode: Mode,
    passages: HashMap<i64, Directions>,
    bans: HashMap<NodeId, Vec<Ban>>,
}

/// At a via node: from one way, not to another, or to no other.
struct Ban {
    from: i64,
    to: i64,
    only: bool,
}

/// The kind of a restriction (`no_left_turn`), if it applies to the mode.
fn restriction(o: &super::super::model::Object, mode: Mode) -> Option<&str> {
    let ty = unique(o, "type")?;
    let applies = ty == "restriction" || ty.strip_prefix("restriction:").is_some_and(|m| mode.keys().contains(&m));
    // People on foot turn as they like.
    if !applies || matches!(mode, Mode::Foot | Mode::Horse) {
        return None;
    }
    if unique(o, "except").is_some_and(|v| v.split(';').any(|m| mode.keys().contains(&m.trim()))) {
        return None;
    }
    let own = mode.keys().iter().find_map(|k| unique(o, &format!("restriction:{k}")));
    own.or_else(|| unique(o, "restriction")).filter(|v| v.starts_with("no_") || v.starts_with("only_"))
}

fn by_role(o: &super::super::model::Object, role: &str) -> Vec<ObjectId> {
    let Element::Relation { members, .. } = &o.element else { return vec![] };
    members.iter().filter(|m| m.role.as_deref() == Some(role)).map(|m| m.target).collect()
}

fn way_of(id: &ObjectId) -> Option<i64> {
    if let ObjectId::Way(w) = id { Some(*w) } else { None }
}

impl<'a> Search<'a> {
    fn nodes(&self, way: i64) -> &'a [NodeId] {
        match live(self.data, ObjectId::Way(way)).map(|o| &o.element) {
            Some(Element::Way { nodes, .. }) => nodes,
            _ => &[],
        }
    }

    /// What a metre costs along a way, `None` where the mode may not drive.
    fn cost(&mut self, way: i64, forward: bool) -> Option<f64> {
        let (data, mode) = (self.data, self.mode);
        let both = *self.passages.entry(way).or_insert_with(|| {
            let no = Passage::No(Refusal::Kind);
            live(data, ObjectId::Way(way)).map_or(Directions { forward: no, backward: no }, |o| passage(o, mode))
        });
        match if forward { both.forward } else { both.backward } {
            Passage::Yes => Some(1.),
            Passage::Limited => Some(LIMITED),
            Passage::No(_) => None,
        }
    }

    fn length(&self, way: i64, low: usize) -> Option<f64> {
        let nodes = self.nodes(way);
        Some(metres(point(self.data, *nodes.get(low)?)?, point(self.data, *nodes.get(low + 1)?)?))
    }

    fn banned(&mut self, via: NodeId, from: i64, to: i64) -> bool {
        let (data, mode) = (self.data, self.mode);
        let bans = self.bans.entry(via).or_insert_with(|| {
            let mut bans = vec![];
            for at in data.parents(ObjectId::Node(via)) {
                let Some(o) = live(data, at.parent).filter(|o| matches!(o.element, Element::Relation { .. })) else { continue };
                let Some(kind) = restriction(o, mode) else { continue };
                if by_role(o, "via") != [ObjectId::Node(via)] {
                    continue;
                }
                for from in by_role(o, "from").iter().filter_map(way_of) {
                    for to in by_role(o, "to").iter().filter_map(way_of) {
                        bans.push(Ban { from, to, only: kind.starts_with("only_") });
                    }
                }
            }
            bans
        });
        // Several `only_` at one node allow each of their ways.
        let mut only = bans.iter().filter(|b| b.only && b.from == from).peekable();
        (only.peek().is_some() && !only.any(|b| b.to == to)) || bans.iter().any(|b| !b.only && b.from == from && b.to == to)
    }

    /// Restrictions whose via is one or more ways that `ways` drives from, along and to in a row.
    fn broken(&self, ways: &[i64]) -> Vec<i64> {
        let mut broken = std::collections::BTreeSet::new();
        for (i, from) in ways.iter().enumerate() {
            for at in self.data.parents(ObjectId::Way(*from)) {
                let ObjectId::Relation(id) = at.parent else { continue };
                let Some(o) = live(self.data, at.parent) else { continue };
                let Some(kind) = restriction(o, self.mode) else { continue };
                let via: Vec<i64> = by_role(o, "via").iter().filter_map(way_of).collect();
                if via.is_empty() || !by_role(o, "from").contains(&ObjectId::Way(*from)) {
                    continue;
                }
                let rest = &ways[i + 1..];
                let along = rest.len() > via.len() && rest[..via.len()].iter().all(|w| via.contains(w));
                let to = along && by_role(o, "to").contains(&ObjectId::Way(rest[via.len()]));
                if along && to != kind.starts_with("only_") {
                    broken.insert(id);
                }
            }
        }
        broken.into_iter().collect()
    }
}

/// A distance that sorts. Distances here are never NaN.
#[derive(Clone, Copy, PartialEq)]
struct Cost(f64);
impl Eq for Cost {}
impl PartialOrd for Cost {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Cost {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// What was reached, for how much and from where. The flag tells a goal on a piece from its end.
#[derive(Default)]
struct Reached {
    heap: BinaryHeap<Reverse<(Cost, State, bool)>>,
    best: HashMap<(State, bool), f64>,
    before: HashMap<(State, bool), Option<State>>,
    /// Something lay beyond the longest path.
    limited: bool,
}

/// Finds a path from any of `from` to any of `to`, each a way and a spot on it. `go` is asked now and
/// then whether to carry on.
pub fn path(
    data: &Snapshot,
    mode: Mode,
    from: &[(i64, Spot)],
    to: &[(i64, Spot)],
    limits: Limits,
    go: &dyn Fn() -> bool,
) -> Result<Path, NoPath> {
    let mut search = Search { data, mode, passages: HashMap::new(), bans: HashMap::new() };
    // A spot at a node is at that node on every way through it.
    let spread = |ends: &[(i64, Spot)]| {
        let mut all: Vec<(i64, Spot)> = vec![];
        for &(way, spot) in ends {
            all.push((way, spot));
            if spot.t == 0.
                && let Some(node) = search.nodes(way).get(spot.index)
            {
                all.extend(
                    data.parents(ObjectId::Node(*node)).filter_map(|at| Some((way_of(&at.parent)?, Spot { index: at.position, t: 0. }))),
                );
            }
        }
        all
    };
    let (starts, ends) = (spread(from), spread(to));
    if starts.iter().any(|s| ends.iter().any(|e| s == e)) {
        return Ok(Path { hops: vec![], metres: 0., breaks: vec![] });
    }
    let mut goals: HashMap<(i64, usize), Vec<f64>> = HashMap::new();
    for (way, spot) in ends {
        // At a node: the end of the piece before it, and the start of the piece after.
        if spot.t == 0. {
            if let Some(before) = spot.index.checked_sub(1) {
                goals.entry((way, before)).or_default().push(1.);
            }
            goals.entry((way, spot.index)).or_default().push(0.);
        } else {
            goals.entry((way, spot.index)).or_default().push(spot.t);
        }
    }

    let mut reached = Reached::default();
    let mut pieces = 0usize;
    // Drives the piece of `way` that starts at `low`, from `at` of it on, and offers its end, and any goal
    // on it.
    let drive =
        |search: &mut Search<'_>, reached: &mut Reached, spent: f64, way: i64, low: usize, forward: bool, at: f64, prior: Option<State>| {
            let (Some(cost), Some(length)) = (search.cost(way, forward), search.length(way, low)) else { return };
            let state = State { way, to: if forward { low + 1 } else { low }, forward };
            let mut offer = |share: f64, goal: bool| {
                let total = spent + share * length * cost;
                // The limit is on the cost, which is never less than the length.
                if total > limits.metres {
                    reached.limited = true;
                } else if reached.best.get(&(state, goal)).is_none_or(|b| total < *b) {
                    reached.best.insert((state, goal), total);
                    reached.before.insert((state, goal), prior);
                    reached.heap.push(Reverse((Cost(total), state, goal)));
                }
            };
            for t in goals.get(&(way, low)).into_iter().flatten() {
                let share = if forward { t - at } else { at - t };
                if share > 0. {
                    offer(share, true);
                }
            }
            offer(if forward { 1. - at } else { at }, false);
        };
    for (way, spot) in starts {
        let last = search.nodes(way).len().saturating_sub(1);
        if spot.index < last {
            drive(&mut search, &mut reached, 0., way, spot.index, true, spot.t, None);
        }
        if spot.t > 0. {
            drive(&mut search, &mut reached, 0., way, spot.index, false, spot.t, None);
        } else if spot.index > 0 && spot.index <= last {
            drive(&mut search, &mut reached, 0., way, spot.index - 1, false, 1., None);
        }
    }
    let mut found = None;
    while let Some(Reverse((Cost(spent), state, goal))) = reached.heap.pop() {
        if goal {
            found = Some(state);
            break;
        }
        // Reached for less since it was put on the heap.
        if reached.best.get(&(state, false)).is_some_and(|b| spent > *b) {
            continue;
        }
        pieces += 1;
        if pieces.is_multiple_of(1024) && !go() {
            return Err(NoPath::Cancelled);
        }
        if pieces > limits.pieces {
            return Err(NoPath::Limited);
        }
        let Some(&node) = search.nodes(state.way).get(state.to) else { continue };
        for at in data.parents(ObjectId::Node(node)) {
            let ObjectId::Way(way) = at.parent else { continue };
            let last = search.nodes(way).len().saturating_sub(1);
            for forward in [true, false] {
                // Not back along the way it came on.
                if way == state.way && forward != state.forward {
                    continue;
                }
                let low = if forward { at.position } else { at.position.wrapping_sub(1) };
                if low >= last || (way != state.way && search.banned(node, state.way, way)) {
                    continue;
                }
                drive(&mut search, &mut reached, spent, way, low, forward, if forward { 0. } else { 1. }, Some(state));
            }
        }
    }
    let Some(end) = found else { return Err(if reached.limited { NoPath::Limited } else { NoPath::Unconnected }) };
    let mut states = vec![end];
    let mut prior = reached.before.get(&(end, true)).copied().flatten();
    while let Some(state) = prior {
        states.push(state);
        prior = reached.before.get(&(state, false)).copied().flatten();
    }
    states.reverse();
    let mut hops: Vec<Hop> = vec![];
    for s in states {
        let from = if s.forward { s.to - 1 } else { s.to + 1 };
        let direction = if s.forward { Direction::Forward } else { Direction::Backward };
        match hops.last_mut() {
            Some(h) if h.way == s.way && h.direction == direction && h.to == from => h.to = s.to,
            _ => hops.push(Hop { way: s.way, direction, from, to: s.to }),
        }
    }
    // The cost weighs limited roads, so the length is measured again: whole pieces, less what is beyond the ends.
    let whole: f64 = hops
        .iter()
        .flat_map(|h| (h.from.min(h.to)..h.from.max(h.to)).map(|low| (h.way, low)))
        .filter_map(|(w, low)| search.length(w, low))
        .sum();
    let beyond = |ends: &[(i64, Spot)], way: i64, low: usize, start: bool, forward: bool| {
        let t = ends.iter().find(|(w, s)| *w == way && s.index == low && s.t > 0.).map(|(_, s)| s.t)?;
        Some(if start == forward { t } else { 1. - t })
    };
    let mut cut = 0.;
    if let (Some(a), Some(b)) = (hops.first(), hops.last()) {
        // The piece the path starts or ends on.
        let low = |h: &Hop, start: bool| match (h.direction, start) {
            (Direction::Forward, true) => h.from,
            (Direction::Backward, true) => h.from - 1,
            (Direction::Forward, false) => h.to - 1,
            (Direction::Backward, false) => h.to,
        };
        for (h, ends, start) in [(a, from, true), (b, to, false)] {
            let forward = h.direction == Direction::Forward;
            let piece = low(h, start);
            cut += beyond(ends, h.way, piece, start, forward).unwrap_or(0.) * search.length(h.way, piece).unwrap_or(0.);
        }
    }
    let ways: Vec<i64> = hops.iter().map(|h| h.way).collect();
    Ok(Path { metres: whole - cut, breaks: search.broken(&ways), hops })
}

#[cfg(test)]
mod tests {
    use super::super::super::xml;
    use super::*;

    const ANY: Limits = Limits { metres: 1e6, pieces: 100_000 };

    /// A square of 111 m sides on the equator, with a tail east of it:
    /// `4-3`
    /// `1-2-5`
    fn town(ways: &str, extra: &str) -> Result<xml::Document, String> {
        let nodes = [(1, 0, 0), (2, 0, 1), (3, 1, 1), (4, 1, 0), (5, 0, 2)]
            .map(|(id, lat, lon)| format!("<node id='{id}' lat='0.00{lat}' lon='0.00{lon}'/>"))
            .concat();
        let ways: String = ways
            .split('|')
            .filter_map(|w| {
                let (id, rest) = w.trim().split_once(':')?;
                let (refs, tags) = rest.split_once(' ').unwrap_or((rest, ""));
                let refs: String = refs.split(',').map(|n| format!("<nd ref='{n}'/>")).collect();
                let tags: String = std::iter::once("highway=residential")
                    .chain(tags.split_whitespace())
                    .filter_map(|t| t.split_once('='))
                    .map(|(k, v)| format!("<tag k='{k}' v='{v}'/>"))
                    .collect();
                Some(format!("<way id='{id}'>{refs}{tags}</way>"))
            })
            .collect();
        xml::read(format!("<osm version='0.6'>{nodes}{ways}{extra}</osm>").as_bytes()).map_err(|e| e.to_string())
    }

    fn at(way: i64, index: usize) -> [(i64, Spot); 1] {
        [(way, Spot { index, t: 0. })]
    }

    fn ways(doc: &xml::Document, from: &[(i64, Spot)], to: &[(i64, Spot)]) -> Result<Vec<i64>, NoPath> {
        path(&doc.snapshot, Mode::Bus, from, to, ANY, &|| true).map(|p| p.hops.iter().map(|h| h.way).collect())
    }

    const SQUARE: &str = "12:1,2|23:2,3|34:3,4|41:4,1|25:2,5";

    #[test]
    fn oneways_send_it_round() -> Result<(), String> {
        let doc = town(SQUARE, "")?;
        assert_eq!(ways(&doc, &at(12, 0), &at(25, 1)), Ok(vec![12, 25]));
        let doc = town(&SQUARE.replace("12:1,2", "12:1,2 oneway=-1"), "")?;
        let found = path(&doc.snapshot, Mode::Bus, &at(12, 0), &at(25, 1), ANY, &|| true).map_err(|e| format!("{e:?}"))?;
        let hop = |way, direction, from, to| Hop { way, direction, from, to };
        let (f, b) = (Direction::Forward, Direction::Backward);
        assert_eq!(found.hops, [hop(41, b, 1, 0), hop(34, b, 1, 0), hop(23, b, 1, 0), hop(25, f, 0, 1)]);
        assert!((found.metres - 444.8).abs() < 0.5, "{}", found.metres);
        // Nothing leads back out of a dead end, and turning round isn't proposed.
        assert_eq!(ways(&town("12:1,2|25:2,5 oneway=yes", "")?, &at(25, 1), &at(12, 0)), Err(NoPath::Unconnected));
        Ok(())
    }

    #[test]
    fn limited_roads_are_a_last_resort() -> Result<(), String> {
        // Two roads side by side.
        let twice = town("12:1,2 access=private|60:1,2|25:2,5", "")?;
        assert_eq!(ways(&twice, &at(12, 0), &at(25, 1)), Ok(vec![60, 25]));
        let only = town("12:1,2 access=private|25:2,5", "")?;
        assert_eq!(ways(&only, &at(12, 0), &at(25, 1)), Ok(vec![12, 25]));
        let closed = town("12:1,2 access=no|25:2,5", "")?;
        assert_eq!(ways(&closed, &at(12, 0), &at(25, 1)), Err(NoPath::Unconnected));
        Ok(())
    }

    #[test]
    fn starts_and_ends_between_nodes_on_the_same_way_too() -> Result<(), String> {
        let doc = town(SQUARE, "")?;
        let on = |way, t| [(way, Spot { index: 0, t })];
        let found = path(&doc.snapshot, Mode::Bus, &on(12, 0.25), &on(12, 0.75), ANY, &|| true).map_err(|e| format!("{e:?}"))?;
        assert_eq!(found.hops, [Hop { way: 12, direction: Direction::Forward, from: 0, to: 1 }]);
        assert!((found.metres - 55.6).abs() < 0.2, "{}", found.metres);
        let found = path(&doc.snapshot, Mode::Bus, &on(12, 0.75), &on(25, 0.5), ANY, &|| true).map_err(|e| format!("{e:?}"))?;
        assert!((found.metres - 83.4).abs() < 0.2, "{}", found.metres);
        // Backwards on a oneway: all the way round.
        let doc = town(&SQUARE.replace("12:1,2", "12:1,2 oneway=yes"), "")?;
        let found = path(&doc.snapshot, Mode::Bus, &on(12, 0.75), &on(12, 0.25), ANY, &|| true).map_err(|e| format!("{e:?}"))?;
        assert_eq!(found.hops.iter().map(|h| h.way).collect::<Vec<_>>(), [12, 23, 34, 41, 12]);
        assert!((found.metres - 389.2).abs() < 0.5, "{}", found.metres);
        assert_eq!(ways(&doc, &at(12, 1), &at(25, 0)), Ok(vec![]), "the same node");
        Ok(())
    }

    fn rule(kind: &str, via: &str, tags: &str) -> String {
        format!(
            "<relation id='7'><member type='way' ref='12' role='from'/>{via}<member type='way' ref='25' role='to'/>
            <tag k='type' v='restriction'/><tag k='restriction' v='{kind}'/>{tags}</relation>"
        )
    }

    #[test]
    fn turn_restrictions_hold_for_whom_they_are_meant() -> Result<(), String> {
        let via = "<member type='node' ref='2' role='via'/>";
        let go = |rule: String| town(SQUARE, &rule).map(|doc| ways(&doc, &at(12, 0), &at(25, 1)));
        let round = Ok(vec![41, 34, 23, 25]);
        assert_eq!(go(rule("no_straight_on", via, ""))?, round);
        assert_eq!(go(rule("no_straight_on", via, "<tag k='except' v='psv;bicycle'/>"))?, Ok(vec![12, 25]));
        assert_eq!(go(rule("only_straight_on", via, ""))?, Ok(vec![12, 25]));
        assert_eq!(go(rule("only_right_turn", via, "").replace("'25' role='to'", "'23' role='to'"))?, round);
        let hgv = rule("no_straight_on", via, "").replace("k='type' v='restriction'", "k='type' v='restriction:hgv'");
        assert_eq!(go(hgv)?, Ok(vec![12, 25]));
        Ok(())
    }

    #[test]
    fn a_restriction_along_a_way_is_told_of() -> Result<(), String> {
        let along = |kind: &str| {
            let rule = rule(kind, "<member type='way' ref='23' role='via'/>", "").replace("'25' role='to'", "'34' role='to'");
            let doc = town("12:1,2|23:2,3|34:3,4", &rule)?;
            let found = path(&doc.snapshot, Mode::Bus, &at(12, 0), &at(34, 1), ANY, &|| true).map_err(|e| format!("{e:?}"))?;
            assert_eq!(found.hops.len(), 3);
            Ok::<_, String>(found.breaks)
        };
        assert_eq!((along("no_u_turn")?, along("only_straight_on")?), (vec![7], vec![]));
        Ok(())
    }

    #[test]
    fn a_loop_is_driven_out_and_back_and_limits_are_named() -> Result<(), String> {
        // Out along 25, round the loop at 2, back along 25.
        let doc = town("25:5,2|8:2,3,4,1,2 junction=roundabout", "")?;
        let found =
            path(&doc.snapshot, Mode::Bus, &[(25, Spot { index: 0, t: 0.5 })], &at(25, 0), ANY, &|| true).map_err(|e| format!("{e:?}"))?;
        assert_eq!(found.hops.len(), 1, "straight back is the start's own choice");
        let doc = town("25:5,2|8:2,3,4,1,2 junction=roundabout|9:3,5 oneway=yes", "")?;
        assert_eq!(ways(&doc, &at(9, 0), &at(8, 3)), Ok(vec![8]));
        let short = |metres, pieces| path(&doc.snapshot, Mode::Bus, &at(25, 0), &at(8, 3), Limits { metres, pieces }, &|| true).map(|_| ());
        assert_eq!((short(100., 99), short(1e6, 1), short(1e6, 99)), (Err(NoPath::Limited), Err(NoPath::Limited), Ok(())));
        Ok(())
    }
}
