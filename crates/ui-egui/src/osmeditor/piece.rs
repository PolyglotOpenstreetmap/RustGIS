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
                self.message = told(&notes);
            }
            Err(e) => self.message = crate::i18n::t(&e).to_owned(),
        }
        self.cuts.clear();
        ctx.request_repaint();
    }

    /// Clicks both ends of way 1 with the tool, for the test that its window can be reached.
    #[cfg(test)]
    pub(crate) fn cut_first_way(&mut self) {
        let Some(copy) = self.editor.clone() else { return };
        self.tool = Tool::Piece;
        for node in [1, 2] {
            self.cut_at(&copy.document().snapshot, Some(At::Node(NodeId(node))));
        }
    }

    #[cfg(test)]
    pub(crate) fn cutting(&self) -> bool {
        self.tool == Tool::Piece && self.cuts.len() == 2
    }

    /// Splits the selected roundabout for the routes that are loaded, and selects its parts.
    pub(super) fn split_roundabout(&mut self) -> Result<(), String> {
        let selection = self.selection();
        let [ObjectId::Way(way)] = *selection.as_slice() else {
            return Err("Select a roundabout that is one closed way".into());
        };
        let editor = self.editor.as_mut().and_then(Arc::get_mut).ok_or("The working copy is busy")?;
        let (parts, notes) = rustgis_transit::roundabout::split(editor, way)?;
        self.touched();
        for (n, part) in parts.into_iter().enumerate() {
            self.pick(part, n > 0, false);
        }
        self.message = told(&notes);
        Ok(())
    }
}

/// What was counted, in the interface language.
fn told(notes: &[(&'static str, usize)]) -> String {
    let notes = notes.iter().map(|(text, n)| fmt("{what}: {n}", &[("what", crate::i18n::t(text)), ("n", &n.to_string())]));
    notes.collect::<Vec<_>>().join(". ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_selected_roundabout_is_split_and_its_parts_are_selected() -> Result<(), String> {
        let text = r#"<osm version="0.6"><node id="1" lat="0" lon="0"/><node id="2" lat="0" lon="0.001"/><node id="3" lat="0.001" lon="0.001"/>
            <node id="4" lat="-0.001" lon="0"/><node id="5" lat="0.002" lon="0.001"/>
            <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="1"/><tag k="highway" v="primary"/><tag k="junction" v="roundabout"/></way>
            <way id="2"><nd ref="4"/><nd ref="1"/><tag k="highway" v="primary"/></way><way id="3"><nd ref="3"/><nd ref="5"/><tag k="highway" v="primary"/></way>
            <relation id="9"><member type="way" ref="2" role=""/><member type="way" ref="1" role=""/><member type="way" ref="3" role=""/>
            <tag k="type" v="route"/><tag k="route" v="bus"/></relation></osm>"#;
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": "way 2", "text": text}))?;
        assert!(p.act("splitRoundabout", [0.; 4]).is_err() && !p.dirty());
        p.focus(ObjectId::Way(1));
        p.act("splitRoundabout", [0.; 4])?;
        assert_eq!(p.selection().len(), 2);
        assert!(p.message.contains("only the parts they drive: 1"), "{}", p.message);
        p.act("undo", [0.; 4])?;
        assert!(!p.dirty());
        Ok(())
    }
}
