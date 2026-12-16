//! Draw directly from the working snapshot so edits and history share one hit-test surface.
use super::*;
use crate::mapview::{lonlat_to_screen, screen_to_lonlat};
use egui::{Color32, Pos2, Stroke};
use rustgis_engine::geom::Coord;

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
    for o in data.objects() {
        let Element::Way { nodes, .. } = &o.element else { continue };
        if o.metadata.action == Some(Action::Delete) || o.metadata.visible == Some(false) {
            continue;
        }
        let selected = selected_id == Some(o.id());
        let stroke = if selected { Stroke::new(4., accent) } else { Stroke::new(2.5, ink) };
        for pair in nodes.windows(2) {
            let (Some(a), Some(b)) = (locate(pair[0]), locate(pair[1])) else { continue };
            if !rect.intersects(egui::Rect::from_two_pos(a, b)) {
                continue;
            }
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
    for o in data.objects() {
        let Element::Node { id, .. } = o.element else { continue };
        let Some(p) = locate(id).filter(|p| rect.contains(*p)) else { continue };
        let selected = selected_id == Some(o.id());
        if let Some(mouse) = pointer {
            let d = p.distance(mouse);
            if d < nearest {
                nearest = d;
                node = Some(id);
            }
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
    if panel.job.is_some() || panel.incoming.is_some() || panel.publish.reviewing() || panel.review.is_some() {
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
