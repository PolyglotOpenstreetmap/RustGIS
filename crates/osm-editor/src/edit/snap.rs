//! An edge belongs to one occurrence in one way. Never infer adjacent ways from coordinates.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EdgeSnap {
    way: i64,
    at: usize,
    endpoints: [NodeId; 2],
    original: [Position; 2],
    point: Position,
    fraction_bits: u64,
}

impl EdgeSnap {
    /// Index of the first vertex, and fraction along the segment in stored order.
    pub fn new(data: &Snapshot, way: i64, index: usize, t: f64) -> Result<Self, String> {
        Self::interpolated(data, way, index, t, |a, b| {
            let interpolate = |x: i64, y: i64| x + ((y - x) as f64 * t).round() as i64;
            Some(Position { lon_e7: interpolate(a.lon_e7, b.lon_e7), lat_e7: interpolate(a.lat_e7, b.lat_e7) })
        })
    }

    /// Interpolate between the stored endpoints in the same space used for picking.
    pub fn interpolated(
        data: &Snapshot,
        way: i64,
        index: usize,
        t: f64,
        locate: impl FnOnce(Position, Position) -> Option<Position>,
    ) -> Result<Self, String> {
        let Element::Way { nodes, .. } = &live(data, ObjectId::Way(way))?.element else { return Err("Expected way".into()) };
        let pair = nodes.get(index..).and_then(|tail| tail.first_chunk::<2>()).ok_or("Missing edge")?;
        let a = position(data, pair[0])?;
        let b = position(data, pair[1])?;
        if !(t > 0. && t < 1.) || (a.lon_e7 - b.lon_e7).abs() > 1_800_000_000 {
            return Err("Choose an interior point on a local edge".into());
        }
        let point = valid(locate(a, b).ok_or("Cannot project this edge")?)?;
        if point == a || point == b {
            return Err("Use the existing endpoint".into());
        }
        Ok(Self { way, at: index + 1, endpoints: *pair, original: [a, b], point, fraction_bits: t.to_bits() })
    }
    pub fn point(self) -> Position {
        self.point
    }
    /// The index of the segment in the way, and how far along it.
    pub fn segment(self) -> (usize, f64) {
        (self.at.saturating_sub(1), f64::from_bits(self.fraction_bits))
    }
    pub fn way(self) -> i64 {
        self.way
    }
}

pub(super) fn stage(data: &Snapshot, batch: &mut Batch, mut snaps: Vec<(EdgeSnap, NodeId)>) -> Result<(), String> {
    // Positive finite fractions have the same ordering as their bit patterns.
    snaps.sort_by_key(|(s, _)| (s.way, s.at, s.fraction_bits));
    for group in snaps.chunk_by(|a, b| a.0.way == b.0.way) {
        let way = group[0].0.way;
        let mut obj = live(data, ObjectId::Way(way))?.clone();
        let Element::Way { nodes, .. } = &mut obj.element else { return Err("Expected way".into()) };
        check(nodes)?;
        if nodes.len() + group.len() > 2000 {
            return Err("Snapping would exceed 2000 vertices".into());
        }
        let mut seen = BTreeSet::new();
        for &(s, _) in group {
            if !seen.insert((s.at, s.point.lon_e7, s.point.lat_e7)) {
                return Err("Two new vertices coincide on the same edge".into());
            }
            if nodes.get(s.at - 1..=s.at) != Some(&s.endpoints[..]) {
                return Err("Snap target changed. Redraw this vertex.".into());
            }
            if [position(data, s.endpoints[0])?, position(data, s.endpoints[1])?] != s.original {
                return Err("Snap endpoints moved. Redraw this vertex.".into());
            }
        }
        // Validate against the original list before inserting at any index.
        for &(s, n) in group.iter().rev() {
            nodes.insert(s.at, n);
        }
        put(batch, obj);
    }
    Ok(())
}
