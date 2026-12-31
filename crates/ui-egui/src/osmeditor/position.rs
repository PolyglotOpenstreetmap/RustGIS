//! The map tool for stop positions: a click makes one, and splits the road where a route ends.
use super::*;
use crate::i18n::fmt;
use rustgis_transit::position;

impl Panel {
    /// Makes the stop position the map was clicked for. The tool stays, for the next one.
    pub(super) fn place_stop(&mut self, ctx: &egui::Context) {
        let Some(at) = self.stop_at.take() else { return };
        if self.occupied() {
            return;
        }
        let route = self.edited_route();
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else {
            self.message = tl!("The working copy is busy").into();
            return;
        };
        match position::add(editor, at, route) {
            Ok((node, notes)) => {
                self.touched();
                self.focus(ObjectId::Node(node));
                self.tool = Tool::Stop;
                let notes = notes.iter().map(|(text, n)| fmt("{what}: {n}", &[("what", crate::i18n::t(text)), ("n", &n.to_string())]));
                self.message = std::iter::once(tl!("Stop position").to_owned()).chain(notes).collect::<Vec<_>>().join(". ");
            }
            Err(e) => self.message = crate::i18n::t(&e).to_owned(),
        }
        ctx.request_repaint();
    }
}
