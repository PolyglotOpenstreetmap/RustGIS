//! What is said and asked over the map: the edit waiting to be applied, the last message, and in
//! the iD profile the operations that suit the selected object, beside it. They ask for the same
//! previews as the menus and shortcuts.
use super::*;
use crate::RustGisApp;
use egui::{Pos2, Rect};

/// The operations worth offering for one object, by its shape and its ways. The menus keep the
/// full list.
fn offered(data: &Snapshot, id: ObjectId) -> Vec<&'static str> {
    let Some(object) = data.get(id) else { return Vec::new() };
    match &object.element {
        Element::Relation { .. } => Vec::new(),
        Element::Node { id: node, .. } => {
            let mut ways = data.parents(id).filter(|p| matches!(p.parent, ObjectId::Way(_)));
            let (first, more) = (ways.next(), ways.next().is_some());
            let mut names = vec!["Move"];
            if let Some(place) = first
                && let Some(Element::Way { nodes, .. }) = data.get(place.parent).map(|o| &o.element)
            {
                let end = nodes.first() == Some(node) || nodes.last() == Some(node);
                let closed = nodes.first() == nodes.last();
                // Where ways share the node, the menus ask which of them is meant.
                if !more {
                    names.push(if end && !closed { "Continue" } else { "Split" });
                }
            }
            names.push("Delete");
            names
        }
        Element::Way { nodes, .. } => {
            let closed = nodes.len() > 3 && nodes.first() == nodes.last();
            let mut names = vec!["Move"];
            if closed {
                names.extend(["Square", "Circle"]);
            } else {
                names.push("Reverse");
                if nodes.len() > 2 {
                    names.push("Straighten");
                }
            }
            names.extend(["Reflect", "Delete"]);
            names
        }
    }
}

/// The point above what is seen of the object, or `None` when it is out of view.
fn anchor(app: &RustGisApp, data: &Snapshot, id: ObjectId, rect: Rect) -> Option<Pos2> {
    let node = |n: NodeId| canvas::place(app, data, rect, n);
    let mut bounds = Rect::NOTHING;
    match &data.get(id)?.element {
        Element::Node { id, .. } => bounds.extend_with(node(*id).filter(|p| rect.contains(*p))?),
        Element::Way { nodes, .. } => {
            for pair in nodes.windows(2) {
                let (Some(a), Some(b)) = (node(pair[0]), node(pair[1])) else { continue };
                if rect.intersects(Rect::from_two_pos(a, b)) {
                    bounds.extend_with(rect.clamp(a));
                    bounds.extend_with(rect.clamp(b));
                }
            }
        }
        Element::Relation { .. } => return None,
    }
    bounds.is_finite().then(|| bounds.center_top())
}

/// A box over the map, `below` its top or above its bottom edge.
fn notice(ui: &egui::Ui, name: &str, rect: Rect, below: bool, body: impl FnOnce(&mut egui::Ui)) {
    let (pivot, at) = if below {
        (egui::Align2::CENTER_TOP, rect.center_top() + egui::vec2(0., 10.))
    } else {
        (egui::Align2::CENTER_BOTTOM, rect.center_bottom() - egui::vec2(0., 10.))
    };
    egui::Area::new(egui::Id::unique(("osm-notice", name)))
        .order(egui::Order::Middle)
        .fixed_pos(at)
        .pivot(pivot)
        .constrain_to(rect.shrink(4.))
        .show(ui.ctx(), |ui| {
            ui.set_max_width((rect.width() - 40.).clamp(120., 680.));
            egui::Frame::popup(ui.style()).show(ui, |ui| ui.horizontal_wrapped(body));
        });
}

/// The pending edit's question, where the mapper is looking, and the last message. Until the
/// question is answered the map takes no other edit, which has to be seen there.
fn notices(app: &mut RustGisApp, ui: &egui::Ui, rect: Rect) {
    let p = &mut app.osm_editor;
    if !p.active() {
        return;
    }
    if let Some(question) = p.question() {
        notice(ui, "question", rect, true, |ui| {
            ui.label(question);
            if ui.button(tl!("Apply (Enter)")).clicked() {
                p.basic.accept = true;
            }
            if ui.button(tl!("Cancel (Esc)")).clicked() {
                p.decline();
            }
        });
        if p.basic.accept {
            ui.ctx().request_repaint();
        }
    }
    if !p.message.is_empty() {
        notice(ui, "message", rect, false, |ui| {
            ui.label(&p.message);
            if crate::widgets::flat_icon_button(ui, "close", tl!("Dismiss"), tl!("Dismiss"), true).clicked() {
                p.message.clear();
            }
        });
    }
}

