//! Distances in metres on a local plane, over the known parts of a shape. Nothing bridges a node
//! without a position.
use super::super::model::{NodeId, Position};
use super::{pairing::live, *};

const METRES: f64 = 6_371_008.8 * std::f64::consts::PI / 1.8e9;

pub(super) fn point(data: &Snapshot, id: NodeId) -> Option<Position> {
    match live(data, ObjectId::Node(id))?.element {
        Element::Node { position: Some(p), .. } if p.lat_e7.unsigned_abs() <= 900_000_000 && p.lon_e7.unsigned_abs() <= 1_800_000_000 => {
            Some(p)
        }
        _ => None,
    }
}

/// A plane touching the globe at one point, good for a few kilometres around it.
#[derive(Clone, Copy)]
pub(super) struct Plane {
    origin: Position,
    east: f64,
}

impl Plane {
    pub fn at(origin: Position) -> Self {
        Self { origin, east: METRES * (origin.lat_e7 as f64 * 1e-7).to_radians().cos() }
    }

    pub fn xy(&self, p: Position) -> (f64, f64) {
        // Across the date line the short way round.
        let dx = (p.lon_e7 - self.origin.lon_e7 + 1_800_000_000).rem_euclid(3_600_000_000) - 1_800_000_000;
        (dx as f64 * self.east, (p.lat_e7 - self.origin.lat_e7) as f64 * METRES)
    }

    /// The box reaching `metres` around the origin.
    pub fn around(&self, metres: f64) -> super::super::spatial::Area {
        let clamp = |v: f64, most: f64| v.clamp(-most, most) as i32;
        let (lon, lat) = (self.origin.lon_e7 as f64, self.origin.lat_e7 as f64);
        let (dx, dy) = (metres / self.east.max(1e-9), metres / METRES);
        super::super::spatial::Area {
            west: clamp(lon - dx, 1.8e9),
            south: clamp(lat - dy, 9e8),
            east: clamp(lon + dx, 1.8e9),
            north: clamp(lat + dy, 9e8),
        }
    }
}

/// The metres from the first node to each of a way's nodes. `None` when a position isn't known.
pub fn along(data: &Snapshot, nodes: &[NodeId]) -> Option<Vec<f64>> {
    let mut sum = 0.;
    let mut before = None;
    nodes
        .iter()
        .map(|n| {
            let at = point(data, *n)?;
            sum += before.replace(at).map_or(0., |b| metres(b, at));
            Some(sum)
        })
        .collect()
}

pub(super) fn metres(a: Position, b: Position) -> f64 {
    let (x, y) = Plane::at(a).xy(b);
    x.hypot(y)
}

/// The known runs of a node, or of a way; for a relation, those of the ways directly in it.
pub(super) fn shape(data: &Snapshot, id: ObjectId) -> Vec<Vec<Position>> {
    fn runs(data: &Snapshot, nodes: &[NodeId]) -> Vec<Vec<Position>> {
        nodes
            .iter()
            .map(|n| point(data, *n))
            .collect::<Vec<_>>()
            .split(Option::is_none)
            .map(|r| r.iter().flatten().copied().collect())
            .filter(|r: &Vec<_>| !r.is_empty())
            .collect()
    }
    match live(data, id).map(|o| &o.element) {
        Some(Element::Node { id, .. }) => runs(data, &[*id]),
        Some(Element::Way { nodes, .. }) => runs(data, nodes),
        Some(Element::Relation { members, .. }) => members
            .iter()
            .filter_map(|m| match live(data, m.target).map(|o| &o.element) {
                Some(Element::Way { nodes, .. }) => Some(runs(data, nodes)),
                _ => None,
            })
            .flatten()
            .collect(),
        None => vec![],
    }
}

/// A point on a way: `t` of the way from the node at `index` to the next. At a node `t` is 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub index: usize,
    pub t: f64,
}

type Xy = (f64, f64);

/// How far along `a`–`b` the point nearest to `p` is, and how far away.
fn project(p: Xy, a: Xy, b: Xy) -> (f64, f64) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length > 0. { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0., 1.) } else { 0. };
    ((a.0 + t * dx - p.0).hypot(a.1 + t * dy - p.1), t)
}

/// Where on `a`–`b` it crosses `c`–`d`.
fn crossing(a: Xy, b: Xy, c: Xy, d: Xy) -> Option<f64> {
    let (r, s) = ((b.0 - a.0, b.1 - a.1), (d.0 - c.0, d.1 - c.1));
    let cross = r.0 * s.1 - r.1 * s.0;
    if cross == 0. {
        return None;
    }
    let q = (c.0 - a.0, c.1 - a.1);
    let (t, u) = ((q.0 * s.1 - q.1 * s.0) / cross, (q.0 * r.1 - q.1 * r.0) / cross);
    ((0. ..=1.).contains(&t) && (0. ..=1.).contains(&u)).then_some(t)
}

/// The spot on the way nearest to the shape, and its distance in metres.
pub(super) fn nearest(data: &Snapshot, shape: &[Vec<Position>], nodes: &[NodeId]) -> Option<(f64, Spot)> {
    let plane = Plane::at(*shape.first()?.first()?);
    let shape: Vec<Vec<Xy>> = shape.iter().map(|run| run.iter().map(|p| plane.xy(*p)).collect()).collect();
    let mut best: Option<(f64, Spot)> = None;
    let mut offer = |metres: f64, index: usize, t: f64| {
        if best.is_none_or(|(least, _)| metres < least) {
            best = Some((metres, if t >= 1. { Spot { index: index + 1, t: 0. } } else { Spot { index, t } }));
        }
    };
    let mut previous: Option<Xy> = None;
    for (i, node) in nodes.iter().enumerate() {
        let Some(here) = point(data, *node).map(|p| plane.xy(p)) else {
            previous = None;
            continue;
        };
        for run in &shape {
            for (k, &p) in run.iter().enumerate() {
                match previous {
                    Some(a) => {
                        let (metres, t) = project(p, a, here);
                        offer(metres, i - 1, t);
                    }
                    None => offer((p.0 - here.0).hypot(p.1 - here.1), i, 0.),
                }
                if let Some(&q) = run.get(k + 1) {
                    offer(project(here, p, q).0, i, 0.);
                    if let Some(t) = previous.and_then(|a| crossing(a, here, p, q)) {
                        offer(0., i - 1, t);
                    }
                }
            }
        }
        previous = Some(here);
    }
    best
}
