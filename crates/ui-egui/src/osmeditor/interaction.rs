//! Input conventions only. Both profiles produce the same reversible operations.
use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Profile {
    Josm,
    #[default]
    Id,
}

pub(super) fn finish(id: ObjectId, tool: &Tool, profile: Profile, vertices: &[Vertex]) -> Option<Operation> {
    if *tool == Tool::Area {
        return (vertices.len() >= 3).then(|| Operation::Area(vertices.to_vec()));
    }
    if let (ObjectId::Way(way), Tool::Extend(start)) = (id, tool) {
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
    pub(crate) fn shortcut(&mut self, ctx: &egui::Context) -> bool {
        use egui::{Key, Modifiers};
        if !self.active()
            || self.incoming.is_some()
            || self.publish.reviewing()
            || self.stops.is_some()
            || self.job.is_some()
            || self.confirm
            || self.changes_open
            || self.operation.is_some()
            || ctx.egui_wants_keyboard_input()
        {
            return false;
        }
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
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
        let cancellable = !self.vertices.is_empty() || self.proposed.is_some() || self.operation.is_some() || self.tool != Tool::Select;
        if cancellable && pressed(Key::Escape) {
            self.vertices.clear();
            self.proposed = None;
            self.operation = None;
            self.tool = Tool::Select;
            return true;
        }
        if self.proposed.is_some() {
            return false;
        }
        if matches!(self.tool, Tool::Draw | Tool::Area | Tool::Extend(_)) {
            if pressed(Key::Enter) {
                self.operation = self.id.and_then(|id| finish(id, &self.tool, self.profile, &self.vertices));
                return true;
            }
            if pressed(Key::Backspace) {
                if !matches!(self.tool, Tool::Extend(_)) || self.vertices.len() > 1 {
                    self.vertices.pop();
                }
                return true;
            }
        }
        if !self.vertices.is_empty() {
            return false;
        }
        if self.tool == Tool::Select && !matches!(self.id, Some(ObjectId::Relation(_))) && self.basic_shortcut(ctx) {
            return true;
        }
        self.tool = match self.profile {
            Profile::Josm if pressed(Key::A) => Tool::Draw,
            Profile::Josm if pressed(Key::S) => Tool::Select,
            Profile::Id if pressed(Key::Num1) => Tool::Point,
            Profile::Id if pressed(Key::Num3) => Tool::Area,
            Profile::Id if pressed(Key::Num2) => Tool::Draw,
            _ => return false,
        };
        true
    }
}

/// Sketch steps stay beside the vertex count. The status bar chooses the interaction style.
pub(super) fn draft(
    ui: &mut egui::Ui,
    id: ObjectId,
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
    }
}
