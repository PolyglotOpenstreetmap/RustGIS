//! Plan a local change in metres. Apply returned positions as one Editor batch.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Transform {
    Translate(f64, f64),
    Rotate(f64),
    Scale(f64),
    Reflect,
    Align,
    Distribute,
    Square,
    Circle,
}

type Point = (f64, f64);
fn turn((x, y): Point, r: f64) -> Point {
    let (s, c) = r.sin_cos();
    (c * x - s * y, s * x + c * y)
}
fn sub(a: Point, b: Point) -> Point {
    (a.0 - b.0, a.1 - b.1)
}
fn cross(a: Point, b: Point) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

fn square(points: &mut [Point], closed: bool) -> Result<(), String> {
    let n = points.len();
    let edges = 0..if closed { n } else { n - 1 };
    let mut axis = (0., 0.);
    for i in edges.clone() {
        let (x, y) = sub(points[(i + 1) % n], points[i]);
        let r = 4. * y.atan2(x);
        axis.0 += r.cos();
        axis.1 += r.sin();
    }
    let bearing = axis.1.atan2(axis.0) / 4.;
    for p in points.iter_mut() {
        *p = turn(*p, -bearing);
    }
    // Each run of parallel edges shares one coordinate. Average once per run.
    for horizontal in [true, false] {
        let mut group: Vec<_> = (0..n).collect();
        for i in edges.clone() {
            let j = (i + 1) % n;
            let (x, y) = sub(points[j], points[i]);
            if x.abs().min(y.abs()) > 0.36 * x.abs().max(y.abs()) {
                return Err("Corners must be within 20 degrees of the grid".into());
            }
            if (x.abs() > y.abs()) == horizontal {
                let (from, to) = (group[j], group[i]);
                for g in &mut group {
                    if *g == from {
                        *g = to;
                    }
                }
            }
        }
        let mut sums = vec![(0., 0.); n];
        for (&g, &(x, y)) in group.iter().zip(points.iter()) {
            sums[g].0 += if horizontal { y } else { x };
            sums[g].1 += 1.;
        }
        for (&g, p) in group.iter().zip(points.iter_mut()) {
            let v = sums[g].0 / sums[g].1;
            if horizontal { p.1 = v } else { p.0 = v }
        }
    }
    for p in points {
        *p = turn(*p, bearing);
    }
    Ok(())
}

