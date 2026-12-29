//! The copy from far away: its main roads and tracks as simplified lines, as many ranks of them as a
//! frame has time for. Nothing in it is picked.
use super::style_paint::Lines;
use super::*;
use egui::{Color32, Pos2, Rect, Stroke};
use rustgis_engine::data::osm::spatial::{Area, RANKS};

/// About how many points a frame places.
const POINTS: usize = 40_000;
/// How far apart, in screen points, the points of a line are kept.
const APART: f32 = 3.;
/// The widest line: a style's widths are for a street in close view.
const WIDEST: f32 = 3.;
/// The side of a block, where there are no roads to draw.
const BLOCK: f32 = 6.;

/// The size of a box on the screen, along its diagonal. `None` when a corner isn't on the map.
pub(super) fn size(app: &crate::RustGisApp, rect: Rect, area: Area) -> Option<f32> {
    let at = |lon: i32, lat: i32| canvas::project(app, rect, Position { lon_e7: lon.into(), lat_e7: lat.into() });
    Some(at(area.west, area.south)?.distance(at(area.east, area.north)?))
}

/// The nodes of a way that isn't deleted.
fn nodes(data: &Snapshot, way: i64) -> Option<&[NodeId]> {
    match data.get(ObjectId::Way(way)).filter(|o| changes::live(Some(o))).map(|o| &o.element) {
        Some(Element::Way { nodes, .. }) => Some(nodes),
        _ => None,
    }
}

/// The parts of a line between the points that aren't there.
fn parts(points: impl Iterator<Item = Option<Pos2>>) -> Vec<(f32, Vec<Pos2>)> {
    let mut found = vec![(0., vec![])];
    for point in points {
        match (point, found.last_mut()) {
            (Some(p), Some((_, part))) => part.push(p),
            (None, Some((_, part))) if !part.is_empty() => found.push((0., vec![])),
            _ => {}
        }
    }
    found.retain(|(_, part)| part.len() > 1);
    found
}

/// Every how many nodes of a way of `count` are drawn, when it is `size` on the screen.
fn stride(count: usize, size: f32) -> usize {
    let wanted = (size * 2. / APART).ceil().max(1.) as usize;
    count.saturating_sub(1).div_ceil(wanted).max(1)
}

/// The ways to draw, the least important first, each with its stride. A rank is taken whole or not at
/// all, or a map would show some streets of a town and not others, save the first with something in it.
fn choose(app: &crate::RustGisApp, rect: Rect, data: &Snapshot, view: Area) -> Vec<(i64, usize)> {
    let (mut chosen, mut points) = (vec![], 0);
    for rank in 0..RANKS {
        let mut ways = vec![];
        for (id, area) in data.main_ways(view, rank) {
            let Some(nodes) = nodes(data, id) else { continue };
            let step = size(app, rect, area).map_or(1, |s| stride(nodes.len(), s));
            points += nodes.len().saturating_sub(1).div_ceil(step) + 1;
            if points > POINTS {
                if chosen.is_empty() {
                    chosen = ways;
                }
                chosen.reverse();
                return chosen;
            }
            ways.push((id, step));
        }
        chosen.extend(ways);
    }
    chosen.reverse();
    chosen
}

