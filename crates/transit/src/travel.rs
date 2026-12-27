//! How a route runs through its ways, in the order of its members. Unlike
//! [`rustgis_data::osm::pt::legs`], a closed way (a roundabout) may be entered and left anywhere.
use rustgis_data::osm::model::{Element, NodeId, Object, ObjectId, Snapshot};
use rustgis_data::osm::pt::{Direction, Mode, RouteStops, passage};
use std::collections::BTreeSet;

/// A way member of the route, whose nodes are known.
#[derive(Clone, Copy, Debug)]
pub struct Way<'a> {
    pub slot: usize,
    pub id: i64,
    pub nodes: &'a [NodeId],
    pub object: &'a Object,
}

/// How a way is driven: the nodes it is entered and left at, by index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Drive {
    pub direction: Direction,
    pub enter: usize,
    pub leave: usize,
}

#[derive(Debug, Default)]
pub struct Travel<'a> {
    pub ways: Vec<Way<'a>>,
    /// One for each way. `None` where either direction would do.
    pub drives: Vec<Option<Drive>>,
    /// Positions in `ways` that don't join the way before.
    pub gaps: Vec<usize>,
}

impl Way<'_> {
    /// The ways to go through it without a choice of direction yet, over and out at any end.
    pub(crate) fn through(&self, at: Option<&BTreeSet<NodeId>>) -> BTreeSet<NodeId> {
        at.map_or_else(|| self.ends(), |at| self.beyond(at))
    }

    pub fn closed(&self) -> bool {
        self.nodes.len() > 2 && self.nodes.first() == self.nodes.last()
    }

    /// Every way to drive it from end to end; a closed way from any node to any other.
    fn ends(&self) -> BTreeSet<NodeId> {
        if self.closed() {
            self.nodes.iter().copied().collect()
        } else {
            self.nodes.first().into_iter().chain(self.nodes.last()).copied().collect()
        }
    }

    /// Where it can be left when entered at one of `at`.
    fn beyond(&self, at: &BTreeSet<NodeId>) -> BTreeSet<NodeId> {
        let ends = self.ends();
        if self.closed() {
            return if ends.is_disjoint(at) { BTreeSet::new() } else { ends };
        }
        let (Some(first), Some(last)) = (self.nodes.first(), self.nodes.last()) else { return BTreeSet::new() };
        [(first, last), (last, first)].into_iter().filter(|(enter, _)| at.contains(enter)).map(|(_, leave)| *leave).collect()
    }
}

/// Follows the way members of [`rustgis_data::osm::pt::route_stops`]. Members that aren't loaded ways are passed over:
/// the caller asks first whether the route is complete.
pub fn travel<'a>(data: &'a Snapshot, stops: &RouteStops<'a>, mode: Mode) -> Travel<'a> {
    let ways: Vec<Way<'a>> = stops
        .other
        .iter()
        .filter_map(|s| {
            let ObjectId::Way(id) = s.member.target else { return None };
            let object = data.get(s.member.target)?;
            let Element::Way { nodes, .. } = &object.element else { return None };
            (nodes.len() > 1).then_some(Way { slot: s.occurrence.position, id, nodes, object })
        })
        .collect();
    follow(ways, mode)
}

