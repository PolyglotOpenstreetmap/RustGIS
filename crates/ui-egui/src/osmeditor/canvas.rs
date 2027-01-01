//! Draw directly from the working snapshot so edits and history share one hit-test surface.
use super::*;
use crate::mapview::{lonlat_to_screen, screen_to_lonlat};
use egui::{Color32, Pos2, Stroke};
use rustgis_engine::data::osm::spatial::Area;
use rustgis_engine::geom::Coord;
use rustgis_osm_editor::edit::EdgeSnap;

/// Above this many nodes in the cells a view touches, node dots are left out: ways are drawn and
/// picked, and the selected node keeps its handle.
const DOTS: usize = 8_000;
/// Above this many, only the main roads and tracks are drawn, simplified, and nothing is picked.
const LINES: usize = 80_000;
/// How small a way may be on the screen before it is left out, in points, with that many nodes.
const SPECK: f32 = 10.;

fn has_custom_symbol(style: &rustgis_osm_editor::mapcss::Style<'_, '_>) -> bool {
    style.symbol_shape.is_some()
        || style.symbol_size.is_some()
        || style.color.is_some()
        || style.symbol_fill_color.is_some()
        || style.symbol_stroke_color.is_some()
        || style.symbol_stroke_width.is_some()
}

// The middle of what is seen of a segment, for its label.
fn visible_midpoint(rect: egui::Rect, a: Pos2, b: Pos2) -> Option<Pos2> {
    style_paint::inside(rect, a, b).map(|(lo, hi)| a.lerp(b, (lo + hi) * 0.5))
}

fn distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let v = b - a;
    let t = ((p - a).dot(v) / v.length_sq().max(f32::EPSILON)).clamp(0., 1.);
    p.distance(a + t * v)
}

pub(super) fn project(app: &crate::RustGisApp, rect: egui::Rect, p: Position) -> Option<Pos2> {
    lonlat_to_screen(app, rect, Coord::new(p.lon_e7 as f64 / 1e7, p.lat_e7 as f64 / 1e7)).filter(|p| p.is_finite())
}

fn inverse(app: &crate::RustGisApp, rect: egui::Rect, p: Pos2) -> Option<Position> {
    let c = screen_to_lonlat(app, rect, p)?;
    ((-180.0..=180.).contains(&c.x) && (-90.0..=90.).contains(&c.y))
        .then(|| Position { lon_e7: (c.x * 1e7).round() as i64, lat_e7: (c.y * 1e7).round() as i64 })
}

/// What the view shows, to ask the snapshot's index for, so a frame costs what is on screen.
/// A view whose corners are not all on the map, or which wraps round it, asks for everything.
fn visible(app: &crate::RustGisApp, rect: egui::Rect) -> Area {
    let inverse = |p| inverse(app, rect, p);
    let corners = [rect.left_top(), rect.right_top(), rect.left_bottom(), rect.right_bottom()].map(inverse);
    match (corners, inverse(rect.center())) {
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
    }
}

/// Gives a primary-button drag that starts on a vertex, a midpoint or the selection to an edit,
/// or starts a selection box. It runs before the map pans, which leaves such a drag alone
/// ([`Panel::pan`]), and so before anything is painted: [`handle`] then carries the drag on.
pub(crate) fn begin_drag(app: &mut crate::RustGisApp, ui: &egui::Ui, rect: egui::Rect, resp: &egui::Response) {
    let panel = &app.osm_editor;
    if !resp.drag_started_by(egui::PointerButton::Primary)
        || panel.held()
        || panel.basic.pending()
        || panel.tool != Tool::Select
        || panel.proposed.is_some()
        || panel.operation.is_some()
        || matches!(panel.id, Some(ObjectId::Relation(_)))
    {
        return;
    }
    let (Some(editor), Some(origin)) = (panel.editor.clone(), ui.input(|i| i.pointer.press_origin())) else { return };
    let data = &editor.document().snapshot;
    let view = visible(app, rect);
    let crowd: usize = data.crowd(view).map(|(_, n)| n).sum();
    if crowd > LINES {
        return;
    }
    let selected = |id: ObjectId| panel.id == Some(id) || panel.basic.extra.contains(&id);
    let locate = |n: NodeId| project(app, rect, data.position(n)?);
    let mut over_selection = false;
    let mut vertex = None;
    let mut midpoint = None;
    for id in data.ways_in(view).into_iter().filter(|id| selected(ObjectId::Way(*id))) {
        let Some(o) = data.get(ObjectId::Way(id)) else { continue };
        let Element::Way { nodes, .. } = &o.element else { continue };
        if !o.is_live() {
            continue;
        }
        for (index, pair) in nodes.windows(2).enumerate() {
            let (Some(a), Some(b)) = (locate(pair[0]), locate(pair[1])) else { continue };
            if !rect.intersects(egui::Rect::from_two_pos(a, b)) {
                continue;
            }
            over_selection |= distance(origin, a, b) < 7.;
            if a.distance(b) > 34. && origin.distance(a.lerp(b, 0.5)) < 8. {
                midpoint = Some((id, index + 1));
            }
        }
    }
    // Only what is drawn is picked: in a crowded view, the selected node alone.
    let nodes: Vec<NodeId> = match panel.id {
        Some(ObjectId::Node(n)) if crowd > DOTS => vec![n],
        _ if crowd > DOTS => vec![],
        _ => data.nodes_in(view).collect(),
    };
    for id in nodes {
        let Some(p) = locate(id).filter(|p| rect.contains(*p)) else { continue };
        if panel.basic.extra.is_empty() && origin.distance(p) < 8. {
            vertex = Some(id);
        }
        over_selection |= selected(ObjectId::Node(id)) && origin.distance(p) < 10.;
    }
    let modifiers = ui.input(|i| i.modifiers);
    let josm = panel.profile == interaction::Profile::Josm;
    let start = inverse(app, rect, origin);
    let basic = &mut app.osm_editor.basic;
    if josm && modifiers.command && (modifiers.shift || modifiers.alt) {
        basic.drag_way = true;
        basic.anchor = start;
        basic.pixels = 0.;
        basic.spin = modifiers.shift;
        basic.resize = !modifiers.shift;
    } else if let Some(n) = vertex
        && !modifiers.shift
    {
        basic.drag_node = Some(n);
    } else if let Some(edge) = midpoint {
        basic.edge = Some(edge);
    } else if josm && over_selection && !modifiers.shift {
        basic.drag_way = true;
        basic.anchor = start;
    } else if josm || modifiers.shift {
        basic.outline.push(origin);
    }
}

/// Where a node is on the map, if the copy has it.
pub(super) fn place(app: &crate::RustGisApp, data: &Snapshot, rect: egui::Rect, id: NodeId) -> Option<Pos2> {
    project(app, rect, data.position(id)?)
}

pub(crate) fn handle(app: &mut crate::RustGisApp, ui: &mut egui::Ui, rect: egui::Rect, resp: &egui::Response) {
    draw(app, ui, rect, resp);
    route::paint(app, ui, rect);
    if std::mem::take(&mut app.osm_editor.basic.dropped) {
        app.osm_editor.drop_now();
        ui.ctx().request_repaint();
    }
    if std::mem::take(&mut app.osm_editor.basic.ring) {
        if let Err(e) = app.osm_editor.act("splitRoundabout", [0.; 4]) {
            app.osm_editor.message = crate::i18n::t(&e).to_owned();
        }
        ui.ctx().request_repaint();
    }
    context::show(app, ui, rect);
}