pub fn transform(data: &Snapshot, selection: &[ObjectId], op: Transform) -> Result<BTreeMap<NodeId, Position>, String> {
    use Transform::*;
    // A single selected corner is constrained by its two neighbours.
    if op == Square
        && let [ObjectId::Node(id)] = selection
    {
        let mut parents = data.parents(ObjectId::Node(*id)).filter(|p| matches!(p.parent, ObjectId::Way(_)) && active(data, p.parent));
        let member = parents.next().ok_or("Select a corner on a way")?;
        let Element::Way { nodes, .. } = &live(data, member.parent)?.element else { return Err("Select a way corner".into()) };
        check(nodes)?;
        let last = nodes.len() - 1;
        let closed = nodes[0] == nodes[last];
        if parents.any(|p| !(closed && p.parent == member.parent && p.position == last && member.position == 0)) {
            return Err("Choose an unshared corner".into());
        }
        let i = member.position;
        if !closed && (i == 0 || i == last) {
            return Err("Select an interior corner".into());
        }
        let a = position(data, nodes[if i == 0 { last - 1 } else { i - 1 }])?;
        let b = position(data, nodes[if i == last { 1 } else { i + 1 }])?;
        let p = position(data, *id)?;
        let cos = (p.lat_e7 as f64 / 1e7).to_radians().cos();
        let delta = |q: Position| ((q.lon_e7 - p.lon_e7) as f64 * cos, (q.lat_e7 - p.lat_e7) as f64);
        let (ax, ay) = delta(a);
        let (bx, by) = delta(b);
        let (x, y) = ((ax + bx) / 2., (ay + by) / 2.);
        let radius = (ax - bx).hypot(ay - by) / 2.;
        if x.hypot(y) < 1. || radius < 1. || (ax * bx + ay * by).abs() > 0.35 * ax.hypot(ay) * bx.hypot(by) {
            return Err("Choose a corner close to 90 degrees".into());
        }
        let m = (1. - radius / x.hypot(y)) * std::f64::consts::PI * 6371008.8 / 1.8e9;
        return transform(data, selection, Translate(x * m, y * m));
    }
    let ordered = matches!(op, Align | Distribute | Square | Circle);
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    let mut closed = false;
    for &id in selection {
        let nodes = match &live(data, id)?.element {
            Element::Node { id, .. } => std::slice::from_ref(id),
            Element::Way { nodes, .. } => {
                if ordered && selection.len() != 1 {
                    return Err("Select one way or an ordered list of nodes".into());
                }
                check(nodes)?;
                closed = nodes.first() == nodes.last();
                &nodes[..nodes.len() - usize::from(closed)]
            }
            _ => return Err("Select nodes or ways".into()),
        };
        for &node in nodes {
            if seen.insert(node) {
                ids.push(node);
            } else if ordered {
                return Err("Repeated node in shape".into());
            }
        }
    }
    let n = ids.len();
    if n == 0 || n > 2000 || ordered && n < 3 || closed && matches!(op, Align | Distribute) {
        return Err("Choose a suitable selection of up to 2000 nodes".into());
    }
    let origin = position(data, ids[0])?;
    let dy = std::f64::consts::PI * 6371008.8 / 1.8e9;
    let dx = dy * (origin.lat_e7 as f64 / 1e7).to_radians().cos();
    if dx < 1e-6 {
        return Err("Too close to the pole".into());
    }
    let mut points = Vec::new();
    let mut center = (0., 0.);
    for &id in &ids {
        let p = position(data, id)?;
        let x = (p.lon_e7 - origin.lon_e7) as f64 * dx;
        let y = (p.lat_e7 - origin.lat_e7) as f64 * dy;
        if x.hypot(y) > 50000. {
            return Err("Select a local shape within 50 km".into());
        }
        center.0 += x / n as f64;
        center.1 += y / n as f64;
        points.push((x, y));
    }
    match op {
        Align | Distribute => {
            let (x, y) = points[n - 1];
            let length = x * x + y * y;
            let mut last = 0.;
            for (i, p) in points.iter_mut().enumerate().take(n - 1).skip(1) {
                let t = if op == Distribute { i as f64 / (n - 1) as f64 } else { (x * p.0 + y * p.1) / length };
                if !(t > last && t < 1.) {
                    return Err("Alignment would reorder nodes".into());
                }
                *p = (x * t, y * t);
                last = t;
            }
        }
        Square => square(&mut points, closed)?,
        Circle => {
            let mut radius = 0.;
            let mut area = 0.;
            for i in 0..n {
                let (x, y) = sub(points[i], center);
                radius += x.hypot(y) / n as f64;
                area += cross(points[i], points[(i + 1) % n]);
            }
            if area.abs() < 1e-8 {
                return Err("Choose non-collinear nodes in circular order".into());
            }
            let (x, y) = sub(points[0], center);
            for (i, p) in points.iter_mut().enumerate() {
                let a = y.atan2(x) + area.signum() * std::f64::consts::TAU * i as f64 / n as f64;
                *p = (center.0 + radius * a.cos(), center.1 + radius * a.sin());
            }
        }
        _ => {
            for p in &mut points {
                let (x, y) = sub(*p, center);
                let q = match op {
                    Translate(a, b) => (x + a, y + b),
                    Rotate(angle) => turn((x, y), angle.to_radians()),
                    Scale(f) if f > 0. => (x * f, y * f),
                    Reflect => (-x, y),
                    _ => return Err("Invalid transform".into()),
                };
                *p = (q.0 + center.0, q.1 + center.1);
            }
        }
    }
    let mut moves = BTreeMap::new();
    let mut distinct = BTreeSet::new();
    for (id, (x, y)) in ids.into_iter().zip(points) {
        if !x.is_finite() || !y.is_finite() || x.abs() > 50000. || y.abs() > 50000. {
            return Err("Invalid displacement".into());
        }
        let p = valid(Position { lon_e7: origin.lon_e7 + (x / dx).round() as i64, lat_e7: origin.lat_e7 + (y / dy).round() as i64 })?;
        if ordered && !distinct.insert((p.lon_e7, p.lat_e7)) {
            return Err("Two vertices would coincide".into());
        }
        if p != position(data, id)? {
            moves.insert(id, p);
        }
    }
    if moves.is_empty() {
        return Err("No coordinates would change".into());
    }
    let parents: BTreeSet<_> = moves.keys().flat_map(|&id| data.parents(ObjectId::Node(id)).map(|p| p.parent)).collect();
    for id in parents {
        if !matches!(id, ObjectId::Way(_)) || !active(data, id) {
            continue;
        }
        let Element::Way { nodes, .. } = &live(data, id)?.element else { continue };
        let mut shape = Vec::new();
        for &node in nodes {
            let p = moves.get(&node).copied().unwrap_or(position(data, node)?);
            shape.push(((p.lon_e7 - origin.lon_e7) as f64, (p.lat_e7 - origin.lat_e7) as f64));
        }
        validate(&shape)?;
    }
    Ok(moves)
}