/// The same for ways in any order.
pub fn follow(ways: Vec<Way<'_>>, mode: Mode) -> Travel<'_> {
    let mut result = Travel { drives: vec![None; ways.len()], ways, gaps: vec![] };
    let mut start = 0;
    let mut reach: Vec<BTreeSet<NodeId>> = vec![];
    for i in 0..result.ways.len() {
        let way = &result.ways[i];
        let next = if i > start { way.beyond(&reach[i - 1]) } else { BTreeSet::new() };
        if i > start && next.is_empty() {
            settle(&mut result, start, i, &reach, mode);
            result.gaps.push(i);
            start = i;
        }
        reach.push(if i == start { result.ways[i].ends() } else { next });
    }
    let end = result.ways.len();
    settle(&mut result, start, end, &reach, mode);
    result
}

/// Goes back from the end of a run without gaps, as only now is it known where each way had to be left.
fn settle(travel: &mut Travel<'_>, start: usize, end: usize, reach: &[BTreeSet<NodeId>], mode: Mode) {
    // Where the way after may be entered. `None` for the last: anywhere.
    let mut wanted: Option<BTreeSet<NodeId>> = None;
    for i in (start..end).rev() {
        let way = travel.ways[i];
        let leaves: BTreeSet<NodeId> = match &wanted {
            Some(wanted) => reach[i].intersection(wanted).copied().collect(),
            None => reach[i].clone(),
        };
        let before = (i > start).then(|| &reach[i - 1]);
        let enters: BTreeSet<NodeId> = if way.closed() {
            way.ends()
        } else {
            [(way.nodes[0], way.nodes[way.nodes.len() - 1]), (way.nodes[way.nodes.len() - 1], way.nodes[0])]
                .into_iter()
                .filter(|(_, leave)| leaves.contains(leave))
                .map(|(enter, _)| enter)
                .collect()
        };
        let enters: BTreeSet<NodeId> = match before {
            Some(before) => enters.intersection(before).copied().collect(),
            None => enters,
        };
        travel.drives[i] = drive(&way, &enters, &leaves, mode);
        // Entered at more than one place still leaves the way before a choice.
        wanted = Some(enters);
    }
}

fn drive(way: &Way<'_>, enters: &BTreeSet<NodeId>, leaves: &BTreeSet<NodeId>, mode: Mode) -> Option<Drive> {
    let last = way.nodes.len() - 1;
    if !way.closed() {
        let forward = enters.contains(&way.nodes[0]) && leaves.contains(&way.nodes[last]);
        let backward = enters.contains(&way.nodes[last]) && leaves.contains(&way.nodes[0]);
        return match (forward, backward) {
            (true, false) => Some(Drive { direction: Direction::Forward, enter: 0, leave: last }),
            (false, true) => Some(Drive { direction: Direction::Backward, enter: last, leave: 0 }),
            _ => None,
        };
    }
    // Round the way it is open. Open both ways, it isn't known.
    let open = passage(way.object, mode);
    let direction = match (open.forward.open(), open.backward.open()) {
        (true, false) => Direction::Forward,
        (false, true) => Direction::Backward,
        _ => return None,
    };
    let only = |set: &BTreeSet<NodeId>| if set.len() == 1 { way.nodes.iter().position(|n| set.contains(n)) } else { None };
    Some(Drive { direction, enter: only(enters)?, leave: only(leaves)? })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::osm::{pt::route_stops, xml};

    fn run(ways: &[(&str, &str)], members: &str) -> Result<(Vec<Option<(usize, usize)>>, Vec<usize>), String> {
        let ways: String = ways
            .iter()
            .enumerate()
            .map(|(i, (nodes, tags))| {
                let nodes: String = nodes.split(' ').map(|n| format!("<nd ref='{n}'/>")).collect();
                let tags: String =
                    tags.split(' ').filter_map(|t| t.split_once('=')).map(|(k, v)| format!("<tag k='{k}' v='{v}'/>")).collect();
                format!("<way id='{}'>{nodes}<tag k='highway' v='primary'/>{tags}</way>", i + 1)
            })
            .collect();
        let members: String = members.split(' ').map(|m| format!("<member type='way' ref='{m}'/>")).collect();
        let text = format!("<osm version='0.6'>{ways}<relation id='1'>{members}<tag k='type' v='route'/></relation></osm>");
        let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
        let stops = route_stops(&doc.snapshot, 1).map_err(|e| format!("{e:?}"))?;
        let t = travel(&doc.snapshot, &stops, Mode::Bus);
        Ok((t.drives.iter().map(|d| d.map(|d| (d.enter, d.leave))).collect(), t.gaps))
    }

    #[test]
    fn a_later_way_tells_the_direction_of_the_first() -> Result<(), String> {
        let line = [("1 2", ""), ("3 2", ""), ("3 4 5", "")];
        assert_eq!(run(&line, "1 2 3")?, (vec![Some((0, 1)), Some((1, 0)), Some((0, 2))], vec![]));
        assert_eq!(run(&line, "3 2 1")?, (vec![Some((2, 0)), Some((0, 1)), Some((1, 0))], vec![]));
        // Out and back over the same way.
        assert_eq!(run(&line, "1 2 2 1")?.1, Vec::<usize>::new());
        assert_eq!(run(&line, "2")?, (vec![None], vec![]));
        assert_eq!(run(&line, "1 3 2")?, (vec![None, Some((2, 0)), Some((0, 1))], vec![1]));
        Ok(())
    }

    #[test]
    fn a_roundabout_is_entered_and_left_where_the_roads_join_it() -> Result<(), String> {
        let round = [("1 2", ""), ("2 3 4 5 2", "junction=roundabout"), ("4 6", ""), ("7 8", "")];
        assert_eq!(run(&round, "1 2 3")?, (vec![Some((0, 1)), Some((0, 2)), Some((0, 1))], vec![]));
        assert_eq!(run(&round, "3 2 1")?, (vec![Some((1, 0)), Some((2, 0)), Some((1, 0))], vec![]));
        // Round it and back out the way it came.
        assert_eq!(run(&round, "1 2 1")?.1, Vec::<usize>::new());
        assert_eq!(run(&round, "1 2 4")?.1, [2]);
        Ok(())
    }
}
