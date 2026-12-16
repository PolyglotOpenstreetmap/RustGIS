//! Public API reads are initiated here, never from a project or a layer attribute.
use super::*;

pub(super) struct Request {
    kind: &'static str,
    number: String,
    area: String,
}

impl Request {
    fn object(&self) -> Result<ObjectId, String> {
        let raw = self.number.trim().parse::<i64>().ok().filter(|n| *n > 0).ok_or("Enter a positive OSM ID")?;
        identity(&format!("{} {raw}", self.kind))
    }
}

impl Panel {
    pub(crate) fn download_dialog(&mut self, bounds: [f64; 4]) {
        if self.editor.is_some() || self.job.is_some() {
            self.visible = true;
            self.message = "Close the current OSM working copy before downloading another object.".into();
            return;
        }
        *self = Self {
            visible: true,
            profile: self.profile,
            snap: self.snap,
            download: Some(Request { kind: "relation", number: String::new(), area: bounds.map(|n| format!("{n:.7}")).join(",") }),
            ..Default::default()
        };
    }

    pub(super) fn download_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(request) = &mut self.download else { return };
        ui.label(tl!("Fetch data from api.openstreetmap.org for local editing."));
        ui.horizontal(|ui| {
            ui.radio_value(&mut request.kind, "area", tl!("Area"));
            ui.radio_value(&mut request.kind, "node", tl!("Node"));
            ui.radio_value(&mut request.kind, "way", tl!("Way"));
            ui.radio_value(&mut request.kind, "relation", tl!("Relation"));
        });
        if request.kind == "area" {
            ui.label(tl!("West, south, east, north in degrees (maximum 0.25 square degrees)"));
            ui.text_edit_singleline(&mut request.area);
            if ui.button(tl!("Download area")).clicked() {
                let Some(bounds) = crate::parse_extent(&request.area) else {
                    self.message = "Enter a valid bounding box".into();
                    return;
                };
                self.source = format!("© OpenStreetMap contributors · {}", request.area);
                self.origin = self.source.clone();
                self.start(ctx, false, move |cancel| {
                    let doc = rustgis_engine::data::osm::api::area(bounds, cancel)?;
                    let id = doc.snapshot.objects().next().ok_or("Empty area")?.id();
                    Ok(files::opened(Editor::new(doc)?, id))
                });
            }
            return;
        }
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

fn identity_positive(id: ObjectId) -> bool {
    match id {
        ObjectId::Node(NodeId(i)) | ObjectId::Way(i) | ObjectId::Relation(i) => i > 0,
    }
}

pub(super) struct Incoming {
    doc: xml::Document,
    review: rustgis_engine::data::osm::edit::Review,
    take: std::collections::BTreeSet<ObjectId>,
}

impl Panel {
    pub(super) fn update_buttons(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: ObjectId) {
        let Some(e) = &self.editor else { return };
        if !e.allow_download() || self.job.is_some() || self.review.is_some() || self.proposed.is_some() || !self.vertices.is_empty() {
            return;
        }
        let mut get = None;
        ui.collapsing(tl!("Update from OpenStreetMap"), |ui| {
            if identity_positive(id) && ui.button(format!("Refresh {}", label(id))).clicked() {
                get = Some(id);
            }
            let missing: Vec<_> = e.document().snapshot.unresolved().filter(|id| identity_positive(*id)).collect();
            if !missing.is_empty() {
                ui.label(format!("{} missing references. Select one to download.", missing.len()));
                egui::ScrollArea::vertical().id_salt("osm-missing").max_height(120.).show_rows(ui, 22., missing.len(), |ui, range| {
                    for i in range {
                        if ui.button(label(missing[i])).clicked() {
                            get = Some(missing[i]);
                        }
                    }
                });
            }
        });
        if let Some(target) = get {
            self.start(ctx, false, move |cancel| rustgis_engine::data::osm::api::download(target, cancel).map(Done::Incoming));
        }
    }

    pub(super) fn review_download(&mut self, doc: xml::Document) {
        let Some(editor) = &self.editor else { return };
        match editor.review(&doc) {
            Ok(review) => self.incoming = Some(Incoming { doc, review, take: Default::default() }),
            Err(e) => self.message = e,
        }
    }

    pub(super) fn merge_form(&mut self, ui: &mut egui::Ui) {
        let (Some(p), Some(e)) = (&mut self.incoming, self.editor.as_mut().and_then(Arc::get_mut)) else { return };
        let r = &p.review;
        ui.heading(tl!("Review server data"));
        ui.label(format!("{} new · {} updated · {} older (ignored) · {} conflicts", r.added, r.newer, r.stale, r.conflicts.len()));
        ui.label(tl!("Keep local edits unless you select a server replacement below."));
        for &id in &r.conflicts {
            let (Some(local), Some(remote)) = (e.document().snapshot.get(id), p.doc.snapshot.get(id)) else { continue };
            ui.push_id(id, |ui| {
                ui.collapsing(label(id), |ui| {
                    ui.monospace(format!("Local\n{local:#?}\nServer\n{remote:#?}"));
                    let mut take = p.take.contains(&id);
                    if ui.checkbox(&mut take, tl!("Replace local object with server version")).changed() {
                        if take {
                            p.take.insert(id);
                        } else {
                            p.take.remove(&id);
                        }
                    }
                });
            });
        }
        if ui.button(tl!("Apply reviewed updates")).clicked() {
            match e.reconcile(&p.doc, &p.take) {
                Ok(n) => {
                    if n > 0 {
                        self.session_saved = false;
                    }
                    self.message = format!("Applied {n} server objects.");
                }
                Err(err) => self.message = err,
            }
            self.incoming = None;
        } else if ui.button(tl!("Cancel")).clicked() {
            self.incoming = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn download_cannot_replace_the_working_copy() -> Result<(), String> {
        let mut panel = Panel::default();
        panel.download_dialog([0.; 4]);
        let request = panel.download.as_mut().ok_or("Missing download dialog")?;
        request.number = "-1".into();
        assert!(request.object().is_err());
        request.number = "12".into();
        assert_eq!(request.object()?, ObjectId::Relation(12));
        panel.select(&serde_json::json!({"object":"node 1","text":"<osm version='0.6'><node id='1' lat='1' lon='2'/></osm>"}))?;
        panel.edit_for_test();
        panel.download_dialog([0.; 4]);
        assert!(panel.download.is_none() && panel.needs_save());
        Ok(())
    }
}