pub(super) fn validate(shape: &[Point]) -> Result<(), String> {
    if shape.len() > 2000 {
        return Err("Way exceeds 2000 nodes".into());
    }
    if shape.first() == shape.last()
        && shape.windows(2).map(|pair| cross(sub(pair[0], shape[0]), sub(pair[1], shape[0]))).sum::<f64>().abs() < 1.
    {
        return Err("Ring has no area".into());
    }
    for (i, e) in shape.windows(2).enumerate() {
        if e[0] == e[1] {
            return Err("Edge would collapse".into());
        }
        let side = |line: &[Point], p| cross(sub(line[1], line[0]), sub(p, line[0]));
        for other in shape.windows(2).skip(i + 2) {
            if side(e, other[0]) * side(e, other[1]) < 0. && side(other, e[0]) * side(other, e[1]) < 0. {
                return Err("Way would self-intersect".into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spacing_closure_and_batch_history() -> Result<(), String> {
        let mut e =
            Editor::new(rustgis_data::osm::xml::read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)?;
        let a = ObjectId::Way(-1);
        let b = ObjectId::Way(-2);
        let before = rustgis_data::osm::xml::read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?;
        let moves = transform(&before.snapshot, &[a, b], Transform::Translate(2., 3.))?;
        assert_eq!(moves.len(), 4);
        e.apply(moves.into_iter().map(|(id, p)| super::super::super::Edit::Move(id, p)))?;
        assert!(e.undo());
        assert_eq!(e.document(), &before);
        let p = |x, y| Vertex::New(Position { lon_e7: x, lat_e7: y });
        let line = e.geometry(Operation::Draw(vec![p(0, 0), p(5, 2), p(40, 0)]))?;
        let spacing = transform(&e.document().snapshot, &[line], Transform::Distribute)?;
        assert_eq!(spacing.values().next().map(|p| p.lon_e7), Some(20));
        let ring = e.geometry(Operation::Area(vec![p(0, 0), p(100, 5), p(100, 100), p(0, 100)]))?;
        assert!(transform(&e.document().snapshot, &[ring], Transform::Square).is_ok());
        assert!(transform(&e.document().snapshot, &[ring], Transform::Align).is_err());
        Ok(())
    }
}
