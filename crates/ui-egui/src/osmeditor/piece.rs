//! The map tool that cuts a piece out of a way, and the choice of what it is.
use super::*;
use crate::i18n::fmt;
use rustgis_transit::piece::{self, Kind};
use rustgis_transit::position::At;

impl Panel {
    /// Takes the place that was clicked, the first or the second. After two, a click starts again.
    pub(super) fn cut_at(&mut self, data: &Snapshot, at: Option<At>) {
        let Some(at) = at else {
            self.message = if self.cuts.len() == 1 {
                tl!("Click on the same way, or press Z to start again.").into()
            } else {
                tl!("Click on a road, a track or a waterway.").into()
            };
            return;
        };
        match *self.cuts.as_slice() {
            [first] => match piece::between(data, [first, at]) {
                Ok(_) => {
                    self.cuts.push(at);
                    self.message.clear();
                }
                Err(e) => self.message = crate::i18n::t(&e).to_owned(),
            },
            _ => {
                self.cuts = vec![at];
                self.message = tl!("Click the other end of the piece.").into();
            }
        }
    }

    /// Asks what the piece is once both places are known, and cuts it. The tool stays, for the next one.
    pub(super) fn piece_window(&mut self, ctx: &egui::Context) {
        if self.tool != Tool::Piece {
            self.cuts.clear();
        }
        let [first, second] = *self.cuts.as_slice() else { return };
        let (mut open, mut chosen) = (true, None);
        // Beside the toolbars, as the dialog for a stop.
        egui::Window::new(tl!("What is between the two places?"))
            .id(egui::Id::unique("osm-piece"))
            .open(&mut open)
            .default_pos(egui::pos2(70., 255.))
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_enabled_ui(!self.occupied(), |ui| {
                    for (kind, title, hint) in [
                        (Kind::Bridge, tl!("Bridge"), "bridge=yes, layer=1"),
                        (Kind::Tunnel, tl!("Tunnel"), "tunnel=yes, layer=-1"),
                        (Kind::BusBay("right"), tl!("Bus bay on the right"), "bus_bay=right"),
                        (Kind::BusBay("left"), tl!("Bus bay on the left"), "bus_bay=left"),
                        (Kind::BusBay("both"), tl!("Bus bays on both sides"), "bus_bay=both"),
                        (Kind::Plain, tl!("Only split"), ""),
                    ] {
                        let button = ui.add_sized([220., ui.spacing().interact_size.y], egui::Button::new(title));
                        let button = if hint.is_empty() { button } else { button.on_hover_text(hint) };
                        if button.clicked() {
                            chosen = Some(kind);
                        }
                    }
                    ui.weak(tl!("Right and left are along the direction of the way."));
                });
            });
        if !open {
            self.cuts.clear();
        }
        let Some(kind) = chosen else { return };
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else {
            self.message = tl!("The working copy is busy").into();
            return;
        };
        match piece::cut(editor, [first, second], kind) {
            Ok((id, notes)) => {
                self.touched();
                self.focus(id);
                self.tool = Tool::Piece;
                let notes = notes.iter().map(|(text, n)| fmt("{what}: {n}", &[("what", crate::i18n::t(text)), ("n", &n.to_string())]));
                self.message = notes.collect::<Vec<_>>().join(". ");
            }
            Err(e) => self.message = crate::i18n::t(&e).to_owned(),
        }
        self.cuts.clear();
        ctx.request_repaint();
    }
}
