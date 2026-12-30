//! Input conventions only. Both profiles produce the same reversible operations.
use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Profile {
    Josm,
    #[default]
    Id,
}

pub(super) fn finish(id: Option<ObjectId>, tool: &Tool, profile: Profile, vertices: &[Vertex]) -> Option<Operation> {
    if *tool == Tool::Area {
        return (vertices.len() >= 3).then(|| Operation::Area(vertices.to_vec()));
    }
    if let (Some(ObjectId::Way(way)), Tool::Extend(start)) = (id, tool) {
        return (vertices.len() > 1).then(|| Operation::Extend { way, start: *start, points: vertices.to_vec() });
    }
    match vertices {
        [Vertex::OnEdge(s)] if profile == Profile::Josm => Some(Operation::SnapPoint(*s)),
        [Vertex::New(p)] if profile == Profile::Josm => Some(Operation::Point(*p)),
        [_, _, ..] => Some(Operation::Draw(vertices.to_vec())),
        _ => None,
    }
}

impl Panel {
    /// Takes back the sketch's last vertex. The end a way goes on from stays: it isn't the mapper's.
    fn pop_vertex(&mut self) {
        if !matches!(self.tool, Tool::Extend(_)) || self.vertices.len() > 1 {
            self.vertices.pop();
        }
    }

    /// Undo and Redo are the copy's own while it is in view: passed on, they would change the
    /// project behind it unseen. Undo takes back a pending edit or a vertex of the sketch first.
    fn undo_key(&mut self, ctx: &egui::Context) -> bool {
        use egui::{Key, Modifiers};
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        // The longer one first: egui takes Ctrl+Shift+Z for Ctrl+Z too.
        let redo = pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || pressed(Modifiers::COMMAND, Key::Y);
        if !redo && !pressed(Modifiers::COMMAND, Key::Z) {
            return false;
        }
        if !redo && self.question().is_some() {
            self.decline();
        } else if !redo && !self.cuts.is_empty() {
            self.cuts.pop();
        } else if !redo && !self.vertices.is_empty() {
            self.pop_vertex();
        } else if let Err(why) = self.act(if redo { "redo" } else { "undo" }, [0.; 4]) {
            self.message = crate::i18n::t(&why).to_owned();
        }
        true
    }

    pub(crate) fn shortcut(&mut self, ctx: &egui::Context) -> bool {
        use egui::{Key, Modifiers};
        if self.active() && self.undo_key(ctx) {
            return true;
        }
        if !self.active()
            || self.incoming.is_some()
            || self.publish.reviewing()
            || self.job.is_some()
            || self.confirm
            || self.operation.is_some()
            || ctx.egui_wants_keyboard_input()
        {
            return false;
        }
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if self.question().is_some() && pressed(Key::Enter) {
            self.basic.accept = true;
            return true;
        }
        // Escape is taken only while there is something of the editor's to cancel; otherwise it
        // is the app's own.
        if self.review.is_some() {
            if pressed(Key::Escape) {
                self.review = None;
                return true;
            }
            return false;
        }
        if self.basic.pending() {
            if pressed(Key::Escape) {
                self.basic.cancel();
                self.message.clear();
                return true;
            }
            return false;
        }
        if !self.cuts.is_empty() && (pressed(Key::Z) || pressed(Key::Escape)) {
            self.cuts.clear();
            self.message.clear();
            return true;
        }
        let cancellable = !self.vertices.is_empty() || self.proposed.is_some() || self.operation.is_some() || self.tool != Tool::Select;
        if cancellable && pressed(Key::Escape) {
            self.vertices.clear();
            self.proposed = None;
            self.operation = None;
            self.tool = Tool::Select;
            return true;
        }
        if !cancellable && self.id.is_some() && pressed(Key::Escape) {
            self.deselect();
            return true;
        }
        if self.proposed.is_some() {
            return false;
        }
        if matches!(self.tool, Tool::Draw | Tool::Area | Tool::Extend(_)) {
            if pressed(Key::Enter) {
                self.operation = finish(self.id, &self.tool, self.profile, &self.vertices);
                return true;
            }
            if pressed(Key::Backspace) {
                self.pop_vertex();
                return true;
            }
        }
        if !self.vertices.is_empty() {
            return false;
        }
        if self.tool == Tool::Select && !matches!(self.id, Some(ObjectId::Relation(_))) && self.basic_shortcut(ctx) {
            return true;
        }
        // egui accepts an extra Shift, so the one with Shift is first.
        for (shortcut, action) in
            [(commands::STOP, "stopPosition"), (commands::EDGE, "edgeSelection"), (commands::CUSTOMIZE, "customizeStop")]
        {
            if ctx.input_mut(|i| i.consume_shortcut(&shortcut)) {
                if let Err(e) = self.act(action, [0.; 4]) {
                    self.message = crate::i18n::t(&e).to_owned();
                }
                return true;
            }
        }
        let Some(tool) = commands::tools(self.profile).find(|tool| tool.key.is_some_and(pressed)) else {
            return false;
        };
        if self.act(tool.action, [0.; 4]).is_err() {
            return false;
        }
        self.inspector_hidden = false;
        true
    }
}

/// Sketch steps stay beside the vertex count. The status bar chooses the interaction style.
pub(super) fn draft(
    ui: &mut egui::Ui,
    id: Option<ObjectId>,
    profile: Profile,
    tool: &mut Tool,
    vertices: &mut Vec<Vertex>,
    operation: &mut Option<Operation>,
) {
    if matches!(tool, Tool::Draw | Tool::Area | Tool::Extend(_)) {
        ui.label(crate::i18n::fmt("{n} / 2000 vertices · click to add", &[("n", &vertices.len().to_string())]));
        if profile == Profile::Josm {
            ui.weak(tl!("Enter finishes a single new node or a way. S selects. Esc cancels."));
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(!matches!(tool, Tool::Extend(_)) || vertices.len() > 1, egui::Button::new(tl!("Back"))).clicked() {
                vertices.pop();
            }
            let single =
                *tool == Tool::Draw && profile == Profile::Josm && matches!(vertices.as_slice(), [Vertex::New(_) | Vertex::OnEdge(_)]);
            let label = if *tool == Tool::Area {
                tl!("Finish area")
            } else if single {
                tl!("Finish node")
            } else {
                tl!("Finish way")
            };
            if ui.add_enabled(single || vertices.len() >= if *tool == Tool::Area { 3 } else { 2 }, egui::Button::new(label)).clicked() {
                *operation = finish(id, tool, profile, vertices);
            }
            if ui.button(tl!("Cancel")).clicked() {
                vertices.clear();
                *operation = None;
                *tool = Tool::Select;
            }
        });
    } else if *tool == Tool::Point {
        ui.label(tl!("Click to place a node. Snap reuses nodes or inserts a vertex on an edge."));
    } else if *tool == Tool::Stop {
        ui.label(tl!("Click on a road or a track, where the vehicle stops. Esc goes back to selecting."));
    } else if *tool == Tool::Edge {
        ui.label(tl!("Click on a road or a track to select it from fork to fork. Shift or Ctrl adds. Esc goes back to selecting."));
    } else if *tool == Tool::Piece {
        ui.label(tl!("Click two places on a way, then choose what is between them. Z starts again. Esc goes back to selecting."));
    }
}