fn draw(app: &mut crate::RustGisApp, ui: &mut egui::Ui, rect: egui::Rect, resp: &egui::Response) {
    let mut background = std::mem::take(&mut app.osm_editor.imagery);
    background.paint(app, ui, rect);
    app.osm_editor.imagery = background;
    let photo_click = show_street(app, ui, rect, resp);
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
    // The selection's red, as in JOSM: purer than any road's, so it is seen on all of them.
    let accent = Color32::from_rgb(255, 20, 20);
    let pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos()).filter(|p| rect.contains(*p));
    let project = |p: Position| project(app, rect, p);
    let inverse = |p: Pos2| inverse(app, rect, p);
    let modifiers = ui.input(|i| i.modifiers);
    let josm = panel.profile == interaction::Profile::Josm;
    let mut insert = None;
    let mut edge_hit = None;
    // A stop position is always on a road, so there it doesn't depend on Snap.
    let stopping = panel.tool == Tool::Stop;
    let edging = panel.tool == Tool::Edge;
    let edited = panel.edited_route();
    // The nearest road or track that a run can be of, and the stretch of it.
    let mut run_hit = None;
    let mut run_distance = 6.;
    let cutting = panel.tool == Tool::Piece;
    // The second place is on a way that the first one is on.
    let cut = match panel.cuts.as_slice() {
        [first] if cutting => Some(rustgis_transit::piece::ways(data, *first)),
        _ => None,
    };
    let cuttable = |o: &rustgis_engine::data::osm::model::Object| {
        rustgis_transit::piece::suits(o) && cut.as_ref().is_none_or(|ways| ways.iter().any(|way| o.id() == ObjectId::Way(*way)))
    };
    let fits = |n: NodeId| {
        (!stopping || rustgis_transit::position::suits_node(data, n))
            && (!cutting || data.parents(ObjectId::Node(n)).any(|p| data.get(p.parent).is_some_and(cuttable)))
    };
    let snapping = stopping || cutting || panel.snap && !edging && !(if josm { modifiers.command } else { modifiers.alt });
    let drawing = snapping && panel.tool != Tool::Select;
    let dragged = panel.basic.drag_node;
    let connecting = dragged.is_some() && snapping;
    let mut candidates = Vec::new();
    let mut hits = Vec::new();
    let mut enclosed = Vec::new();
    let outline = &panel.basic.outline;
    let selecting = !outline.is_empty();
    let locate = |n: NodeId| {
        if let Some(&pos) = panel.basic.moves.get(&n) {
            return project(pos);
        }
        let pos = data.position(n)?;
        project(if panel.id == Some(ObjectId::Node(n)) { panel.proposed.unwrap_or(pos) } else { pos })
    };
    let mut node = None;
    let mut way = None;
    let mut nearest = 10.;
    let mut line_distance = 6.;
    let view = visible(app, rect);
    let crowd: usize = data.crowd(view).map(|(_, n)| n).sum();
    if crowd > LINES {
        // Too much to draw or pick an object at a time.
        let more = overview::paint(app, &painter, rect, data, view, selected_id);
        let text = if more {
            "{n} nodes in view. Only the main roads and tracks are shown. Zoom in to see and edit the rest."
        } else {
            "{n} nodes in view. Zoom in to see and edit them."
        };
        let text = crate::i18n::fmt(text, &[("n", &crowd.to_string())]);
        let galley = painter.layout_no_wrap(text, egui::FontId::proportional(14.), ui.visuals().strong_text_color());
        let place = egui::Align2::CENTER_TOP.anchor_size(rect.center_top() + egui::vec2(0., 44.), galley.size());
        painter.rect_filled(place.expand(5.), 4., ui.visuals().panel_fill);
        painter.galley(place.min, galley, ui.visuals().strong_text_color());
        // A drag begun before zooming out ends here too, or it would go on with no button held.
        if !resp.dragged_by(egui::PointerButton::Primary) && app.osm_editor.basic.release() {
            app.osm_editor.message = tl!("Nothing was changed. Zoom in to edit.").into();
        }
        return;
    }
    // The selected node, being moved: it and the ways through it are drawn at the proposed place
    // even when the index, which knows where they lie now, has them out of view.
    let moving = match selected_id {
        Some(ObjectId::Node(n)) if panel.proposed.is_some() && panel.id == selected_id => Some(n),
        _ => None,
    };
    let mut ways = data.ways_in(view);
    if crowd > DOTS {
        // The more there is, the larger something has to be to be seen. What is selected always is.
        let speck = SPECK * (crowd - DOTS) as f32 / (LINES - DOTS) as f32;
        ways.retain(|id| {
            panel.id == Some(ObjectId::Way(*id))
                || panel.basic.extra.contains(&ObjectId::Way(*id))
                || selected_id == Some(ObjectId::Way(*id))
                || data.way_area(*id).and_then(|a| overview::size(app, rect, a)).is_none_or(|size| size >= speck)
                || data.is_main(*id)
        });
    }
    if !panel.basic.moves.is_empty() {
        let mut visible: std::collections::BTreeSet<_> = ways.iter().copied().collect();
        for n in panel.basic.moves.keys() {
            for parent in data.parents(ObjectId::Node(*n)) {
                if let ObjectId::Way(id) = parent.parent
                    && visible.insert(id)
                {
                    ways.push(id);
                }
            }
        }
    }
    if let Some(n) = moving {
        for parent in data.parents(ObjectId::Node(n)) {
            if let ObjectId::Way(w) = parent.parent
                && !ways.contains(&w)
            {
                ways.push(w);
            }
        }
    }
    let legs = panel.stops.as_ref().filter(|r| r.show_legs && panel.id == Some(ObjectId::Relation(r.route)));
    let map = app.session.map();
    let zoom = crate::mapmenu::web_zoom(map.ground_res(), map.center_lonlat().y).floor() as u8;
    let sheet = panel.styles.drawn();
    let mut decorations = style_paint::Decorations::default();
    let fills = painter.add(egui::Shape::Noop);
    let under = painter.add(egui::Shape::Noop);
    let mut lines = style_paint::Lines::default();
    let mut arrows = Vec::new();
    for id in ways {
        let Some(o) = data.get(ObjectId::Way(id)) else { continue };
        let Element::Way { nodes, .. } = &o.element else { continue };
        if !o.is_live() {
            continue;
        }
        let selected = selected_id == Some(o.id()) || panel.basic.extra.contains(&o.id());
        if selecting && !nodes.is_empty() && nodes.iter().all(|n| locate(*n).is_some_and(|p| inside(outline, p, josm))) {
            enclosed.push(o.id());
        }
        let target = (drawing && !(matches!(panel.tool, Tool::Extend(_)) && panel.id == Some(o.id())))
            || (connecting && !dragged.is_some_and(|n| nodes.contains(&n)));
        let style = sheet.style_in(data, o, zoom, selected);
        let mut anchor = None;
        let mut length = 0.;
        let stroke = style_paint::stroke(&style, ink);
        let casing = style_paint::casing(&style, stroke);
        if legs.is_none() && style.fill_color.is_some() {
            let count = nodes.len().saturating_sub(1);
            decorations.fill(&style, count, nodes.iter().take(count).map(|id| locate(*id)));
        }
        // The parts of the way in view, each with the length of the way before it.
        let mut runs: Vec<(f32, Vec<Pos2>)> = Vec::new();
        let (mut along, mut joined) = (0., false);
        // Which way the selection runs is shown once at least, however short its segments.
        let (drawn, mut longest) = (arrows.len(), None);
        for (index, pair) in nodes.windows(2).enumerate() {
            let (Some(a), Some(b)) = (locate(pair[0]), locate(pair[1])) else {
                joined = false;
                continue;
            };
            let before = along;
            along += a.distance(b);
            if !rect.intersects(egui::Rect::from_two_pos(a, b)) {
                joined = false;
                continue;
            }
            if let Some(report) = legs.filter(|_| !selected) {
                let (outer, inner) = match report.colors.get(&(id, index)) {
                    Some(color) => (Some(Stroke::new(8., Color32::WHITE)), Stroke::new(5., *color)),
                    None => (None, Stroke::new(1.5, Color32::from_gray(175))),
                };
                lines.way(rect, if outer.is_some() { 1. } else { 0. }, outer, inner, None, vec![(before, vec![a, b])]);
            } else {
                match runs.last_mut().filter(|_| joined) {
                    Some((_, run)) => run.push(b),
                    None => runs.push((before, vec![a, b])),
                }
                joined = true;
            }
            if style.text.is_some()
                && legs.is_none()
                && a.distance_sq(b) > length
                && let Some(mid) = visible_midpoint(rect, a, b)
            {
                anchor = Some(mid);
                length = a.distance_sq(b);
            }
            if selected {
                // On the part in view: the rest may be far longer.
                if let Some((lo, hi)) = style_paint::inside(rect, a, b) {
                    let (a, b) = (a.lerp(b, lo), a.lerp(b, hi));
                    if a.distance(b) > 64. {
                        arrows.push((a, b));
                    } else if longest.is_none_or(|(c, d): (Pos2, Pos2)| c.distance(d) < a.distance(b)) {
                        longest = Some((a, b));
                    }
                }
            }
            if selected
                && relation.is_none()
                && panel.tool == Tool::Select
                && !panel.basic.pending()
                && panel.review.is_none()
                && a.distance(b) > 34.
            {
                let mid = a.lerp(b, 0.5);
                painter.circle_filled(mid, 6., Color32::WHITE);
                painter.text(mid, egui::Align2::CENTER_CENTER, if josm { "+" } else { "▲" }, egui::FontId::proportional(14.), accent);
            }
            if let Some(p) = pointer {
                let d = distance(p, a, b);
                if edging && d < run_distance && rustgis_transit::edge::suits(data, o, edited) {
                    run_hit = Some((id, index));
                    run_distance = d;
                }
                if d < 6. && !hits.contains(&o.id()) {
                    hits.push(o.id());
                }
                if target && d < 6. && (!stopping || rustgis_transit::position::suits(o)) && (!cutting || cuttable(o)) {
                    let v = b - a;
                    let fraction = (p - a).dot(v) / v.length_sq();
                    if fraction > 0. && fraction < 1. {
                        candidates.push((id, index, f64::from(fraction)));
                    }
                }
                if d < line_distance {
                    edge_hit = Some((id, index + 1));
                    line_distance = d;
                    way = Some(o.id());
                }
            }
        }
        if arrows.len() == drawn {
            arrows.extend(longest);
        }
        if !runs.is_empty() {
            // The selection lies over everything else, outlined.
            let (z, outer, inner) = if !selected {
                (style.z_index.unwrap_or(0.), casing, stroke)
            } else if style.color.is_some() && legs.is_none() {
                (f32::INFINITY, Some(Stroke::new(stroke.width + 6., accent)), stroke)
            } else {
                (f32::INFINITY, None, Stroke::new(stroke.width.max(4.), accent))
            };
            lines.way(rect, z, outer, inner, style.dashes.filter(|_| legs.is_none()), runs);
        }
        if let Some(point) = anchor {
            decorations.label(&painter, point - egui::vec2(0., stroke.width * 0.5 + 2.), &style);
        }
    }
    painter.set(fills, decorations.fills());
    decorations.skipped |= lines.solid;
    painter.set(under, lines.shape());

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
    // The inspector gives the ID of what is selected; what is only pointed at has it here.
    let draw_title = |p: Pos2, o: &rustgis_engine::data::osm::model::Object, with_id: bool| {
        let title: String = names::short_of(o).chars().take(50).collect();
        let id = Some(label(o.id())).filter(|id| with_id && *id != title).unwrap_or_default();
        painter.text(
            p + egui::vec2(10., -10.),
            egui::Align2::LEFT_BOTTOM,
            names::line(&[&title, &id]),
            egui::FontId::proportional(13.),
            ui.visuals().text_color(),
        );
    };
    // Keep one spare because the final hover target gets its own title.
    let mut labels = Vec::new();
    let mut hovered = None;
    for id in dots {
        let Some(o) = data.get(ObjectId::Node(id)) else { continue };
        let Some(p) = locate(id).filter(|p| rect.contains(*p)) else { continue };
        let selected = selected_id == Some(o.id()) || panel.basic.extra.contains(&o.id());
        if selecting && inside(outline, p, josm) {
            enclosed.push(o.id());
        }
        if let Some(mouse) = pointer {
            let d = p.distance(mouse);
            if d < 10. {
                hits.push(o.id());
            }
            if d < nearest && panel.basic.drag_node != Some(id) && fits(id) {
                nearest = d;
                node = Some(id);
            }
        }
        if legs.is_some() && !selected {
            continue;
        }
        let style = sheet.style_in(data, o, zoom, selected);
        let radius = style.symbol_size.unwrap_or(8.) * 0.5;
        if selected && (legs.is_some() || !has_custom_symbol(&style)) {
            painter.circle_filled(p, 4., accent);
        } else {
            if selected {
                painter.circle_filled(p, radius * 1.5 + 2., accent);
            }
            style_paint::symbol(&painter, p, &style, ink);
            if !selected && style.text.is_some() && decorations.reserve_label(labels.len()) {
                labels.push((id, p - egui::vec2(0., radius + 2.), style));
            }
        }
        if selected
            && panel.basic.extra.is_empty()
            && !panel.basic.pending()
            && relation.is_none()
            && panel.tool == Tool::Select
            && panel.job.is_none()
        {
            painter.circle_stroke(p, radius + 4., Stroke::new(3., ink));
        }
        if selected || node == Some(id) {
            if selected {
                draw_title(p, o, false);
            } else {
                hovered = Some((id, p, o));
            }
        }
    }
    for (id, pos, style) in labels {
        if Some(id) != node {
            decorations.label(&painter, pos, &style);
        }
    }
    if let Some((_, p, o)) = hovered.filter(|(id, ..)| Some(*id) == node) {
        draw_title(p, o, true);
    }
    // Over the names, which would hide them.
    for (a, b) in arrows {
        style_paint::arrow(&painter, a, b, accent);
    }
    decorations.notice(&painter);
    // With the dots left out, Snap still finds the nodes near the pointer: asked of the index
    // around it, so drawing joins what is there. Selection keeps to what is drawn.
    if crowd > DOTS
        && (drawing || connecting || (dragged.is_some() && josm && modifiers.command))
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
                if d < nearest && panel.basic.drag_node != Some(id) && fits(id) {
                    nearest = d;
                    node = Some(id);
                }
            }
        }
    }
    let snap = node.filter(|_| snapping);
    let first = panel.vertices.first().and_then(|v| match v {
        Vertex::OnEdge(s) => project(s.point()),
        Vertex::New(p) => project(*p),
        Vertex::Existing(n) => locate(*n),
    });
    let close = panel.vertices.len() >= 3 && first.zip(pointer).is_some_and(|(a, b)| a.distance(b) < 10.);
    let closing = close && !matches!(panel.tool, Tool::Extend(_));
    let mut blocked = false;
    let mut edge = None;
    if (drawing || connecting) && !closing && snap.is_none() && !candidates.is_empty() {
        if candidates.len() > 1 {
            let preferred: Vec<_> = candidates.iter().copied().filter(|(w, _, _)| panel.id == Some(ObjectId::Way(*w))).collect();
            if preferred.len() == 1 {
                candidates = preferred;
            }
        }
        let hint = if let [(way, index, t)] = candidates.as_slice() {
            match EdgeSnap::interpolated(data, *way, *index, *t, |a, b| inverse(project(a)?.lerp(project(b)?, *t as f32))) {
                Ok(s) => {
                    edge = Some(s);
                    let way = names::short(data, ObjectId::Way(*way));
                    crate::i18n::fmt("Insert on {way} · #{n}", &[("way", &way), ("n", &(index + 1).to_string())])
                }
                Err(e) => {
                    blocked = true;
                    e
                }
            }
        } else {
            blocked = true;
            tl!("Multiple edges. Zoom in or select a way before drawing.").to_owned()
        };
        if let Some(p) = pointer {
            let at = p + egui::vec2(12., -28.);
            let galley = painter.layout_no_wrap(hint, egui::FontId::proportional(13.), Color32::WHITE);
            let at = egui::pos2(at.x.min(rect.right() - galley.size().x - 6.), at.y.max(rect.top() + 5.));
            painter.rect_filled(egui::Rect::from_min_size(at, galley.size()).expand(4.), 3., Color32::from_rgb(35, 51, 70));
            painter.galley(at, galley, Color32::WHITE);
        }
    }
    if closing && let Some(p) = first {
        painter.circle_stroke(p, 10., Stroke::new(2., accent));
    }
    if panel.tool != Tool::Select {
        let end = if closing { first } else { snap.and_then(locate).or_else(|| edge.and_then(|s| project(s.point()))).or(pointer) };
        let mut last = None;
        for v in &panel.vertices {
            let screen = match v {
                Vertex::Existing(n) => locate(*n),
                Vertex::OnEdge(s) => project(s.point()),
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
            if panel.tool == Tool::Area
                && panel.vertices.len() >= 2
                && let Some(a) = first
            {
                painter.line_segment([a, p], Stroke::new(1.5, accent));
            }
            if edge.is_some() {
                painter.rect_stroke(
                    egui::Rect::from_center_size(p, egui::vec2(14., 14.)),
                    2.,
                    Stroke::new(2., accent),
                    egui::StrokeKind::Outside,
                );
            } else if snap.is_some() {
                painter.circle_stroke(p, 9., Stroke::new(2., accent));
            }
            if let Some(a) = last {
                painter.line_segment([a, p], Stroke::new(1.5, accent));
            }
        }
    }
    if selecting
        && let Some(&first) = outline.first()
        && let Some(&last) = outline.last()
    {
        if josm {
            painter.rect_stroke(egui::Rect::from_two_pos(first, last), 0., Stroke::new(2., accent), egui::StrokeKind::Inside);
        } else {
            if outline.len() > 1 {
                painter.add(egui::Shape::closed_line(outline.clone(), Stroke::new(2., accent)));
            }
        }
    }
    for at in &panel.cuts {
        use rustgis_transit::position::At;
        let place = match at {
            At::Node(n) => locate(*n),
            At::Edge(edge) => project(edge.point()),
        };
        if let Some(p) = place {
            painter.circle_filled(p, 6., accent);
            painter.circle_stroke(p, 6., Stroke::new(2., Color32::WHITE));
        }
    }
    if let Some(p) = panel.basic.drop_point.and_then(project) {
        painter.circle_filled(p, 6., accent);
    }
    let original = dragged.and_then(|n| data.position(n));
    let merge_target = node.filter(|_| dragged.is_some() && if josm { modifiers.command } else { snapping });
    if let Some(p) = merge_target.and_then(locate) {
        painter.circle_stroke(p, 9., Stroke::new(2., accent));
    } else if connecting && let Some(p) = edge.and_then(|s| project(s.point())) {
        painter.rect_stroke(egui::Rect::from_center_size(p, egui::vec2(14., 14.)), 2., Stroke::new(2., accent), egui::StrokeKind::Outside);
    }
    let coord = pointer.and_then(inverse);
    let hit = node.map(ObjectId::Node).or(way);
    let ready = relation.is_none() && panel.tool == Tool::Select && panel.proposed.is_none() && panel.operation.is_none();
    if ready
        && resp.double_clicked()
        && !josm
        && node.is_none()
        && let Some((id, at)) = edge_hit
        && let Some(p) = coord
    {
        insert = Some(Operation::Insert { way: id, at, point: Vertex::New(p) });
    }
    let panel = &mut app.osm_editor;
    if photo_click || panel.held() {
        return;
    }
    if ready {
        if panel.basic.moving {
            if let Some((a, p)) = panel.basic.anchor.zip(coord)
                && !resp.clicked()
                && ui.input(|i| i.pointer.delta() != egui::Vec2::ZERO)
            {
                let (x, y) = basic::offset(a, p);
                if let Err(e) = panel.plan(rustgis_osm_editor::edit::Transform::Translate(x, y)) {
                    panel.message = e;
                }
                ui.ctx().request_repaint();
            }
            if resp.clicked()
                && let Some(p) = coord
            {
                if let Some(a) = panel.basic.anchor.take() {
                    let (x, y) = basic::offset(a, p);
                    panel.basic.moving = false;
                    match panel.plan(rustgis_osm_editor::edit::Transform::Translate(x, y)) {
                        Ok(()) => panel.basic.dropped = josm,
                        Err(e) => panel.message = e,
                    }
                } else {
                    panel.basic.anchor = Some(p);
                }
            }
            return;
        }
        let stopped = resp.drag_stopped_by(egui::PointerButton::Primary);
        if let Some(n) = panel.basic.drag_node {
            if let Some(p) = coord {
                panel.basic.moves.insert(n, edge.map_or(p, EdgeSnap::point));
            }
            if stopped {
                panel.basic.cancel();
                if let Some(p) = coord {
                    panel.focus(ObjectId::Node(n));
                    if blocked {
                        panel.message = tl!("No move applied. Choose a single valid edge.").into();
                    } else if let Some(keep) = merge_target {
                        let [node, into] = [n, keep].map(|n| names::full(data, ObjectId::Node(n)));
                        let text = crate::i18n::fmt("Merge {node} into {keep}?", &[("node", &node), ("keep", &into)]);
                        panel.review = Some(basic::merging(&editor, n, keep, text));
                    } else if let (Some(edge), Some(original)) = (edge, original) {
                        panel.review = Some((
                            Operation::Connect { node: n, original, edge },
                            crate::i18n::fmt(
                                "Move {node} onto {way}? All ways using this node will move with it. Only loaded references are known.",
                                &[
                                    ("node", &names::short(data, ObjectId::Node(n))),
                                    ("way", &names::short(data, ObjectId::Way(edge.way()))),
                                ],
                            ),
                        ));
                    } else {
                        panel.proposed = Some(p);
                        panel.basic.dropped = josm;
                    }
                }
            }
            return;
        }
        if let Some((id, at)) = panel.basic.edge {
            panel.basic.drop_point = coord;
            if stopped {
                panel.basic.cancel();
                if let Some(p) = coord {
                    panel.review = Some((
                        Operation::Insert { way: id, at, point: Vertex::New(p) },
                        crate::i18n::fmt(
                            "Insert a new vertex in {way} at position {at}?",
                            &[("way", &names::short(data, ObjectId::Way(id))), ("at", &(at + 1).to_string())],
                        ),
                    ));
                    panel.basic.dropped = josm;
                }
            }
            return;
        }
        if panel.basic.drag_way {
            use rustgis_osm_editor::edit::Transform;
            panel.basic.pixels += resp.drag_delta().y;
            if let Some((a, p)) = panel.basic.anchor.zip(coord) {
                let (x, y) = basic::offset(a, p);
                let op = if panel.basic.spin {
                    Transform::Rotate(panel.basic.pixels as f64 * -0.5)
                } else if panel.basic.resize {
                    Transform::Scale((-panel.basic.pixels as f64 / 160.).exp())
                } else {
                    Transform::Translate(x, y)
                };
                if let Err(e) = panel.plan(op) {
                    panel.message = e;
                }
            }
            if stopped {
                panel.basic.release();
                if coord.is_none() {
                    panel.basic.cancel();
                }
                panel.basic.dropped = josm && !panel.basic.moves.is_empty();
            }
            return;
        }
        if !panel.basic.outline.is_empty() {
            if stopped {
                panel.basic.outline.clear();
                if enclosed.len() > 2000 {
                    panel.message = tl!("Select at most 2000 objects.").into();
                    return;
                }
                if enclosed.is_empty() && !modifiers.shift {
                    panel.deselect();
                }
                if !enclosed.is_empty() {
                    let mut add = modifiers.shift;
                    for id in enclosed {
                        panel.pick(id, add, false);
                        add = true;
                    }
                }
            } else if let Some(p) = pointer
                && panel.basic.outline.last().is_none_or(|a| p.distance(*a) > 2.)
            {
                if panel.basic.outline.len() >= 256 {
                    panel.basic.outline = panel.basic.outline.iter().step_by(2).copied().collect();
                }
                panel.basic.outline.push(p);
            }
            return;
        }
        if !panel.basic.moves.is_empty() {
            return;
        }
        if let Some(op) = insert {
            panel.review = Some((op, tl!("Insert a vertex on this edge?").into()));
            return;
        }
        if !josm {
            if resp.secondary_clicked()
                && let Some(id) = hit
                && panel.id != Some(id)
                && !panel.basic.extra.contains(&id)
            {
                panel.focus(id);
            }
            if resp.secondary_clicked() {
                panel.basic.context = coord;
            }
            // Its commands are for the selection. Without one a click still selects, below.
            if panel.id.is_some() {
                resp.context_menu(|ui| {
                    ui.set_max_width(230.);
                    basic::menu(ui, &mut panel.basic, panel.profile);
                    let hint = ui.ctx().format_shortcut(&commands::CUSTOMIZE);
                    if panel.why_not("customizeStop").is_none() && ui.button(tl!("Customize stop…")).on_hover_text(hint).clicked() {
                        if let Err(e) = panel.act("customizeStop", [0.; 4]) {
                            panel.message = crate::i18n::t(&e).to_owned();
                        }
                        ui.close();
                    }
                    let ring = |id| data.get(id).is_some_and(rustgis_transit::roundabout::suits);
                    if panel.id.is_some_and(ring) && ui.button(tl!("Split roundabout")).clicked() {
                        panel.basic.ring = true;
                        ui.close();
                    }
                    if panel.basic.request == Some("Move") {
                        panel.basic.anchor = panel.basic.context.take();
                    }
                    if panel.basic.request.is_some() {
                        ui.close();
                    }
                });
            }
        }
    }

    if !resp.clicked() || blocked {
        return;
    }
    match panel.tool {
        Tool::Select => {
            if panel.proposed.is_some() {
                return;
            }
            let target = if josm && modifiers.alt && !hits.is_empty() {
                let next = hits.iter().position(|v| Some(*v) == panel.id).map_or(0, |i| (i + 1) % hits.len());
                Some(hits[next])
            } else {
                hit
            };
            if let Some(id) = target {
                if let Some(members) = relation {
                    // The map stays usable with a relation selected: its members are found in the
                    // list, anything else is selected, and Shift offers it as a new member.
                    let slot = relation::next_slot(members, id, panel.slot);
                    if resp.double_clicked() || (slot.is_none() && !modifiers.shift) {
                        panel.focus(id);
                    } else if let Some(slot) = slot {
                        panel.show_member(slot);
                        panel.message.clear();
                    } else {
                        panel.target = label(id);
                        panel.message =
                            crate::i18n::fmt("{object} is not a member. Ready to insert.", &[("object", &names::short(data, id))]);
                    }
                } else {
                    panel.pick(id, modifiers.shift, if josm { modifiers.command } else { modifiers.shift });
                }
            } else if !modifiers.shift && !modifiers.command {
                panel.deselect();
            }
        }
        Tool::Point => {
            if let Some(n) = snap {
                panel.focus(ObjectId::Node(n));
            } else if let Some(s) = edge {
                panel.operation = Some(Operation::SnapPoint(s));
            } else if let Some(p) = coord {
                panel.operation = Some(Operation::Point(p));
            }
        }
        Tool::Stop => {
            use rustgis_transit::position::At;
            panel.stop_at = snap.map(At::Node).or(edge.map(At::Edge));
            if panel.stop_at.is_none() {
                panel.message = tl!("Click on a road or a track, where the vehicle stops.").into();
            }
        }
        Tool::Piece => {
            use rustgis_transit::position::At;
            let at = snap.map(At::Node).or(edge.map(At::Edge));
            panel.cut_at(data, at);
        }
        Tool::Edge => {
            if let Some((way, segment)) = run_hit {
                panel.select_run(data, way, segment, modifiers.shift || modifiers.command);
            } else {
                panel.message = tl!("Click on a road or a track that the vehicle of the route can use.").into();
            }
        }
        Tool::Draw | Tool::Area | Tool::Extend(_) => {
            if josm
                && panel.tool == Tool::Draw
                && panel.vertices.is_empty()
                && !modifiers.alt
                && !modifiers.shift
                && !modifiers.command
                && let Some(n) = node
                && let Some(ObjectId::Node(current)) = panel.id
                && n == current
            {
                panel.basic.request = None;
                if panel.action(ObjectId::Node(n), "Continue").is_ok() {
                    return;
                }
            }
            if josm
                && modifiers.shift
                && panel.vertices.is_empty()
                && let Some(p) = coord
            {
                panel.operation = Some(edge.map_or(Operation::Point(p), Operation::SnapPoint));
                return;
            }
            if close && !matches!(panel.tool, Tool::Extend(_)) {
                panel.operation = Some(Operation::Area(panel.vertices.clone()));
                return;
            }
            if resp.double_clicked() {
                panel.operation = interaction::finish(panel.id, &panel.tool, panel.profile, &panel.vertices);
                return;
            }
            if let Some(v) = snap.map(Vertex::Existing).or_else(|| edge.map(Vertex::OnEdge)).or_else(|| coord.map(Vertex::New))
                && panel.vertices.len() < 2000
                && panel.vertices.last() != Some(&v)
            {
                panel.vertices.push(v);
            }
        }
    }
    ui.ctx().request_repaint();
}

