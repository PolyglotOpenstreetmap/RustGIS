//! An edge belongs to one occurrence in one way. Never infer adjacent ways from coordinates.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EdgeSnap {
    way: i64,
    at: usize,
    endpoints: [NodeId; 2],
    original: [Position; 2],
    point: Position,
}

impl EdgeSnap {
    /// Index of the first vertex, and fraction along the segment in stored order.
    pub fn new(data: &Snapshot, way: i64, index: usize, t: f64) -> Result<Self, String> {
        let Element::Way { nodes, .. } = &live(data, ObjectId::Way(way))?.element else { return Err("Expected way".into()) };
        let pair = nodes.get(index..).and_then(|tail| tail.first_chunk::<2>()).ok_or("Missing edge")?;
        let a = position(data, pair[0])?;
        let b = position(data, pair[1])?;
        if !(t > 0. && t < 1.) || (a.lon_e7 - b.lon_e7).abs() > 1_800_000_000 {
            return Err("Choose an interior point on a local edge".into());
        }
        let interpolate = |x: i64, y: i64| x + ((y - x) as f64 * t).round() as i64;
        let point = Position { lon_e7: interpolate(a.lon_e7, b.lon_e7), lat_e7: interpolate(a.lat_e7, b.lat_e7) };
        if point == a || point == b {
            return Err("Use the existing endpoint".into());
        }
        Ok(Self { way, at: index + 1, endpoints: *pair, original: [a, b], point })
    }
    pub fn point(self) -> Position {
        self.point
    }
    pub fn way(self) -> i64 {
        self.way
    }
    fn order(&self) -> i64 {
        let a = self.original[0];
        (self.point.lon_e7 - a.lon_e7).abs() + (self.point.lat_e7 - a.lat_e7).abs()
    }
}

pub(super) fn stage(data: &Snapshot, batch: &mut Batch, mut snaps: Vec<(EdgeSnap, NodeId)>) -> Result<(), String> {
    snaps.sort_by_key(|(s, _)| (s.way, s.at, s.order()));
    for group in snaps.chunk_by(|a, b| a.0.way == b.0.way) {
        let way = group[0].0.way;
        let mut obj = live(data, ObjectId::Way(way))?.clone();
        let Element::Way { nodes, .. } = &mut obj.element else { return Err("Expected way".into()) };
        check(nodes)?;
        if nodes.len() + group.len() > 2000 {
            return Err("Snapping would exceed 2000 vertices".into());
        }
        let mut previous = None;
        // Work backwards so earlier indices always refer to the unmodified prefix.
        for &(s, n) in group.iter().rev() {
            if previous == Some((s.at, s.point)) {
                return Err("Two new vertices coincide on the same edge".into());
            }
            if previous.is_none_or(|(at, _)| at != s.at) && nodes.get(s.at - 1..=s.at) != Some(&s.endpoints[..]) {
                return Err("Snap target changed. Redraw this vertex.".into());
            }
            if [position(data, s.endpoints[0])?, position(data, s.endpoints[1])?] != s.original {
                return Err("Snap endpoints moved. Redraw this vertex.".into());
            }
            nodes.insert(s.at, n);
            previous = Some((s.at, s.point));
        }
        put(batch, obj);
    }
    Ok(())
}
