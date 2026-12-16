//! Public API reads are initiated here, never from a project or a layer attribute.
use super::*;

pub(super) struct Request {
    kind: &'static str,
    number: String,
}

impl Request {
    fn object(&self) -> Result<ObjectId, String> {
        let raw = self.number.trim().parse::<i64>().ok().filter(|n| *n > 0).ok_or("Enter a positive OSM ID")?;
        identity(&format!("{} {raw}", self.kind))
    }
}

impl Panel {
    pub(crate) fn download_dialog(&mut self) {
        if self.editor.is_some() || self.job.is_some() {
            self.visible = true;
            self.message = "Close the current OSM working copy before downloading another object.".into();
            return;
        }
        *self = Self {
            visible: true,
            profile: self.profile,
            snap: self.snap,
            download: Some(Request { kind: "relation", number: String::new() }),
            ..Default::default()
        };
    }

    pub(super) fn download_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(request) = &mut self.download else { return };
        ui.label(tl!("Fetch one object from api.openstreetmap.org for local editing."));
        ui.horizontal(|ui| {
            ui.radio_value(&mut request.kind, "node", tl!("Node"));
            ui.radio_value(&mut request.kind, "way", tl!("Way"));
            ui.radio_value(&mut request.kind, "relation", tl!("Relation"));
        });
        ui.horizontal(|ui| {
            ui.label(tl!("OSM ID"));
            ui.add(egui::TextEdit::singleline(&mut request.number).char_limit(20));
        });
        ui.label(tl!("Ways and relations include available members. Nested data may be incomplete."));
        if ui.button(tl!("Download")).clicked() {
            let id = match request.object() {
                Ok(id) => id,
                Err(e) => {
                    self.message = e;
                    return;
                }
            };
            self.source = format!("© OpenStreetMap contributors · {}", label(id));
            self.origin = self.source.clone();
            self.message.clear();
            self.start(ctx, false, move |cancel| {
                let doc = rustgis_engine::data::osm::api::download(id, cancel)?;
                Ok(files::opened(Editor::new(doc)?, id))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_cannot_replace_the_working_copy() -> Result<(), String> {
        let mut panel = Panel::default();
        panel.download_dialog();
        let request = panel.download.as_mut().ok_or("Missing download dialog")?;
        request.number = "-1".into();
        assert!(request.object().is_err());
        request.number = "12".into();
        assert_eq!(request.object()?, ObjectId::Relation(12));
        panel.select(&serde_json::json!({"object":"node 1","text":"<osm version='0.6'><node id='1' lat='1' lon='2'/></osm>"}))?;
        panel.edit_for_test();
        panel.download_dialog();
        assert!(panel.download.is_none() && panel.needs_save());
        Ok(())
    }
}