/// Draws the operations over the map. Called after the map, so its clicks are not the map's.
pub(super) fn show(app: &mut RustGisApp, ui: &egui::Ui, rect: Rect) {
    notices(app, ui, rect);
    let p = &app.osm_editor;
    if !p.active() || p.profile != interaction::Profile::Id || p.tool != Tool::Select || p.needs_inspector() || !p.basic.extra.is_empty() {
        return;
    }
    // Out of the way while the map or the object is dragged.
    if ui.input(|i| i.pointer.is_decidedly_dragging()) {
        return;
    }
    let (Some(id), Some(editor)) = (p.id, p.editor.clone()) else { return };
    let data = &editor.document().snapshot;
    let names = offered(data, id);
    let Some(at) = (!names.is_empty()).then(|| anchor(app, data, id, rect)).flatten() else { return };
    let commands = commands::commands(p.profile);
    let mut picked = None;
    egui::Area::new(egui::Id::unique("osm-operations"))
        .order(egui::Order::Middle)
        .fixed_pos(at - egui::vec2(0., 34.))
        .pivot(egui::Align2::CENTER_BOTTOM)
        .constrain_to(rect.shrink(4.))
        .show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).inner_margin(3.).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.;
                    for name in names {
                        let title = tl!(name);
                        let shortcut = commands.iter().find(|c| c.name == name).and_then(|c| c.shortcut);
                        let hint = shortcut.map_or_else(|| title.to_owned(), |s| format!("{title} ({})", ui.ctx().format_shortcut(&s)));
                        if workspace::icon(ui, bar::geometry_icon(name), title, &hint, false, None) {
                            picked = Some(name);
                        }
                    }
                });
            });
        });
    if let Some(name) = picked {
        app.osm_editor.basic.request = Some(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = r#"<osm version="0.6"><node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="0.001"/><node id="3" lat="0.001" lon="0.001"/>
            <node id="4" lat="0.001" lon="0"/><node id="9" lat="0.002" lon="0.002"/>
            <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/></way><way id="2"><nd ref="3"/><nd ref="4"/></way>
            <node id="5" lat="0" lon="0.003"/><node id="6" lat="0" lon="0.004"/><node id="7" lat="0.001" lon="0.004"/><node id="8" lat="0.0011" lon="0.003"/>
            <way id="3"><nd ref="5"/><nd ref="6"/><nd ref="7"/><nd ref="8"/><nd ref="5"/></way><relation id="1"/></osm>"#;

    #[test]
    fn operations_suit_the_object() -> Result<(), String> {
        let doc = xml::read(TEXT.as_bytes()).map_err(|e| e.to_string())?;
        let data = &doc.snapshot;
        assert_eq!(offered(data, ObjectId::Node(NodeId(9))), ["Move", "Delete"]);
        assert_eq!(offered(data, ObjectId::Node(NodeId(4))), ["Move", "Continue", "Delete"]);
        assert_eq!(offered(data, ObjectId::Node(NodeId(3))), ["Move", "Delete"]);
        assert_eq!(offered(data, ObjectId::Way(1)), ["Move", "Reverse", "Straighten", "Reflect", "Delete"]);
        assert_eq!(offered(data, ObjectId::Way(3)), ["Move", "Square", "Circle", "Reflect", "Delete"]);
        assert!(offered(data, ObjectId::Relation(1)).is_empty() && offered(data, ObjectId::Way(77)).is_empty());
        // Every operation is a command with an icon of its own, and can be asked for.
        for id in [ObjectId::Way(1), ObjectId::Way(2), ObjectId::Way(3), ObjectId::Node(NodeId(3)), ObjectId::Node(NodeId(4))] {
            for name in offered(data, id) {
                assert!(commands::commands(interaction::Profile::Id).iter().any(|c| c.name == name), "{name}");
                assert!(!bar::geometry_icon(name).is_empty());
                let mut p = Panel::default();
                p.select(&serde_json::json!({"object": label(id), "text": TEXT})).map_err(|e| e.to_string())?;
                p.action(id, name).map_err(|e| format!("{name} of {}: {e}", label(id)))?;
            }
        }
        Ok(())
    }
}
