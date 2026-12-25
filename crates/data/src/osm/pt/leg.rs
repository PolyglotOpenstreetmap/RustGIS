//! Route-local, zero-based visit and edge ranges. See doc/LEG.md.
use super::super::model::NodeId;
use super::*;
use std::ops::Range;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Edge {
    pub occurrence: Occurrence,
    pub way: i64,
    pub direction: Direction,
    /// Lower of the two indices in the stored way.
    pub index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unresolved {
    Unplaced,
    Ambiguous,
    OutOfOrder,
    Gap,
}

#[derive(Debug, Default)]
pub struct Legs {
    pub edges: Vec<Edge>,
    /// Entry i describes the path from visit i to i+1, indexing edges.
    pub paths: Vec<Result<Range<usize>, Unresolved>>,
    /// Way members that can't be read or don't join the way before them, with why. Also those
    /// outside every leg, which no path tells of.
    pub breaks: Vec<(Occurrence, Break)>,
}

/// The edges traced whatever memory is left: about 60 MB of them.
const FLOOR: usize = 1 << 20;

pub fn legs(data: &Snapshot, route: i64) -> Result<Legs, RouteError> {
    // An edge, and the place of a stop on it.
    let bytes = size_of::<Edge>() + size_of::<(usize, usize)>();
    legs_within(data, route, crate::memory::planned(FLOOR, usize::MAX, bytes as u64))
}

/// [`legs`], refused when the route passes more than `limit` edges.
fn legs_within(data: &Snapshot, route: i64, limit: usize) -> Result<Legs, RouteError> {
    let visits = route_stops(data, route)?.visits;
    let network = bundles(data, [route]);
    let mut anchors: BTreeMap<NodeId, Vec<usize>> = BTreeMap::new();
    let mut placed = vec![Err(Unresolved::Unplaced); visits.len()];
    for (i, v) in visits.iter().enumerate() {
        if let Evidence::Stop(s) | Evidence::Pair { stop: s, .. } = v.evidence
            && s.state != State::Deleted
            && let ObjectId::Node(id) = s.member.target
        {
            anchors.entry(id).or_default().push(i);
        }
    }
    // A way is stored once but traced at each occurrence, so a small file can ask for a long path.
    let total = network
        .segments
        .iter()
        .flat_map(|s| &s.steps)
        .fold(0usize, |n, step| n.saturating_add(step.occurrences.len().saturating_mul(step.nodes.len().saturating_sub(1))));
    if total > limit {
        return Err(RouteError::TooLarge);
    }
    let mut steps = BTreeMap::new();
    for step in network.segments.iter().flat_map(|s| &s.steps) {
        for slot in &step.occurrences {
            steps.insert(slot.position, (*slot, step));
        }
    }
    let mut runs = network.breaks.iter().map(|(slot, _)| slot.position).collect::<Vec<_>>();
    runs.sort_unstable();
    let mut result = Legs { edges: Vec::with_capacity(total), paths: vec![], breaks: network.breaks };
    let mut positions = BTreeMap::new();
    let mut previous = None;
    for (slot, (occurrence, step)) in steps {
        let run = runs.partition_point(|p| *p <= slot);
        let last = step.nodes.len() - 1;
        for offset in 0..=last {
            let at = if step.direction == Direction::Forward { offset } else { last - offset };
            let node = step.nodes[at];
            if (offset > 0 || previous != Some(run)) && anchors.contains_key(&node) {
                positions.entry(node).or_insert_with(Vec::new).push((run, result.edges.len()));
            }
            if offset < last {
                let index = if step.direction == Direction::Forward { at } else { at - 1 };
                result.edges.push(Edge { occurrence, way: step.way, direction: step.direction, index });
            }
        }
        previous = Some(run);
    }
    for (id, indices) in anchors {
        let Some(points) = positions.get(&id) else { continue };
        for (i, &visit) in indices.iter().enumerate() {
            placed[visit] = if indices.len() == points.len() { Ok(points[i]) } else { Err(Unresolved::Ambiguous) };
        }
    }
    result.paths = placed
        .windows(2)
        .map(|p| {
            let (a, start) = p[0]?;
            let (b, end) = p[1]?;
            if a != b {
                Err(Unresolved::Gap)
            } else if start >= end {
                Err(Unresolved::OutOfOrder)
            } else {
                Ok(start..end)
            }
        })
        .collect();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::super::xml;
    use super::*;

    #[test]
    fn repeated_way_and_reverse_leg() -> Result<(), String> {
        let xml = r#"<osm version="0.6"><way id="9"><nd ref="1"/><nd ref="2"/><nd ref="3"/></way>
        <relation id="4"><member type="node" ref="1" role="stop"/><member type="node" ref="3" role="stop"/>
        <member type="node" ref="1" role="stop"/><member type="node" ref="7" role="platform"/>
        <member type="way" ref="9" role="forward"/><member type="way" ref="9" role="backward"/>
        <tag k="type" v="route"/></relation></osm>"#;
        let run = |text: &str| {
            let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
            legs(&doc.snapshot, 4).map_err(|e| format!("{e:?}"))
        };
        let path = run(xml)?;
        assert_eq!(path.paths, [Ok(0..2), Ok(2..4)]);
        assert_eq!(path.edges[2].index, 1);
        assert_eq!(path.edges[2].occurrence.position, 5);
        // Two edges, passed twice: four are traced, and refused by a limit of three.
        let doc = xml::read(xml.as_bytes()).map_err(|e| e.to_string())?;
        assert_eq!(legs_within(&doc.snapshot, 4, 4).map(|l| l.edges.len()), Ok(4));
        assert_eq!(legs_within(&doc.snapshot, 4, 3).map(|l| l.edges.len()), Err(RouteError::TooLarge));
        let gap = run(&xml.replace(
            "<member type=\"way\" ref=\"9\" role=\"backward\"",
            r#"<member type="way" ref="8"/><member type="way" ref="9" role="backward""#,
        ))?;
        assert_eq!(gap.paths, [Err(Unresolved::Ambiguous), Err(Unresolved::Ambiguous)]);
        Ok(())
    }
}
