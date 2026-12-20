//! Evidence local to one consecutive pair of route members.
use super::super::model::{Action, NodeId, Object, Position};
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pairing {
    StopArea(i64),
    Name,
    Nearby,
    Provisional,
}

pub(super) fn live(data: &Snapshot, id: ObjectId) -> Option<&Object> {
    data.get(id).filter(|o| o.metadata.action != Some(Action::Delete) && o.metadata.visible != Some(false))
}

pub(super) fn unique<'a>(o: &'a Object, key: &str) -> Option<&'a str> {
    let mut values = o.tags.iter().filter(|(k, _)| k == key);
    let value = values.next()?.1.trim();
    (!value.is_empty() && values.next().is_none()).then_some(value)
}

fn point(data: &Snapshot, id: NodeId) -> Option<Position> {
    match live(data, ObjectId::Node(id))?.element {
        Element::Node { position: Some(p), .. } if p.lat_e7.unsigned_abs() <= 900_000_000 && p.lon_e7.unsigned_abs() <= 1_800_000_000 => {
            Some(p)
        }
        _ => None,
    }
}

fn nearby(data: &Snapshot, origin: Position, platform: &Element) -> bool {
    let scale = 6_371_008.8 * 1e-7_f64.to_radians();
    let east = scale * (origin.lat_e7 as f64 * 1e-7).to_radians().cos();
    let offset = |n| {
        point(data, n).map(|p| {
            let dx = (p.lon_e7 - origin.lon_e7 + 1_800_000_000).rem_euclid(3_600_000_000) - 1_800_000_000;
            (dx as f64 * east, (p.lat_e7 - origin.lat_e7) as f64 * scale)
        })
    };
    let vertices = match platform {
        Element::Node { id, .. } => std::slice::from_ref(id),
        Element::Way { nodes, .. } => nodes.as_slice(),
        _ => return false,
    };
    let mut previous: Option<(f64, f64)> = None;
    for &n in vertices {
        let Some((x, y)) = offset(n) else {
            previous = None;
            continue;
        };
        if x.hypot(y) <= 30. {
            return true;
        }
        if let Some((a, b)) = previous {
            let (dx, dy) = (x - a, y - b);
            let length = dx * dx + dy * dy;
            if length > 0. && dx.abs() <= 1_800_000_000.0 * east {
                let t = (-(a * dx + b * dy) / length).clamp(0., 1.);
                if (a + t * dx).hypot(b + t * dy) <= 30. {
                    return true;
                }
            }
        }
        previous = Some((x, y));
    }
    false
}

pub(super) fn reason(data: &Snapshot, stop: Source<'_>, platform: Source<'_>) -> Option<Pairing> {
    let (a, b) = (stop.member.target, platform.member.target);
    if stop.state == State::Missing || platform.state == State::Missing {
        return Some(Pairing::Provisional);
    }
    let mut parents = data.parents(b).peekable();
    for p in data.parents(a) {
        let ObjectId::Relation(id) = p.parent else { continue };
        while parents.peek().is_some_and(|q| q.parent < p.parent) {
            parents.next();
        }
        if parents.peek().is_some_and(|q| q.parent == p.parent)
            && live(data, p.parent).and_then(|o| unique(o, "public_transport")) == Some("stop_area")
        {
            return Some(Pairing::StopArea(id));
        }
    }
    let platform = live(data, b)?;
    if let Some(name) = unique(live(data, a)?, "name")
        && Some(name) == unique(platform, "name")
    {
        return Some(Pairing::Name);
    }
    let ObjectId::Node(node) = a else { return None };
    nearby(data, point(data, node)?, &platform.element).then_some(Pairing::Nearby)
}

#[cfg(test)]
mod tests {
    use super::super::super::xml;
    use super::*;
    #[test]
    fn reversed_platforms_area_distance_and_incomplete_pairs() -> Result<(), String> {
        let doc = xml::read(
            br#"<osm version="0.6">
        <node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="1"/>
        <node id="3" lat="0.00026" lon="0"/>
        <node id="4" lat="0.00028" lon="0"/>
        <node id="5" lat="0" lon="-1"/>
        <way id="9"><nd ref="2"/><nd ref="5"/></way>
        <way id="10"><nd ref="2"/><nd ref="99"/><nd ref="5"/></way>
        <relation id="42"><member type="node" ref="1"/><member type="node" ref="2"/><tag k="public_transport" v="stop_area"/></relation>
        <relation id="8">
        <member type="node" ref="2" role="platform"/><member type="node" ref="1" role="stop"/>
        <member type="node" ref="1" role="stop"/><member type="node" ref="3" role="platform"/>
        <member type="way" ref="9" role="platform"/><member type="node" ref="1" role="stop"/>
        <member type="node" ref="11" role="stop"/><member type="way" ref="12" role="platform"/>
        <member type="node" ref="1" role="stop"/><member type="way" ref="12" role="platform"/>
        <member type="node" ref="1" role="stop"/><member type="node" ref="4" role="platform"/>
        <member type="way" ref="10" role="platform"/><member type="node" ref="1" role="stop"/>
        <tag k="type" v="route"/></relation></osm>"#,
        )
        .map_err(|e| e.to_string())?;
        let r = route_stops(&doc.snapshot, 8).map_err(|e| format!("{e:?}"))?;
        assert_eq!(
            r.visits.iter().map(|v| v.pairing).collect::<Vec<_>>(),
            [
                Some(Pairing::StopArea(42)),
                Some(Pairing::Nearby),
                Some(Pairing::Nearby),
                Some(Pairing::Provisional),
                Some(Pairing::Provisional),
                None,
                None,
                None,
                None
            ]
        );
        assert!(
            matches!(r.visits[0].evidence,Evidence::Pair{platform,stop} if platform.occurrence.position==0 && stop.occurrence.position==1)
        );
        Ok(())
    }
}
