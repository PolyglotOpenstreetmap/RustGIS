//! Draw directly from the working snapshot so edits and history share one hit-test surface.
use super::*;
use crate::mapview::{lonlat_to_screen, screen_to_lonlat};
use egui::{Color32, Pos2, Stroke};
use rustgis_engine::data::osm::spatial::Area;
use rustgis_engine::geom::Coord;

/// Above this many nodes in the cells a view touches, node dots are left out: ways are drawn and
/// picked, and the selected node keeps its handle.
const DOTS: usize = 8_000;
/// Above this many, nothing is drawn object by object: where the data lies is shown instead.
const LINES: usize = 80_000;
/// The side, in screen points, of a block of the overview.
const BLOCK: f32 = 12.;

fn distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let v = b - a;
    let t = ((p - a).dot(v) / v.length_sq().max(f32::EPSILON)).clamp(0., 1.);
    p.distance(a + t * v)
}

pub(crate) fn handle(app: &mut crate::RustGisApp, ui: &mut egui::Ui, rect: egui::Rect, resp: &egui::Response) {
    let mut background = std::mem::take(&mut app.osm_editor.imagery);
    background.paint(app, ui, rect);
    app.osm_editor.imagery = background;
    let panel = &app.osm_editor;
    let Some(editor) = panel.editor.clone() else { return };
    let data = &editor.document().snapshot;
    let relation = panel.id.and_then(|id| data.get(id)).and_then(|o| match &o.element {
        Element::Relation { members, .. } => Some(members.as_slice()),
        _ => None,
    });
    let selected_id = match relation {
        Some(members) => members.get(panel.slot.saturating_sub(1)).map(|m| m.target),
        None => panel.id,
    };
    let painter = ui.painter_at(rect);

    let ink = Color32::from_rgb(35, 137, 219);
    let accent = Color32::from_rgb(231, 126, 29);
    let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos()).filter(|p| rect.contains(*p));
    let project =
        |p: Position| lonlat_to_screen(app, rect, Coord::new(p.lon_e7 as f64 / 1e7, p.lat_e7 as f64 / 1e7)).filter(|p| p.is_finite());
    let inverse = |p: Pos2| {
        let c = screen_to_lonlat(app, rect, p)?;
        ((-180.0..=180.).contains(&c.x) && (-90.0..=90.).contains(&c.y))
            .then(|| Position { lon_e7: (c.x * 1e7).round() as i64, lat_e7: (c.y * 1e7).round() as i64 })
    };
    let locate = |n: NodeId| {
        let pos = node_position(data, n)?;
        project(if panel.id == Some(ObjectId::Node(n)) { panel.proposed.unwrap_or(pos) } else { pos })
    };
    let mut node = None;
    let mut way = None;
    let mut nearest = 10.;
    let mut line_distance = 6.;
    // What the view shows is asked of the snapshot's index, so a frame costs what is on screen.
    // A view whose corners are not all on the map, or which wraps round it, asks for everything.
    let corners = [rect.left_top(), rect.right_top(), rect.left_bottom(), rect.right_bottom()].map(inverse);
    let view = match (corners, inverse(rect.center())) {
        ([Some(a), Some(b), Some(c), Some(d)], Some(mid)) => {
            let all = [a, b, c, d];
            let (west, east) = (all.iter().map(|p| p.lon_e7).min().unwrap_or(0), all.iter().map(|p| p.lon_e7).max().unwrap_or(0));
            let (south, north) = (all.iter().map(|p| p.lat_e7).min().unwrap_or(0), all.iter().map(|p| p.lat_e7).max().unwrap_or(0));
            if (west..=east).contains(&mid.lon_e7) && (south..=north).contains(&mid.lat_e7) {
                Area { west: west as i32, south: south as i32, east: east as i32, north: north as i32 }
            } else {
                Area::WORLD
            }
        }
        _ => Area::WORLD,
    };
    let crowd: usize = data.crowd(view).map(|(_, n)| n).sum();
    if crowd > LINES {
        // Too much to draw or pick an object at a time: blocks say where it is, darker where denser.
        let mut blocks = std::collections::BTreeMap::<(i32, i32), usize>::new();
        for (cell, n) in data.crowd(view) {
            let mid = Position { lon_e7: (cell.west as i64 + cell.east as i64) / 2, lat_e7: (cell.south as i64 + cell.north as i64) / 2 };
            if let Some(p) = project(mid).filter(|p| rect.contains(*p)) {
                *blocks.entry(((p.x / BLOCK).floor() as i32, (p.y / BLOCK).floor() as i32)).or_default() += n;
            }
        }
        let most = blocks.values().copied().max().unwrap_or(1).max(1) as f32;
        for ((x, y), n) in blocks {
            let shade = 40. + 160. * (n as f32 / most).sqrt();
            let block = egui::Rect::from_min_size(egui::pos2(x as f32 * BLOCK, y as f32 * BLOCK), egui::vec2(BLOCK, BLOCK));
            painter.rect_filled(block, 0., Color32::from_rgba_unmultiplied(ink.r(), ink.g(), ink.b(), shade as u8));
        }
        painter.text(
            rect.center_top() + egui::vec2(0., 44.),
            egui::Align2::CENTER_TOP,
            crate::i18n::fmt("{n} nodes in view. Zoom in to see and edit them.", &[("n", &crowd.to_string())]),
            egui::FontId::proportional(14.),
            ui.visuals().strong_text_color(),
        );
        return;
    }
    // The selected node, being moved: it and the ways through it are drawn at the proposed place
    // even when the index, which knows where they lie now, has them out of view.
    let moving = match selected_id {
        Some(ObjectId::Node(n)) if panel.proposed.is_some() && panel.id == selected_id => Some(n),
        _ => None,
    };
    let mut ways = data.ways_in(view);
    if let Some(n) = moving {
        for parent in data.parents(ObjectId::Node(n)) {
            if let ObjectId::Way(w) = parent.parent
                && !ways.contains(&w)
            {
                ways.push(w);
            }
        }
    }
    let legs = panel.stops.as_ref().filter(|r| r.show_legs);
    for id in ways {
        let Some(o) = data.get(ObjectId::Way(id)) else { continue };
        let Element::Way { nodes, .. } = &o.element else { continue };
        if o.metadata.action == Some(Action::Delete) || o.metadata.visible == Some(false) {
            continue;
        }
        let selected = selected_id == Some(o.id());
        let stroke = if selected { Stroke::new(4., accent) } else { Stroke::new(2.5, ink) };
        for (index, pair) in nodes.windows(2).enumerate() {
            let (Some(a), Some(b)) = (locate(pair[0]), locate(pair[1])) else { continue };
            if !rect.intersects(egui::Rect::from_two_pos(a, b)) {
                continue;
            }
            let stroke = if let Some(report) = legs
                && !selected
            {
                if let Some(color) = report.colors.get(&(id, index)) {
                    painter.line_segment([a, b], Stroke::new(8., Color32::WHITE));
                    Stroke::new(5., *color)
                } else {
                    Stroke::new(1.5, Color32::from_gray(175))
                }
            } else {
                stroke
            };
            painter.line_segment([a, b], stroke);
            if let Some(p) = pointer {
                let d = distance(p, a, b);
                if d < line_distance {
                    line_distance = d;
                    way = Some(o.id());
                }
            }
        }
    }
    let mut drag = None;
    // Crowded: only the selected node, which keeps its handle and label.
    let chosen = match selected_id {
        Some(ObjectId::Node(n)) => Some(n),
        _ => None,
    };
    let dots: Box<dyn Iterator<Item = NodeId>> = if crowd > DOTS {
        Box::new(chosen.into_iter())
    } else {
        Box::new(data.nodes_in(view).filter(move |n| Some(*n) != moving).chain(moving))
    };
    for id in dots {
        let Some(o) = data.get(ObjectId::Node(id)) else { continue };
        let Some(p) = locate(id).filter(|p| rect.contains(*p)) else { continue };
        let selected = selected_id == Some(o.id());
        if let Some(mouse) = pointer {
            let d = p.distance(mouse);
            if d < nearest {
                nearest = d;
                node = Some(id);
            }
        }
        if legs.is_some() && !selected {
            continue;
        }
        painter.circle_filled(p, 4., if selected { accent } else { ink });
        if selected && relation.is_none() && panel.tool == Tool::Select && panel.job.is_none() {
            painter.circle_stroke(p, 8., Stroke::new(3., ink));
            let handle = ui.interact(
                egui::Rect::from_center_size(p, egui::vec2(22., 22.)),
                ui.scope_id().with(("osm-node", id)),
                egui::Sense::drag(),
            );
            if handle.dragged() {
                drag = handle.interact_pointer_pos().filter(|p| rect.contains(*p)).and_then(inverse);
            }
        }
        if selected || node == Some(id) {
            let title = o.tags.iter().find(|(k, _)| k == "name").map(|(_, v)| v.chars().take(50).collect::<String>()).unwrap_or_default();
            painter.text(
                p + egui::vec2(10., -10.),
                egui::Align2::LEFT_BOTTOM,
                format!("{} {title}", id.0),
                egui::FontId::proportional(13.),
                ui.visuals().text_color(),
            );
        }
    }
    // With the dots left out, Snap still finds the nodes near the pointer: asked of the index
    // around it, so drawing joins what is there. Selection keeps to what is drawn.
    if crowd > DOTS
        && panel.snap
        && panel.tool != Tool::Select
        && let Some(mouse) = pointer
        && let (Some(a), Some(b)) = (inverse(mouse - egui::vec2(nearest, nearest)), inverse(mouse + egui::vec2(nearest, nearest)))
    {
        let around = Area {
            west: a.lon_e7.min(b.lon_e7) as i32,
            south: a.lat_e7.min(b.lat_e7) as i32,
            east: a.lon_e7.max(b.lon_e7) as i32,
            north: a.lat_e7.max(b.lat_e7) as i32,
        };
        for id in data.nodes_in(around) {
            if let Some(p) = locate(id).filter(|p| rect.contains(*p)) {
                let d = p.distance(mouse);
                if d < nearest {
                    nearest = d;
                    node = Some(id);
                }
            }
        }
    }
    let snap = node.filter(|_| panel.snap);
    if panel.tool != Tool::Select {
        let end = snap.and_then(locate).or(pointer);
        let mut last = None;
        for v in &panel.vertices {
            let screen = match v {
                Vertex::Existing(n) => locate(*n),
                Vertex::New(p) => project(*p),
            };
            if let Some(p) = screen {
                painter.circle_filled(p, 5., accent);
                if let Some(a) = last {
                    painter.line_segment([a, p], Stroke::new(3., accent));
                }
            }
            last = screen;
        }
        if let Some(p) = end {
            if snap.is_some() {
                painter.circle_stroke(p, 9., Stroke::new(2., accent));
            }
            if let Some(a) = last {
                painter.line_segment([a, p], Stroke::new(1.5, accent));
            }
        }
    }
    let coord = pointer.and_then(inverse);
    let panel = &mut app.osm_editor;
    if panel.stops.is_some() || panel.job.is_some() || panel.incoming.is_some() || panel.publish.reviewing() || panel.review.is_some() {
        return;
    }
    if let Some(p) = drag {
        panel.proposed = Some(p);
    }
    if !resp.clicked() {
        return;
    }
    match panel.tool {
        Tool::Select => {
            if let Some(id) = node.map(ObjectId::Node).or(way) {
                if let Some(members) = relation {
                    if let Some(slot) = relation::next_slot(members, id, panel.slot) {
                        panel.slot = slot;
                        panel.relation.reveal = true;
                        panel.message.clear();
                    } else {
                        panel.target = label(id);
                        panel.message = format!("{} is not a member. Ready to insert.", panel.target);
                    }
                } else {
                    panel.focus(id);
                }
            }
        }
        Tool::Point => {
            if let Some(n) = snap {
                panel.focus(ObjectId::Node(n));
            } else if let Some(p) = coord {
                panel.operation = Some(Operation::Point(p));
            }
        }
        Tool::Draw => {
            if let Some(v) = snap.map(Vertex::Existing).or_else(|| coord.map(Vertex::New))
                && panel.vertices.len() < 2000
                && panel.vertices.last() != Some(&v)
            {
                panel.vertices.push(v);
            }
        }
    }
    ui.ctx().request_repaint();
}
