//! See doc/BUNDLESEGMENT.md. All decisions use way and node identity, never coordinates.
use super::super::model::NodeId;
use super::{pairing::live, *};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Direction {
    Forward,
    Backward,
}

type Key = (i64, Direction);

#[derive(Debug)]
pub struct Step<'a> {
    pub way: i64,
    pub direction: Direction,
    /// Original OSM order. Read in reverse for a backward traversal.
    pub nodes: &'a [NodeId],
    pub occurrences: Vec<Occurrence>,
}

#[derive(Debug)]
pub struct BundleSegment<'a> {
    pub routes: BTreeSet<i64>,
    pub steps: Vec<Step<'a>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Break {
    Missing,
    Deleted,
    Degenerate,
    Unsupported,
    Disconnected,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Placement {
    pub arrival: Option<Occurrence>,
    pub departure: Option<Occurrence>,
}

#[derive(Default, Debug)]
pub struct Network<'a> {
    pub segments: Vec<BundleSegment<'a>>,
    pub breaks: Vec<(Occurrence, Break)>,
    pub rejected: Vec<(i64, RouteError)>,
    /// All possible positions on this route, including repeated passes through a stop node.
    pub placements: BTreeMap<(i64, NodeId), Vec<Placement>>,
}

struct Way<'a> {
    id: i64,
    slot: Occurrence,
    nodes: &'a [NodeId],
    mask: u8,
}

const F: u8 = 1;
const B: u8 = 2;
impl<'a> Way<'a> {
    fn read(data: &'a Snapshot, s: Source<'_>) -> Result<Self, Break> {
        let ObjectId::Way(id) = s.member.target else { return Err(Break::Unsupported) };
        let mask = match s.member.role.as_deref().unwrap_or_default() {
            "" => F | B,
            "forward" => F,
            "backward" => B,
            _ => return Err(Break::Unsupported),
        };
        let o = live(data, s.member.target).ok_or(if s.state == State::Missing { Break::Missing } else { Break::Deleted })?;
        let Element::Way { nodes, .. } = &o.element else { return Err(Break::Unsupported) };
        if nodes.len() < 2 || nodes.iter().all(|n| *n == nodes[0]) {
            return Err(Break::Degenerate);
        }
        Ok(Self { id, slot: s.occurrence, nodes, mask })
    }
    fn end(&self, dir: u8) -> NodeId {
        self.nodes[if dir == F { self.nodes.len() - 1 } else { 0 }]
    }
    fn start(&self, dir: u8) -> NodeId {
        self.end(if dir == F { B } else { F })
    }
}

// Restrict both sides of a boundary to directions that agree on a junction.
fn compatible(a: &Way<'_>, b: &Way<'_>) -> (u8, u8) {
    let mut valid = (0, 0);
    for x in [F, B] {
        for y in [F, B] {
            if a.mask & x != 0 && b.mask & y != 0 && a.end(x) == b.start(y) {
                valid.0 |= x;
                valid.1 |= y;
            }
        }
    }
    valid
}

#[derive(Default)]
struct Links {
    slots: Vec<Occurrence>,
    prev: BTreeSet<Option<Key>>,
    next: BTreeSet<Option<Key>>,
}

fn record(run: &[&Way<'_>], links: &mut BTreeMap<Key, Links>, net: &mut Network<'_>, route: i64, stops: &BTreeSet<NodeId>) {
    let key = |w: &&Way<'_>| (w.id, if w.mask == F { Direction::Forward } else { Direction::Backward });
    for (i, w) in run.iter().enumerate() {
        let prior = i.checked_sub(1).map(|p| run[p]);
        let l = links.entry(key(w)).or_default();
        l.slots.push(w.slot);
        l.prev.insert(prior.as_ref().map(key));
        l.next.insert(run.get(i + 1).map(key));
        for at in 0..w.nodes.len() {
            let node = w.nodes[if w.mask == F { at } else { w.nodes.len() - 1 - at }];
            if !stops.contains(&node) {
                continue;
            }
            let visits = net.placements.entry((route, node)).or_default();
            if at == 0 && prior.is_some() {
                if let Some(last) = visits.last_mut() {
                    last.departure = Some(w.slot);
                }
            } else {
                visits.push(Placement { arrival: (at > 0).then_some(w.slot), departure: (at + 1 < w.nodes.len()).then_some(w.slot) });
            }
        }
    }
}

fn flush(ways: &mut Vec<Way<'_>>, links: &mut BTreeMap<Key, Links>, net: &mut Network<'_>, route: i64, stops: &BTreeSet<NodeId>) {
    // Prefix feasibility was checked while appending. Remove choices that cannot reach the end.
    for i in (1..ways.len()).rev() {
        ways[i - 1].mask = compatible(&ways[i - 1], &ways[i]).0;
    }
    let mut run = Vec::new();
    for w in ways.iter() {
        if w.mask == F | B {
            record(&run, links, net, route, stops);
            run.clear();
            net.breaks.push((w.slot, Break::Ambiguous));
        } else {
            run.push(w);
        }
    }
    record(&run, links, net, route, stops);
    ways.clear();
}

/// Build a network over exactly the selected routes. Repeated input IDs are harmless.
pub fn bundles(data: &Snapshot, routes: impl IntoIterator<Item = i64>) -> Network<'_> {
    let mut net = Network::default();
    let mut links = BTreeMap::new();
    for route in routes.into_iter().collect::<BTreeSet<_>>() {
        let observations = match route_stops(data, route) {
            Ok(v) => v,
            Err(e) => {
                net.rejected.push((route, e));
                continue;
            }
        };
        let stops = observations
            .visits
            .iter()
            .filter_map(|v| {
                let (Evidence::Stop(s) | Evidence::Pair { stop: s, .. }) = v.evidence else { return None };
                if s.state == State::Deleted {
                    return None;
                }
                if let ObjectId::Node(n) = s.member.target { Some(n) } else { None }
            })
            .collect();
        let mut ways = vec![];
        for s in observations.other {
            match Way::read(data, s) {
                Err(e) => {
                    flush(&mut ways, &mut links, &mut net, route, &stops);
                    net.breaks.push((s.occurrence, e));
                }
                Ok(mut w) => {
                    if let Some(last) = ways.last() {
                        let (_, mask) = compatible(last, &w);
                        if mask == 0 {
                            flush(&mut ways, &mut links, &mut net, route, &stops);
                            net.breaks.push((w.slot, Break::Disconnected));
                        } else {
                            w.mask = mask;
                        }
                    }
                    ways.push(w);
                }
            }
        }
        flush(&mut ways, &mut links, &mut net, route, &stops);
    }
    // A unique successor and reciprocal predecessor imply identical route sets.
    let mut next = BTreeMap::new();
    let mut starts: BTreeSet<_> = links.keys().copied().collect();
    for (&key, l) in &links {
        if l.next.len() == 1
            && let Some(&Some(to)) = l.next.first()
            && links[&to].prev.len() == 1
            && links[&to].prev.contains(&Some(key))
        {
            next.insert(key, to);
            starts.remove(&to);
        }
    }
    for mut key in starts {
        let mut segment = BundleSegment { routes: BTreeSet::new(), steps: vec![] };
        while let Some(l) = links.remove(&key) {
            let (way, direction) = key;
            let Some(Element::Way { nodes, .. }) = data.get(ObjectId::Way(way)).map(|o| &o.element) else { break };
            for slot in &l.slots {
                if let ObjectId::Relation(id) = slot.parent {
                    segment.routes.insert(id);
                }
            }
            segment.steps.push(Step { way, direction, nodes, occurrences: l.slots });
            let Some(&to) = next.get(&key) else { break };
            key = to;
        }
        net.segments.push(segment);
    }
    net.breaks.sort_by_key(|(slot, _)| *slot);
    net
}

