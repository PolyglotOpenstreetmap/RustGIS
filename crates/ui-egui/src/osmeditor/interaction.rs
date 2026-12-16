//! Input conventions only. Both profiles produce the same reversible operations.
use super::*;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Profile {
    Josm,
    #[default]
    Id,
}

fn finish(profile: Profile, vertices: &[Vertex]) -> Option<Operation> {
    match vertices {
        [Vertex::New(p)] if profile == Profile::Josm => Some(Operation::Point(*p)),
        [_, _, ..] => Some(Operation::Draw(vertices.to_vec())),
        _ => None,
    }
}

impl Panel {
    pub(crate) fn shortcut(&mut self, ctx: &egui::Context) -> bool {
        use egui::{Key, Modifiers};
        if !self.active() || self.job.is_some() || self.review.is_some() || ctx.egui_wants_keyboard_input() {
            return false;
        }
        let pressed = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        // Escape is taken only while there is something of the editor's to cancel; otherwise it
        // is the app's own.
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
        if self.tool == Tool::Draw {
            if pressed(Key::Enter) {
                self.operation = finish(self.profile, &self.vertices);
                return true;
            }
            if pressed(Key::Backspace) {
                self.vertices.pop();
                return true;
            }
        }
        if !self.vertices.is_empty() {
            return false;
        }
        self.tool = match self.profile {
            Profile::Josm if pressed(Key::A) => Tool::Draw,
            Profile::Josm if pressed(Key::S) => Tool::Select,
            Profile::Id if pressed(Key::Num1) => Tool::Point,
            Profile::Id if pressed(Key::Num2) => Tool::Draw,
            _ => return false,
        };
        true
    }
}

pub(super) fn toolbar(
    ui: &mut egui::Ui,
    profile: &mut Profile,
    tool: &mut Tool,
    vertices: &mut Vec<Vertex>,
    operation: &mut Option<Operation>,
    snap: &mut bool,
    moving: bool,
) {
    ui.add_enabled_ui(!moving && vertices.is_empty(), |ui| {
        ui.horizontal(|ui| {
            ui.label(tl!("Interaction"));
            let josm = ui.selectable_value(profile, Profile::Josm, "JOSM").changed();
            let id = ui.selectable_value(profile, Profile::Id, "iD").changed();
            if josm || id {
                *tool = Tool::Select;
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(tool, Tool::Select, tl!("Select"));
            if *profile == Profile::Id {
                ui.selectable_value(tool, Tool::Point, tl!("Point (1)"));
                ui.selectable_value(tool, Tool::Draw, tl!("Line (2)"));
            } else {
                ui.selectable_value(tool, Tool::Draw, tl!("Draw (A)"));
            }
            ui.checkbox(snap, tl!("Snap"));
        });
    });
    if *tool == Tool::Draw {
        ui.label(crate::i18n::fmt("{n} / 2000 vertices · click to add", &[("n", &vertices.len().to_string())]));
        if *profile == Profile::Josm {
            ui.weak(tl!("Enter finishes a single new node or a way. S selects. Esc cancels."));
        }
        ui.horizontal(|ui| {
            if ui.button(tl!("Back")).clicked() {
                vertices.pop();
            }
            let single = *profile == Profile::Josm && matches!(vertices.as_slice(), [Vertex::New(_)]);
            let label = if single { tl!("Finish node") } else { tl!("Finish way") };
            if ui.add_enabled(single || vertices.len() >= 2, egui::Button::new(label)).clicked() {
                *operation = finish(*profile, vertices);
            }
            if ui.button(tl!("Cancel")).clicked() {
                vertices.clear();
                *operation = None;
                *tool = Tool::Select;
            }
        });
    } else if *tool == Tool::Point {
        ui.label(tl!("Click to place a node. Snap reuses nearby nodes."));
    }
}
