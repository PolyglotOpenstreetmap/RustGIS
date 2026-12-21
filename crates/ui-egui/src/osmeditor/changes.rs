//! Review the working copy against the last verified save, including objects removed by undo.
use super::*;
use rustgis_engine::data::osm::model::Object;

fn live(object: Option<&Object>) -> bool {
    object.is_some_and(|o| o.metadata.action != Some(Action::Delete) && o.metadata.visible != Some(false))
}

fn summary(object: Option<&Object>) -> String {
    let Some(o) = object else { return "absent".into() };
    if !live(Some(o)) {
        return "deleted".into();
    }
    let shape = match &o.element {
        Element::Node { position: Some(p), .. } => format!("{:.7}, {:.7}", p.lat_e7 as f64 / 1e7, p.lon_e7 as f64 / 1e7),
        Element::Node { position: None, .. } => "no coordinates".into(),
        Element::Way { nodes, .. } => format!("{} nodes", nodes.len()),
        Element::Relation { members, .. } => format!("{} members", members.len()),
    };
    format!("{shape} · {} tags", o.tags.len())
}

impl Panel {
    pub(super) fn dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(|e| e.changes().len() != 0)
    }

    pub(super) fn changes_window(&mut self, ctx: &egui::Context) {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else { return };
        let count = editor.changes().len();
        let ready = !self.basic.pending()
            && self.review.is_none()
            && self.proposed.is_none()
            && self.vertices.is_empty()
            && self.operation.is_none();
        let mut select = None;
        let mut restore = false;
        egui::Window::new(tl!("Working copy changes"))
            .open(&mut self.changes_open)
            .default_pos(egui::pos2(440., 235.))
            .default_width(420.)
            .show(ctx, |ui| {
                ui.label(format!("Changes since opening or saving ({count})"));
                if !ready {
                    ui.weak(tl!("Finish or cancel the pending edit first."));
                }
                egui::ScrollArea::vertical().max_height(240.).show_rows(ui, ui.spacing().interact_size.y, count, |ui, range| {
                    for (id, before, after) in editor.changes().skip(range.start).take(range.len()) {
                        let action = match (live(before), live(after)) {
                            (false, true) => "Added",
                            (true, false) => "Removed",
                            _ => "Changed",
                        };
                        ui.horizontal(|ui| {
                            if ui.add_enabled(ready && live(after), egui::Button::new(label(id))).clicked() {
                                select = Some(id);
                            }
                            let mut parts = Vec::new();
                            if let (Some(a), Some(b)) = (before, after) {
                                if a.tags != b.tags {
                                    parts.push("tags");
                                }
                                if a.element != b.element {
                                    parts.push(match id {
                                        ObjectId::Node(_) => "position",
                                        ObjectId::Way(_) => "node list",
                                        ObjectId::Relation(_) => "members",
                                    });
                                }
                                if a.metadata != b.metadata {
                                    parts.push("metadata");
                                }
                            }
                            ui.label(format!("{action} {}", parts.join(", "))).on_hover_text(format!(
                                "Before: {}\nNow: {}",
                                summary(before),
                                summary(after)
                            ));
                        });
                    }
                });
                ui.weak(tl!("Restore affects all listed objects. One Undo brings the edits back."));
                restore = ui.add_enabled(ready && count > 0, egui::Button::new(tl!("Restore last saved or opened copy"))).clicked();
            });
        if restore {
            editor.restore_saved();
            self.stops = None;
            self.session_saved = false;
            self.confirm = false;
            self.changes_open = false;
            let data = &editor.document().snapshot;
            select = self.id.filter(|id| live(data.get(*id))).or_else(|| data.objects().find(|o| live(Some(o))).map(Object::id));
        }
        if let Some(id) = select {
            self.focus(id);
        }
        if restore {
            self.message = "Restored working copy. Undo to bring back edits.".into();
        }
    }
}