#[cfg(test)]
mod tests {
    use super::super::super::xml;
    use super::*;

    fn network(routes: &[(i64, &[(i64, &str)])]) -> Result<xml::Document, String> {
        let mut s = String::from("<osm version='0.6'><node id='3' lat='0' lon='0'/>");
        for (w, a, b) in [(1, 1, 2), (2, 2, 3), (3, 4, 3), (4, 4, 5), (5, 6, 2), (6, 4, 7), (7, 3, 2), (8, 9, 10)] {
            s.push_str(&format!("<way id='{w}'><nd ref='{a}'/><nd ref='{b}'/></way>"));
        }
        for (id, members) in routes {
            s.push_str(&format!("<relation id='{id}'><member type='node' ref='3' role='stop'/>"));
            for (w, role) in *members {
                s.push_str(&format!("<member type='way' ref='{w}' role='{role}'/>"));
            }
            s.push_str("<tag k='type' v='route'/></relation>");
        }
        s.push_str("</osm>");
        xml::read(s.as_bytes()).map_err(|e| e.to_string())
    }

    #[test]
    fn shared_run_splits_at_joins_and_forks_and_keeps_reverse_separate() -> Result<(), String> {
        let doc = network(&[
            (10, &[(1, ""), (2, ""), (3, ""), (4, "")]),
            (20, &[(5, ""), (2, ""), (3, ""), (6, "")]),
            (30, &[(3, ""), (2, "")]),
        ])?;
        let n = bundles(&doc.snapshot, [20, 10, 30, 10]);
        assert!(n.breaks.is_empty());
        assert_eq!(n.segments.len(), 6);
        let shared = n.segments.iter().find(|s| s.routes == BTreeSet::from([10, 20])).ok_or("lost shared segment")?;
        assert_eq!(
            shared.steps.iter().map(|s| (s.way, s.direction)).collect::<Vec<_>>(),
            [(2, Direction::Forward), (3, Direction::Backward)]
        );
        assert_eq!(shared.steps[0].occurrences.len(), 2);
        let reverse = n.segments.iter().find(|s| s.routes == BTreeSet::from([30])).ok_or("lost reverse")?;
        assert_eq!(reverse.steps[0].way, 3);
        assert_eq!(reverse.steps[0].direction, Direction::Forward);
        let p = n.placements[&(10, NodeId(3))][0];
        assert_eq!((p.arrival.map(|s| s.position), p.departure.map(|s| s.position)), (Some(2), Some(3)));
        Ok(())
    }

    #[test]
    fn repeats_gaps_and_unresolved_direction() -> Result<(), String> {
        let doc = network(&[
            (10, &[(2, "forward"), (7, "forward"), (2, "forward"), (7, "forward")]),
            (11, &[(1, "forward"), (99, ""), (3, "backward"), (8, "forward")]),
            (12, &[(6, "")]),
        ])?;
        let n = bundles(&doc.snapshot, [10, 11, 12, 100]);
        assert_eq!(n.rejected, [(100, RouteError::Missing)]);
        assert_eq!(n.breaks.iter().map(|(_, b)| *b).collect::<Vec<_>>(), [Break::Missing, Break::Disconnected, Break::Ambiguous]);
        let repeated = n.segments.iter().find(|s| s.routes.contains(&10)).ok_or("missing repeat")?;
        assert_eq!(repeated.steps.len(), 2);
        assert_eq!(repeated.steps[0].occurrences.iter().map(|o| o.position).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(n.placements[&(10, NodeId(3))].len(), 2);
        Ok(())
    }
}