fn inside(path: &[Pos2], p: Pos2, rectangle: bool) -> bool {
    let (Some(&first), Some(&last)) = (path.first(), path.last()) else { return false };
    if rectangle {
        return egui::Rect::from_two_pos(first, last).contains(p);
    }
    let mut inside = false;
    let mut a = last;
    for &b in path {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        a = b;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;

    #[test]
    fn selected_nodes_keep_outline_only_symbols() -> Result<(), String> {
        let doc = xml::read(br#"<osm version="0.6"><node id="1" lat="50" lon="4"/></osm>"#).map_err(|e| e.to_string())?;
        let node = doc.snapshot.get(ObjectId::Node(NodeId(1))).ok_or("Missing node")?;
        for rule in ["symbol-stroke-color: red", "symbol-stroke-width: 3", "symbol-stroke-color: red; symbol-stroke-width: 3"] {
            let sheet = rustgis_osm_editor::mapcss::Sheet::parse(&format!("node:selected {{ {rule}; }}"))?;
            assert!(has_custom_symbol(&sheet.style(node, 15, true)), "{rule}");
            assert!(!has_custom_symbol(&sheet.style(node, 15, false)));
        }
        Ok(())
    }

    fn step(h: &mut Harness<'static, crate::RustGisApp>, event: egui::Event) {
        h.event(event);
        h.step();
    }

    fn press(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
    }

    /// The app with a copy of `text` open on node 1, in a view a hundredth of a degree wide round it.
    fn harness(text: &str) -> Harness<'static, crate::RustGisApp> {
        let mut app = crate::RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let start = r#"<osm version="0.6"><node id="1" lat="50" lon="4"/></osm>"#;
        h.state_mut().run("ui.osmTags", serde_json::json!({"object": "node 1", "text": start})).unwrap();
        let doc = xml::read(text.as_bytes()).unwrap();
        h.state_mut().osm_editor.editor = Some(Arc::new(Editor::new(doc).unwrap()));
        h.run_steps(4);
        zoom_to(&mut h, 0.005);
        h
    }

    fn zoom_to(h: &mut Harness<'static, crate::RustGisApp>, half: f64) {
        h.state_mut().run("map.zoomToExtent", serde_json::json!({"extent": [4. - half, 50. - half, 4. + half, 50. + half]})).unwrap();
        h.step();
    }

    /// Where node 1 is by the camera as it is now.
    fn node(h: &Harness<'static, crate::RustGisApp>) -> Pos2 {
        let app = h.state();
        let (rect, _) = app.map.view_rect.expect("a view");
        project(app, rect, Position { lon_e7: 40_000_000, lat_e7: 500_000_000 }).expect("on the map")
    }

    fn painted_at(h: &Harness<'static, crate::RustGisApp>, p: Pos2) -> bool {
        h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.center.distance(p) < 0.5))
    }

    /// The frame that pans is painted with the camera it moved to; a drag on a vertex moves that instead.
    #[test]
    fn a_pan_is_painted_in_its_own_frame_and_a_vertex_drag_does_not_pan() {
        let mut h = harness(r#"<osm version="0.6"><node id="1" lat="50" lon="4"/></osm>"#);
        let at = node(&h);
        assert!(painted_at(&h, at));
        let from = at + egui::vec2(60., 60.);
        step(&mut h, egui::Event::PointerMoved(from));
        step(&mut h, press(from, true));
        for n in 1..4 {
            let before = node(&h);
            step(&mut h, egui::Event::PointerMoved(from + egui::vec2(30., 20.) * n as f32));
            let now = node(&h);
            assert!(before.distance(now) > 20., "step {n} pans");
            assert!(painted_at(&h, now), "step {n} is painted where the camera now is");
        }
        step(&mut h, press(from + egui::vec2(90., 60.), false));
        h.step();

        let camera = h.state().session.map().camera;
        let from = node(&h);
        step(&mut h, egui::Event::PointerMoved(from));
        step(&mut h, press(from, true));
        step(&mut h, egui::Event::PointerMoved(from + egui::vec2(40., 0.)));
        assert_eq!(h.state().osm_editor.basic.drag_node, Some(NodeId(1)));
        step(&mut h, press(from + egui::vec2(40., 0.), false));
        assert_eq!(h.state().session.map().camera, camera);
        assert!(h.state().osm_editor.proposed.is_some() && !h.state().osm_editor.basic.pending());
    }

    fn click(h: &mut Harness<'static, crate::RustGisApp>, at: Pos2) {
        step(h, egui::Event::PointerMoved(at));
        step(h, press(at, true));
        step(h, press(at, false));
        h.run_steps(3);
    }

    fn key(h: &mut Harness<'static, crate::RustGisApp>, key: egui::Key, modifiers: egui::Modifiers) {
        h.event_modifiers(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }, modifiers);
        h.run_steps(4);
    }

    const TWO: &str = r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50.001" lon="4.001"/>
        <relation id="7"><member type="node" ref="1" role=""/></relation></osm>"#;

    /// A dragged node waits for an answer, which Enter gives; Undo is then the copy's, not the
    /// project's behind it.
    #[test]
    fn enter_applies_a_move_and_undo_stays_in_the_copy() {
        let mut h = harness(TWO);
        let place = |h: &Harness<'static, crate::RustGisApp>| {
            h.state().osm_editor.editor.as_ref().and_then(|e| e.document().snapshot.position(NodeId(1)))
        };
        h.state_mut().run("layer.rename", serde_json::json!({"layer": "Rivers", "name": "Own rivers"})).unwrap();
        h.run_steps(2);
        let (was, depth) = (place(&h), h.state().session.undo_depth());
        assert!(depth > 0, "the project has a change of its own to lose");
        let from = node(&h);
        step(&mut h, egui::Event::PointerMoved(from));
        step(&mut h, press(from, true));
        step(&mut h, egui::Event::PointerMoved(from + egui::vec2(40., 0.)));
        step(&mut h, press(from + egui::vec2(40., 0.), false));
        h.run_steps(3);
        assert!(h.state().osm_editor.question().is_some());
        assert_eq!(place(&h), was, "nothing moves unasked");
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        assert!(h.state().osm_editor.question().is_none());
        assert_ne!(place(&h), was);
        key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(place(&h), was);
        key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
        assert!(h.state().osm_editor.message.contains("Nothing to undo"), "{}", h.state().osm_editor.message);
        assert_eq!(h.state().session.undo_depth(), depth);
    }

    /// With a relation selected the map still selects: only a member stays a row of its list.
    #[test]
    fn a_click_leaves_a_selected_relation() {
        let mut h = harness(TWO);
        let relation = ObjectId::Relation(7);
        h.state_mut().osm_editor.focus(relation);
        h.run_steps(3);
        let member = node(&h);
        click(&mut h, member);
        assert_eq!(h.state().osm_editor.id, Some(relation));
        let app = h.state();
        let (rect, _) = app.map.view_rect.expect("a view");
        let other = project(app, rect, Position { lon_e7: 40_010_000, lat_e7: 500_010_000 }).expect("on the map");
        click(&mut h, other);
        assert_eq!(h.state().osm_editor.id, Some(ObjectId::Node(NodeId(2))));
    }

    fn drag(h: &mut Harness<'static, crate::RustGisApp>, from: Pos2, by: egui::Vec2) {
        step(h, egui::Event::PointerMoved(from));
        step(h, press(from, true));
        step(h, egui::Event::PointerMoved(from + by));
        step(h, press(from + by, false));
        h.run_steps(3);
    }

    const WAY: &str = r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50.001" lon="4.001"/>
        <node id="3" lat="49.999" lon="4.001"/>
        <way id="1"><nd ref="1"/><nd ref="2"/><tag k="cycleway:right" v="track"/><tag k="oneway" v="yes"/></way></osm>"#;

    /// In the JOSM profile a drag is done when it is let go, in one step Undo takes back: a node,
    /// a whole way and a new vertex. The iD profile still asks (above).
    #[test]
    fn a_josm_drag_is_applied_as_it_is_let_go() {
        let mut h = harness(WAY);
        h.state_mut().osm_editor.load_style("josm");
        let text =
            |h: &Harness<'static, crate::RustGisApp>| h.state().osm_editor.editor.as_ref().map(|e| xml::write(e.document()).unwrap());
        let before = text(&h);
        let screen = |h: &Harness<'static, crate::RustGisApp>, lon: i64, lat: i64| {
            let (rect, _) = h.state().map.view_rect.expect("a view");
            project(h.state(), rect, Position { lon_e7: lon, lat_e7: lat }).expect("on the map")
        };
        let check = |h: &mut Harness<'static, crate::RustGisApp>, what: &str| {
            let p = &h.state().osm_editor;
            assert!(p.question().is_none() && !p.occupied() && p.message.is_empty(), "{what}: {}", p.message);
            assert_ne!(text(h), before, "{what}");
            key(h, egui::Key::Z, egui::Modifiers::COMMAND);
            assert_eq!(text(h), before, "{what} is one step");
        };
        let from = node(&h);
        drag(&mut h, from, egui::vec2(-40., 30.));
        check(&mut h, "node");
        h.state_mut().osm_editor.focus(ObjectId::Way(1));
        h.run_steps(3);
        let quarter = screen(&h, 40_002_500, 500_002_500);
        drag(&mut h, quarter, egui::vec2(30., 40.));
        check(&mut h, "way");
        let middle = screen(&h, 40_005_000, 500_005_000);
        drag(&mut h, middle, egui::vec2(30., 40.));
        check(&mut h, "vertex");
    }

    /// The end a way goes on from isn't the mapper's to take back, nor is the edit before it then.
    #[test]
    fn undo_keeps_the_end_a_way_goes_on_from() {
        let mut h = harness(WAY);
        let way = ObjectId::Way(1);
        assert!(h.state_mut().osm_editor.commit(vec![Edit::Tag(way, "name".into(), Some("Dorp".into()))]));
        let end = Vertex::Existing(NodeId(2));
        let p = &mut h.state_mut().osm_editor;
        p.focus(way);
        p.tool = Tool::Extend(false);
        p.vertices = vec![end, Vertex::Existing(NodeId(3))];
        for _ in 0..2 {
            key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
            let p = &h.state().osm_editor;
            assert!(p.vertices == [end] && p.tool == Tool::Extend(false), "{} left", p.vertices.len());
            assert!(p.dirty(), "the edit before stays");
        }
    }

    /// The tool finds the road under a building's edge, stays for the next stop, and each is one step.
    #[test]
    fn a_click_with_the_stop_tool_is_on_the_road() {
        let mut h = harness(
            r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50" lon="4.002"/><node id="3" lat="50" lon="4.003"/>
            <node id="4" lat="50.00002" lon="4.0005"/><node id="5" lat="50.00002" lon="4.0015"/><node id="6" lat="50.002" lon="4"/>
            <way id="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary"/></way>
            <way id="2"><nd ref="2"/><nd ref="3"/><tag k="highway" v="primary"/></way>
            <way id="3"><nd ref="4"/><nd ref="5"/><tag k="building" v="yes"/></way>
            <relation id="9"><member type="way" ref="1" role=""/><member type="way" ref="2" role=""/>
            <tag k="type" v="route"/><tag k="route" v="bus"/></relation></osm>"#,
        );
        let screen = |h: &Harness<'static, crate::RustGisApp>, lon: i64, lat: i64| {
            let (rect, _) = h.state().map.view_rect.expect("a view");
            project(h.state(), rect, Position { lon_e7: lon, lat_e7: lat }).expect("on the map")
        };
        h.state_mut().osm_editor.snap = false;
        key(&mut h, egui::Key::K, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
        assert!(h.state().osm_editor.tool == Tool::Stop);
        // Nothing there to stop on.
        let off = screen(&h, 40_000_000, 500_020_000);
        click(&mut h, off);
        assert!(!h.state().osm_editor.dirty() && h.state().osm_editor.message.contains("road"), "{}", h.state().osm_editor.message);

        let on = screen(&h, 40_010_000, 500_000_000);
        click(&mut h, on);
        let p = &h.state().osm_editor;
        let Some(ObjectId::Node(node)) = p.id else { panic!("{}", p.message) };
        let data = &p.editor.as_ref().expect("a copy").document().snapshot;
        assert!(
            data.get(ObjectId::Node(node)).is_some_and(|o| o.tags.iter().any(|(k, v)| k == "public_transport" && v == "stop_position"))
        );
        let Some(Element::Way { nodes, .. }) = data.get(ObjectId::Way(1)).map(|o| &o.element) else { panic!("the road") };
        assert_eq!(nodes[..], [NodeId(1), node], "split, as the route ends there");
        assert!(p.tool == Tool::Stop && p.message.contains("split"), "{}", p.message);
        key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
        assert!(!h.state().osm_editor.dirty(), "one step");
        assert!(h.state().osm_editor.tool == Tool::Stop, "for another try");
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(h.state().osm_editor.tool == Tool::Select);
    }

    /// A click selects from fork to fork, whatever Snap is, and Shift adds the run that goes on.
    #[test]
    fn a_click_with_the_edge_tool_selects_the_run() {
        let mut h = harness(
            r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50" lon="4.001"/><node id="3" lat="50" lon="4.002"/>
            <node id="4" lat="50" lon="4.003"/><node id="5" lat="50.001" lon="4.002"/><node id="6" lat="50.00002" lon="4.0002"/><node id="7" lat="50.00002" lon="4.0008"/>
            <way id="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary"/></way>
            <way id="2"><nd ref="3"/><nd ref="2"/><tag k="highway" v="primary"/></way>
            <way id="3"><nd ref="4"/><nd ref="3"/><tag k="highway" v="primary"/></way>
            <way id="4"><nd ref="3"/><nd ref="5"/><tag k="highway" v="residential"/></way>
            <way id="5"><nd ref="6"/><nd ref="7"/><tag k="building" v="yes"/></way></osm>"#,
        );
        let screen = |h: &Harness<'static, crate::RustGisApp>, lon: i64, lat: i64| {
            let (rect, _) = h.state().map.view_rect.expect("a view");
            project(h.state(), rect, Position { lon_e7: lon, lat_e7: lat }).expect("on the map")
        };
        key(&mut h, egui::Key::K, egui::Modifiers::COMMAND);
        assert!(h.state().osm_editor.tool == Tool::Edge && h.state().ui.command_search.is_none());
        let on = screen(&h, 40_005_000, 500_000_000);
        click(&mut h, on);
        let selected = |h: &Harness<'static, crate::RustGisApp>| h.state().osm_editor.selection();
        assert_eq!(selected(&h), [1, 2].map(ObjectId::Way), "{}", h.state().osm_editor.message);
        assert!(h.state().osm_editor.tool == Tool::Edge && !h.state().osm_editor.dirty());

        let next = screen(&h, 40_025_000, 500_000_000);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        let modifiers = egui::Modifiers::SHIFT;
        h.event(egui::Event::PointerMoved(next));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: next, button: egui::PointerButton::Primary, pressed, modifiers });
        }
        h.run_steps(3);
        assert_eq!(selected(&h), [1, 2, 3].map(ObjectId::Way), "{}", h.state().osm_editor.message);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));

        let off = screen(&h, 40_005_000, 500_010_000);
        click(&mut h, off);
        assert!(selected(&h).len() == 3 && h.state().osm_editor.message.contains("road"), "a miss keeps what is selected");
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(h.state().osm_editor.tool == Tool::Select);
    }

    /// The map's menu splits it too, though the map is drawn from the same copy.
    #[test]
    fn the_menu_of_the_map_splits_a_roundabout() {
        use egui_kittest::kittest::Queryable;
        let mut h = harness(
            r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50" lon="4.002"/><node id="3" lat="50.001" lon="4.002"/>
            <node id="4" lat="49.999" lon="4"/><node id="5" lat="50.002" lon="4.002"/>
            <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="1"/><tag k="highway" v="primary"/><tag k="junction" v="roundabout"/></way>
            <way id="2"><nd ref="4"/><nd ref="1"/><tag k="highway" v="primary"/></way><way id="3"><nd ref="3"/><nd ref="5"/><tag k="highway" v="primary"/></way>
            <relation id="9"><member type="way" ref="2" role=""/><member type="way" ref="1" role=""/><member type="way" ref="3" role=""/>
            <tag k="type" v="route"/><tag k="route" v="bus"/></relation></osm>"#,
        );
        h.state_mut().osm_editor.act("id", [0.; 4]).expect("the profile with a menu");
        h.state_mut().osm_editor.focus(ObjectId::Way(1));
        h.run_steps(2);
        let (rect, _) = h.state().map.view_rect.expect("a view");
        let on = project(h.state(), rect, Position { lon_e7: 40_010_000, lat_e7: 500_000_000 }).expect("on the map");
        h.event(egui::Event::PointerMoved(on));
        for pressed in [true, false] {
            step(
                &mut h,
                egui::Event::PointerButton { pos: on, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE },
            );
        }
        h.run_steps(3);
        // The toolbar has one too; the menu opens where the click was.
        let all = h.get_all_by_role_and_label(egui::accesskit::Role::Button, "Split roundabout");
        all.into_iter().find(|b| (b.rect().min - on).length() < 300.).expect("in the menu").click();
        h.run_steps(4);
        let p = &h.state().osm_editor;
        assert!(p.dirty() && p.selection().len() == 2, "{}", p.message);
    }

    /// Two clicks and a choice cut a bridge out of the road, in one step. Z and Undo take back the first.
    #[test]
    fn two_clicks_with_the_split_tool_make_a_bridge() {
        use egui_kittest::kittest::Queryable;
        let mut h = harness(
            r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50" lon="4.003"/>
            <node id="4" lat="50.00002" lon="4.0005"/><node id="5" lat="50.00002" lon="4.0015"/><node id="6" lat="50.002" lon="4"/>
            <way id="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary"/></way>
            <way id="3"><nd ref="4"/><nd ref="5"/><tag k="building" v="yes"/></way></osm>"#,
        );
        let screen = |h: &Harness<'static, crate::RustGisApp>, lon: i64, lat: i64| {
            let (rect, _) = h.state().map.view_rect.expect("a view");
            project(h.state(), rect, Position { lon_e7: lon, lat_e7: lat }).expect("on the map")
        };
        h.state_mut().osm_editor.act("doubleSplit", [0.; 4]).expect("the tool");
        h.run_steps(2);
        let (a, b) = (screen(&h, 40_010_000, 500_000_000), screen(&h, 40_020_000, 500_000_000));
        for (back, modifiers) in [(egui::Key::Z, egui::Modifiers::NONE), (egui::Key::Z, egui::Modifiers::COMMAND)] {
            click(&mut h, a);
            assert_eq!(h.state().osm_editor.cuts.len(), 1, "{}", h.state().osm_editor.message);
            key(&mut h, back, modifiers);
            assert!(h.state().osm_editor.cuts.is_empty() && h.state().osm_editor.tool == Tool::Piece);
        }
        click(&mut h, a);
        assert!(h.query_by_label("Bridge").is_none());
        let off = screen(&h, 40_010_000, 500_015_000);
        click(&mut h, off);
        assert_eq!(h.state().osm_editor.cuts.len(), 1, "a miss keeps the first");
        click(&mut h, b);
        assert!(!h.state().osm_editor.dirty(), "nothing before the choice");
        h.get_by_label("Bridge").click();
        h.run_steps(4);
        let p = &h.state().osm_editor;
        let Some(ObjectId::Way(piece)) = p.id else { panic!("{}", p.message) };
        let data = &p.editor.as_ref().expect("a copy").document().snapshot;
        let tagged = |k: &str| data.get(ObjectId::Way(piece)).is_some_and(|o| o.tags.iter().any(|(key, _)| key == k));
        assert!(piece != 1 && tagged("bridge") && tagged("layer") && tagged("highway"));
        assert!(p.cuts.is_empty() && p.tool == Tool::Piece);
        key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
        assert!(!h.state().osm_editor.dirty(), "one step");
        click(&mut h, a);
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(h.state().osm_editor.cuts.is_empty() && h.state().osm_editor.tool == Tool::Piece);
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(h.state().osm_editor.tool == Tool::Select);
    }

    /// Far away the main road is a line and the footpath is gone; nothing can be picked.
    #[test]
    fn a_crowded_view_shows_the_main_roads() {
        use std::fmt::Write;
        let mut text = String::from(r#"<osm version="0.6"><node id="1" lat="50" lon="4"/>"#);
        let mut way = |first: i64, count: i64, lat: f64, tag: &str| {
            for n in 0..count {
                write!(text, "<node id='{}' lat='{lat}' lon='{:.7}'/>", first + n, 3.996 + 0.008 * n as f64 / count as f64).unwrap();
            }
            write!(text, "<way id='{first}'>").unwrap();
            (0..count).for_each(|n| write!(text, "<nd ref='{}'/>", first + n).unwrap());
            write!(text, "{tag}</way>").unwrap();
        };
        way(10, 1500, 50.001, "<tag k='highway' v='primary'/>");
        way(3000, 1500, 50.002, "<tag k='highway' v='primary'/>");
        for path in 1..=((LINES / 1900) as i64 + 1) {
            way(path * 10_000, 1900, 49.999, "<tag k='highway' v='footway'/>");
        }
        text += "</osm>";
        // The other main road is deleted.
        let text = text.replace("<way id='3000'>", "<way id='3000' action='delete'>");
        let mut h = harness(&text);
        let lines: Vec<usize> = (h.output().shapes.iter())
            .flat_map(|s| match &s.shape {
                egui::Shape::Vec(all) => all.iter().collect::<Vec<_>>(),
                one => vec![one],
            })
            .filter_map(|s| match s {
                egui::Shape::Path(p) if p.points.len() > 50 => Some(p.points.len()),
                _ => None,
            })
            .collect();
        assert!(matches!(lines[..], [n] if n < 800), "one simplified line: {lines:?}");
        let road = h.state().map.view_rect.map(|(rect, _)| rect).expect("a view");
        let road = project(h.state(), road, Position { lon_e7: 40_000_000, lat_e7: 500_010_000 }).expect("on the map");
        click(&mut h, road);
        assert_ne!(h.state().osm_editor.id, Some(ObjectId::Way(10)));

        // Deleted, it isn't a road that is shown: where the data lies is.
        assert!(text.contains("<way id='10'"));
        let doc = xml::read(text.replace("<way id='10'", "<way id='10' action='delete'").as_bytes()).unwrap();
        h.state_mut().osm_editor.editor = Some(Arc::new(Editor::new(doc).unwrap()));
        h.run_steps(4);
        let said = |s: &egui::epaint::ClippedShape| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().ends_with("view. Zoom in to see and edit them."));
        assert!(h.output().shapes.iter().any(said));
    }

    /// Zoomed in on one end of a way, the arrow is on the part in view.
    #[test]
    fn an_arrow_is_on_the_part_of_the_way_in_view() {
        let mut h = harness(WAY);
        h.state_mut().osm_editor.focus(ObjectId::Way(1));
        zoom_to(&mut h, 0.0001);
        h.run_steps(4);
        let (rect, _) = h.state().map.view_rect.expect("a view");
        let at = |lon_e7, lat_e7| project(h.state(), rect, Position { lon_e7, lat_e7 }).expect("on the map");
        let (a, b) = (at(40_000_000, 500_000_000), at(40_010_000, 500_010_000));
        assert!(rect.contains(a) && !rect.contains(a.lerp(b, 0.75)));
        let arrow = |s: &egui::epaint::ClippedShape| {
            matches!(&s.shape, egui::Shape::Path(p) if p.closed && p.points.len() == 3
                && p.points.iter().all(|p| rect.contains(*p) && distance(*p, a, b) < 6.))
        };
        assert_eq!(h.output().shapes.iter().filter(|s| arrow(s)).count(), 1);
    }

    /// Two things of one name are told apart without selecting either.
    #[test]
    fn hovering_a_named_node_shows_its_id() {
        let mut h = harness(
            r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50.001" lon="4.001"><tag k="name" v="Central"/></node></osm>"#,
        );
        // Clear of the operations beside the selected node 1.
        zoom_to(&mut h, 0.002);
        let (rect, _) = h.state().map.view_rect.expect("a view");
        let at = project(h.state(), rect, Position { lon_e7: 40_010_000, lat_e7: 500_010_000 }).expect("on the map");
        step(&mut h, egui::Event::PointerMoved(at));
        h.run_steps(3);
        let titled = |s: &egui::epaint::ClippedShape| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().contains("Central") && t.galley.text().contains("node 2"));
        assert!(h.output().shapes.iter().any(titled));
    }

    /// A building on its land use, whichever has the smaller ID.
    #[test]
    fn fills_lie_in_the_order_of_their_z_index() {
        for (building, landuse) in [(1, 2), (2, 1)] {
            let ring = r#"<nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="1"/>"#;
            let mut h = harness(&format!(
                r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50.001" lon="4.001"/><node id="3" lat="49.999" lon="4.001"/>
                <way id="{building}">{ring}<tag k="building" v="yes"/></way><way id="{landuse}">{ring}<tag k="landuse" v="grass"/></way></osm>"#
            ));
            let rules = "way[building] { fill-color: #ff0000; z-index: 1; } way[landuse] { fill-color: #00ff00; z-index: -1; }";
            h.state_mut().osm_editor.styles.finish(Ok(Some(rules.into())));
            h.run_steps(4);
            let painted = h.output().shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Mesh(m) if m.vertices.iter().any(|v| v.color == Color32::RED) => {
                    Some(m.indices.iter().map(|i| m.vertices[*i as usize].color).collect::<Vec<_>>())
                }
                _ => None,
            });
            assert_eq!(painted, Some([[Color32::GREEN; 3], [Color32::RED; 3]].concat()), "building {building}");
        }
    }

    /// Nothing need be selected: a click on empty map or Escape leaves nothing, a command then says
    /// what it needs, and a way is drawn all the same.
    #[test]
    fn nothing_selected_is_a_state_like_another() {
        let mut h = harness(WAY);
        h.state_mut().osm_editor.load_style("josm");
        let empty = node(&h) + egui::vec2(-120., -90.);
        click(&mut h, empty);
        assert_eq!((h.state().osm_editor.id, h.state().osm_editor.selection_count()), (None, 0));
        key(&mut h, egui::Key::R, egui::Modifiers::NONE);
        assert_eq!(h.state().osm_editor.message, "Select an object first.");
        assert!(!h.state().osm_editor.needs_inspector());
        let at = node(&h);
        click(&mut h, at);
        assert_eq!(h.state().osm_editor.id, Some(ObjectId::Node(NodeId(1))));
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(h.state().osm_editor.id, None);

        key(&mut h, egui::Key::A, egui::Modifiers::NONE);
        click(&mut h, empty);
        click(&mut h, empty + egui::vec2(60., -60.));
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        assert!(matches!(h.state().osm_editor.id, Some(ObjectId::Way(-1))), "{:?}", h.state().osm_editor.id);
        // Undone, the way is gone and nothing else is chosen in its place.
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(h.state().osm_editor.id, None);
        assert!(!h.state().osm_editor.dirty());
    }

    #[test]
    fn a_click_selects_when_nothing_is_selected_in_either_style() {
        for style in ["id", "josm"] {
            let mut h = harness(WAY);
            h.state_mut().osm_editor.load_style(style);
            h.state_mut().osm_editor.deselect();
            h.run_steps(3);
            let at = node(&h);
            click(&mut h, at);
            assert_eq!(h.state().osm_editor.id, Some(ObjectId::Node(NodeId(1))), "{style}");
        }
    }

    /// The route editor stays with its route while the map selects what to add to it.
    #[test]
    fn a_click_on_the_map_is_for_the_route_editor_to_add() {
        // Where the test's view is.
        let text = crate::osmeditor::route_sample().replace("lat='0", "lat='50").replace("lon='0.", "lon='4.");
        let mut h = harness(&text);
        h.state_mut().osm_editor.edit_route(9);
        // Below the map, where it covers none of it.
        if let Some(item) = h.state_mut().osm_editor.layout.item(layout::Which::Route) {
            item.place = layout::Place::Below;
        }
        h.run_steps(4);
        let app = h.state();
        let (rect, _) = app.map.view_rect.expect("a view");
        let data = &app.osm_editor.editor.as_ref().expect("a copy").document().snapshot;
        let at = place(app, data, rect, NodeId(1)).filter(|p| rect.contains(*p)).expect("in view");
        click(&mut h, at);
        let panel = &h.state().osm_editor;
        assert_eq!((panel.id, panel.route_editor.route), (Some(ObjectId::Node(NodeId(1))), Some(9)));

        // Delete is the columns' after a click there, and leaves the object on the map alone.
        use egui_kittest::kittest::Queryable;
        let members = |h: &Harness<'static, crate::RustGisApp>| {
            let data = &h.state().osm_editor.editor.as_ref().expect("a copy").document().snapshot;
            match data.get(ObjectId::Relation(9)).map(|o| &o.element) {
                Some(Element::Relation { members, .. }) => members.len(),
                _ => 0,
            }
        };
        let before = members(&h);
        if let Some(item) = h.state_mut().osm_editor.layout.item(layout::Which::Route) {
            item.place = layout::Place::Float;
        }
        h.state_mut().osm_editor.route_editor.chosen.rows = [0].into();
        h.run_steps(4);
        h.get_by_label("Next gap").click();
        h.run_steps(4);
        let chosen = h.state().osm_editor.route_editor.chosen.rows.len();
        assert!(h.ctx.memory(|m| m.has_focus(crate::osmeditor::route::focus())), "the columns have the keyboard");
        key(&mut h, egui::Key::Delete, egui::Modifiers::NONE);
        assert_eq!((members(&h), chosen), (before - 1, 1));
        let panel = &h.state().osm_editor;
        assert!(panel.question().is_none() && panel.id == Some(ObjectId::Node(NodeId(1))), "{}", panel.message);
    }

    /// Reversing says which tags turn and which to look at, before it is applied.
    #[test]
    fn reversing_a_way_turns_its_tags() {
        use egui_kittest::kittest::Queryable;
        let mut h = harness(WAY);
        h.state_mut().osm_editor.load_style("josm");
        h.state_mut().osm_editor.focus(ObjectId::Way(1));
        h.run_steps(3);
        key(&mut h, egui::Key::R, egui::Modifiers::NONE);
        let question = h.state().osm_editor.question().unwrap_or_default();
        assert_eq!(question, "Reverse way 1? Tags that change with it: 1. Tags to check: 1.");
        assert!(h.query_by_label("cycleway:right=track → cycleway:left=track").is_some());
        assert!(h.query_by_label("oneway=yes").is_some());
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        let p = &h.state().osm_editor;
        assert!(p.question().is_none() && p.dirty(), "{}", p.message);
        let data = &p.editor.as_ref().unwrap().document().snapshot;
        let way = data.get(ObjectId::Way(1)).unwrap();
        assert!(way.tags.iter().any(|(k, v)| k == "cycleway:left" && v == "track"));
        assert!(matches!(&way.element, Element::Way { nodes, .. } if nodes[..] == [NodeId(2), NodeId(1)]));
    }

    /// Zoomed out until the view is too dense to draw, a drag still ends when its button is let go.
    #[test]
    fn a_drag_let_go_in_a_dense_view_ends() {
        use std::fmt::Write;
        let mut text = String::from(r#"<osm version="0.6"><node id="1" lat="50" lon="4"/>"#);
        for n in 0..=LINES {
            let _ = write!(text, r#"<node id="{}" lat="50.{:03}" lon="4.{:03}"/>"#, n + 2, 100 + n / 300, 100 + n % 300);
        }
        text.push_str("</osm>");
        let mut h = harness(&text);
        let from = node(&h);
        step(&mut h, egui::Event::PointerMoved(from));
        step(&mut h, press(from, true));
        step(&mut h, egui::Event::PointerMoved(from + egui::vec2(40., 0.)));
        assert_eq!(h.state().osm_editor.basic.drag_node, Some(NodeId(1)));
        zoom_to(&mut h, 1.);
        assert!(h.state().osm_editor.basic.pending(), "the button is still held");
        step(&mut h, press(from + egui::vec2(40., 0.), false));
        let panel = &h.state().osm_editor;
        assert!(!panel.basic.pending() && panel.basic.moves.is_empty() && panel.proposed.is_none());
        assert!(panel.message.contains("Nothing was changed"), "{}", panel.message);
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;
    #[test]
    fn label_uses_visible_portion() {
        let a = egui::pos2(0., 5.);
        let b = egui::pos2(1000., 5.);
        let rect = egui::Rect::from_min_max(Pos2::ZERO, egui::pos2(100., 10.));
        for (start, end) in [(a, b), (b, a)] {
            assert!(visible_midpoint(rect, start, end).is_some_and(|p| p.distance(egui::pos2(50., 5.)) < 0.001));
        }
        assert!(visible_midpoint(rect, egui::pos2(0., 20.), egui::pos2(100., 20.)).is_none());
    }
}