/// Draws it, and what is selected over it. Gives whether there were roads or tracks to draw: else it
/// shows where the data lies.
pub(super) fn paint(
    app: &crate::RustGisApp,
    painter: &egui::Painter,
    rect: Rect,
    data: &Snapshot,
    view: Area,
    selected: Option<ObjectId>,
) -> bool {
    let panel = &app.osm_editor;
    let ink = Color32::from_rgb(35, 137, 219);
    let accent = Color32::from_rgb(255, 20, 20);
    let map = app.session.map();
    let zoom = crate::mapmenu::web_zoom(map.ground_res(), map.center_lonlat().y).floor() as u8;
    let sheet = panel.styles.drawn();
    let line = |id: i64, step: usize| -> Vec<(f32, Vec<Pos2>)> {
        let nodes = nodes(data, id).unwrap_or_default();
        let last = nodes.len().saturating_sub(1);
        let kept = nodes.iter().enumerate().filter(|(i, _)| i % step == 0 || *i == last);
        // A node that is missing breaks the line. One left out hides less than can be seen.
        parts(kept.map(|(_, n)| canvas::place(app, data, rect, *n)))
    };
    let mut lines = Lines::default();
    let chosen = choose(app, rect, data, view);
    for (order, &(id, step)) in chosen.iter().enumerate() {
        let Some(object) = data.get(ObjectId::Way(id)) else { continue };
        let stroke = style_paint::stroke(&sheet.style_in(data, object, zoom, false), ink);
        lines.way(rect, order as f32, None, Stroke::new(stroke.width.min(WIDEST), stroke.color), None, line(id, step));
    }
    let picked = selected.into_iter().chain(panel.basic.extra.iter().copied());
    for (at, id) in picked.enumerate() {
        match id {
            ObjectId::Way(way) => {
                let count = nodes(data, way).map_or(0, <[_]>::len);
                let step = data.way_area(way).and_then(|a| size(app, rect, a)).map_or(1, |s| stride(count, s));
                lines.way(rect, (chosen.len() + at) as f32, None, Stroke::new(WIDEST + 1., accent), None, line(way, step));
            }
            ObjectId::Node(node) => {
                if let Some(p) = canvas::place(app, data, rect, node) {
                    painter.circle_filled(p, 4., accent);
                }
            }
            ObjectId::Relation(_) => {}
        }
    }
    if chosen.is_empty() {
        blocks(app, painter, rect, data, view, ink);
    }
    painter.add(lines.shape());
    !chosen.is_empty()
}

/// Where the nodes are, darker where denser.
fn blocks(app: &crate::RustGisApp, painter: &egui::Painter, rect: Rect, data: &Snapshot, view: Area, ink: Color32) {
    let mut blocks = std::collections::BTreeMap::<(i32, i32), usize>::new();
    for (cell, n) in data.crowd(view) {
        let mid = Position { lon_e7: (cell.west as i64 + cell.east as i64) / 2, lat_e7: (cell.south as i64 + cell.north as i64) / 2 };
        if let Some(p) = canvas::project(app, rect, mid).filter(|p| rect.contains(*p)) {
            *blocks.entry(((p.x / BLOCK).floor() as i32, (p.y / BLOCK).floor() as i32)).or_default() += n;
        }
    }
    let most = blocks.values().copied().max().unwrap_or(1).max(1) as f32;
    for ((x, y), n) in blocks {
        let shade = 40. + 160. * (n as f32 / most).sqrt();
        let mid = egui::pos2((x as f32 + 0.5) * BLOCK, (y as f32 + 0.5) * BLOCK);
        painter.circle_filled(mid, BLOCK * 0.6, Color32::from_rgba_unmultiplied(ink.r(), ink.g(), ink.b(), shade as u8));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_node_breaks_the_line() {
        let at = |x: f32| Some(egui::pos2(x, 0.));
        let sizes = |points: &[Option<Pos2>]| parts(points.iter().copied()).iter().map(|(_, p)| p.len()).collect::<Vec<_>>();
        assert_eq!(sizes(&[at(0.), at(1.), None, None, at(2.), at(3.), at(4.)]), [2, 3]);
        assert_eq!(sizes(&[None, at(0.), None, at(1.), at(2.), None]), [2]);
        assert!(sizes(&[at(0.), None, at(1.)]).is_empty() && sizes(&[]).is_empty());
    }

    #[test]
    fn a_way_keeps_as_many_points_as_can_be_seen() {
        for (count, size, points) in [(2, 0., 1), (2000, 0.5, 1), (2000, 300., 200), (5, 300., 4), (0, 10., 0)] {
            let step = stride(count, size);
            let drawn = count.saturating_sub(1).div_ceil(step);
            assert!(step >= 1 && drawn <= points, "{count} nodes on {size}: {drawn}");
        }
        assert_eq!(stride(5, 300.), 1);
    }
}
