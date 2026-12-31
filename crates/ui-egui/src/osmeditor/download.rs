//! Public API reads are initiated here, never from a project or a layer attribute.
use super::*;
use rustgis_osm_editor::api;
use rustgis_osm_editor::edit::{Choice, Review};

pub(super) struct Request {
    kind: &'static str,
    number: String,
    /// Where an area's box is chosen.
    picker: areapicker::Picker,
}

impl Request {
    fn object(&self) -> Result<ObjectId, String> {
        let raw = self.number.trim().parse::<i64>().ok().filter(|n| *n > 0).ok_or("Enter a positive OSM ID")?;
        identity(&format!("{} {raw}", self.kind))
    }

    /// The box to download, or why there is none the API's map call takes.
    fn area(&self) -> Result<[f64; 4], String> {
        let area = self.picker.area().ok_or("Drag a box on the map first.")?;
        api::check_area(area).map(|()| area)
    }
}

impl Panel {
    /// Opens the download form. An area's box starts as the map's view (`bounds`) when the API
    /// takes one of that size; over a wider view the box is left to draw.
    pub(crate) fn download_dialog(&mut self, bounds: [f64; 4]) {
        if self.editor.is_some() || self.busy() {
            self.reveal();
            self.message = "Close the current OSM working copy before downloading another object.".into();
            return;
        }
        let mut picker = areapicker::Picker::new(bounds);
        if api::check_area(bounds).is_ok() {
            picker.set(Some(bounds));
        }
        *self = Self { visible: true, download: Some(Request { kind: "area", number: String::new(), picker }), ..self.fresh() };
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
            ui.label(crate::i18n::fmt(
                "Drag a box on the map: up to {limit} square degrees. Drag with the right button to move the map.",
                &[("limit", &api::MAX_AREA.to_string())],
            ));
            request.picker.show(ui, Some(api::MAX_AREA));
            let area = request.area();
            let button = ui.add_enabled(area.is_ok(), egui::Button::new(tl!("Download area")));
            let bounds = match area {
                Ok(bounds) if button.clicked() => bounds,
                Ok(_) => return,
                Err(why) => {
                    button.on_disabled_hover_text(crate::i18n::t(&why));
                    return;
                }
            };
            self.source = format!("© OpenStreetMap contributors · {}", bounds.map(|n| format!("{n:.7}")).join(","));
            self.origin = self.source.clone();
            self.message.clear();
            self.start(ctx, false, move |cancel| {
                let doc = api::area(bounds, cancel)?;
                doc.snapshot.objects().next().ok_or("Empty area")?;
                Ok(files::opened(Editor::new(doc)?, None, OpenSource::Download))
            });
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
                let doc = rustgis_osm_editor::api::download(id, cancel)?;
                Ok(files::opened(Editor::new(doc)?, Some(id), OpenSource::Download))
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
    doc: Arc<xml::Document>,
    review: Review,
    choices: std::collections::BTreeMap<ObjectId, Choice>,
}

impl Incoming {
    pub(super) fn new(doc: xml::Document, review: Review) -> Self {
        Self { doc: Arc::new(doc), review, choices: Default::default() }
    }
}

impl Panel {
    /// The missing objects are looked for when the section is opened, and again after an edit. That goes
    /// through the references of the whole copy here, once: in the background it would stop editing
    /// after each edit.
    pub(super) fn update_buttons(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: ObjectId) {
        let Some(e) = &self.editor else { return };
        if !e.allow_download()
            || self.job.is_some()
            || self.basic.pending()
            || self.review.is_some()
            || self.proposed.is_some()
            || !self.vertices.is_empty()
        {
            return;
        }
        let mut get = None;
        ui.collapsing(tl!("Update from OpenStreetMap"), |ui| {
            if identity_positive(id)
                && ui.button(crate::i18n::fmt("Refresh {object}", &[("object", &names::short(&e.document().snapshot, id))])).clicked()
            {
                get = Some(id);
            }
            let missing =
                (self.missing).get_or_insert_with(|| e.document().snapshot.unresolved().filter(|id| identity_positive(*id)).collect());
            if !missing.is_empty() {
                ui.label(format!("{} missing references. Select one to download.", missing.len()));
                egui::ScrollArea::vertical().id_salt("osm-missing").max_height(120.).show_rows(ui, 22., missing.len(), |ui, range| {
                    for id in missing.get(range).into_iter().flatten() {
                        if ui.button(label(*id)).clicked() {
                            get = Some(*id);
                        }
                    }
                });
            }
        });
        if let Some(target) = get {
            let copy = e.clone();
            self.start(ctx, false, move |cancel| {
                let doc = rustgis_osm_editor::api::download(target, cancel)?;
                let review = copy.review(&doc, &|| !cancel.load(Ordering::Relaxed))?;
                Ok(Done::Incoming(doc, review))
            });
        }
    }

    /// Takes over the reviewed data and closes the review.
    pub(super) fn merge(&mut self, merge: rustgis_osm_editor::edit::Merge) {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else {
            self.message = "The working copy is busy".into();
            return;
        };
        let n = editor.merge(merge);
        self.message = crate::i18n::fmt("Objects brought up to date: {n}", &[("n", &n.to_string())]);
        if n > 0 {
            self.touched();
        }
        self.incoming = None;
    }

    pub(super) fn merge_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let (Some(p), Some(e)) = (&mut self.incoming, &self.editor) else { return };
        let r = &p.review;
        ui.heading(tl!("Review server data"));
        ui.label(format!("{} new · {} updated · {} older (ignored) · {} conflicts", r.added, r.newer, r.stale, r.conflicts.len()));
        ui.label(tl!("Your edits are kept unless you choose otherwise below."));
        for &id in &r.conflicts {
            let (Some(local), Some(remote)) = (e.document().snapshot.get(id), p.doc.snapshot.get(id)) else { continue };
            ui.push_id(id, |ui| {
                ui.collapsing(crate::i18n::fmt("{text}", &[("text", &names::full(&e.document().snapshot, id))]), |ui| {
                    ui.monospace(format!("Local\n{local:#?}\nServer\n{remote:#?}"));
                    let mut choice = p.choices.get(&id).copied();
                    ui.radio_value(&mut choice, None, tl!("Keep my version as it is"))
                        .on_hover_text(tl!("OpenStreetMap refuses its upload when it has a newer version."));
                    ui.radio_value(&mut choice, Some(Choice::Mine), tl!("Keep my version instead of the server's"))
                        .on_hover_text(tl!("Uploading it replaces what someone else changed. Compare the two first."));
                    ui.radio_value(&mut choice, Some(Choice::Server), tl!("Take the server's version"))
                        .on_hover_text(tl!("Your edits of this object go."));
                    match choice {
                        Some(choice) => p.choices.insert(id, choice),
                        None => p.choices.remove(&id),
                    };
                });
            });
        }
        if ui.button(tl!("Apply reviewed updates")).clicked() {
            let (copy, doc, choices) = (e.clone(), p.doc.clone(), p.choices.clone());
            self.message.clear();
            // The review stays until it is done: after a refusal another choice can be made.
            self.start(ctx, false, move |cancel| {
                let merge = copy.reconcile(&doc, &choices, &|| !cancel.load(Ordering::Relaxed))?;
                Ok(Done::Merge(copy, merge))
            });
        } else if ui.button(tl!("Cancel")).clicked() {
            self.incoming = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The panel at one of its forms, once no job runs.
    fn harness(p: Panel, form: fn(&mut Panel, &mut egui::Ui, &egui::Context)) -> egui_kittest::Harness<'static, Panel> {
        egui_kittest::Harness::builder().with_size(egui::vec2(700., 1600.)).build_ui_state(
            move |ui, p: &mut Panel| {
                let ctx = ui.ctx().clone();
                p.show(&ctx);
                if !p.busy() {
                    form(p, ui, &ctx);
                }
            },
            p,
        )
    }

    fn wait(h: &mut egui_kittest::Harness<'static, Panel>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.step();
        while h.state().busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            h.step();
        }
        h.run_steps(3);
    }

    fn panel(object: &str, body: &str) -> Panel {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": object, "text": format!("<osm version='0.6'>{body}</osm>")})).unwrap();
        p
    }

    /// A choice that is refused can be changed: the review stays with what was downloaded.
    #[test]
    fn a_refused_choice_keeps_the_review() {
        use egui_kittest::kittest::Queryable;
        let mut p = panel("way 1", "<way id='1' version='2' visible='false' action='modify'><tag k='a' v='b'/></way>");
        let doc = xml::read("<osm version='0.6'><way id='1' version='3'/></osm>".as_bytes()).unwrap();
        let review = p.editor.as_ref().unwrap().review(&doc, &|| true).unwrap();
        p.incoming = Some(Incoming::new(doc, review));
        let mut h = harness(p, Panel::merge_form);
        h.run_steps(3);
        h.state_mut().incoming.as_mut().unwrap().choices.insert(ObjectId::Way(1), Choice::Mine);
        h.get_by_label("Apply reviewed updates").click();
        wait(&mut h);
        assert!(h.state().message.contains("is hidden"), "{}", h.state().message);
        let kept = h.state().incoming.as_ref().and_then(|i| i.choices.get(&ObjectId::Way(1)).copied());
        assert!(matches!(kept, Some(Choice::Mine)), "the review is gone");
        h.state_mut().incoming.as_mut().unwrap().choices.insert(ObjectId::Way(1), Choice::Server);
        // Cancelled while it runs, nothing is taken over.
        h.get_by_label("Apply reviewed updates").click();
        h.step();
        h.state().job.as_ref().expect("a job").cancel.store(true, Ordering::Relaxed);
        wait(&mut h);
        assert!(h.state().incoming.is_some() && !h.state().dirty());
        h.get_by_label("Apply reviewed updates").click();
        wait(&mut h);
        assert!(h.state().incoming.is_none() && h.state().message.contains("brought up to date"));
    }

    #[test]
    fn a_changeset_is_previewed_in_the_background() {
        use egui_kittest::kittest::Queryable;
        let mut p = panel("node 1", "<node id='1' version='2' lat='1' lon='2'/>");
        p.edit_for_test();
        p.publish.open = true;
        let mut h = harness(p, Panel::publish_controls);
        h.run_steps(3);
        h.get_by_label("Preview changeset").click();
        wait(&mut h);
        assert!(h.state().message.contains("changeset comment") && !h.state().publish.reviewing());
        h.state_mut().publish.say("Test");
        h.get_by_label("Preview changeset").click();
        h.step();
        assert!(h.state().job.is_some());
        assert!(!h.state_mut().commit(vec![Edit::Tag(ObjectId::Node(NodeId(1)), "a".into(), Some("b".into()))]), "the copy is in use");
        wait(&mut h);
        assert!(h.state().publish.reviewing() && h.state().message.is_empty());
    }

    #[test]
    fn the_missing_objects_are_those_after_the_last_edit() {
        use egui_kittest::kittest::Queryable;
        let members = "<member type='node' ref='5' role=''/><member type='way' ref='6' role=''/>";
        let p = panel("relation 9", &format!("<relation id='9' version='1'>{members}</relation>"));
        let mut h = harness(p, |p, ui, ctx| p.update_buttons(ui, ctx, ObjectId::Relation(9)));
        h.run_steps(3);
        assert!(h.state().missing.is_none(), "looked for while the section is closed");
        h.get_by_label("Update from OpenStreetMap").click();
        h.run_steps(20);
        assert!(h.query_by_label_contains("2 missing references").is_some());
        assert!(h.state_mut().commit(vec![Edit::RemoveMember { relation: 9, at: 0 }]));
        h.run_steps(3);
        assert!(h.query_by_label_contains("1 missing references").is_some());
    }

    #[test]
    fn download_cannot_replace_the_working_copy() -> Result<(), String> {
        let mut panel = Panel::default();
        panel.download_dialog([0.; 4]);
        let request = panel.download.as_mut().ok_or("Missing download dialog")?;
        request.kind = "relation";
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

    /// An area is chosen on a map in the download window: the main map's view when the API takes
    /// that much, and Download waits for a box it takes.
    #[test]
    fn an_area_to_download_is_chosen_on_a_map() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let _offline = areapicker::tests::offline();
        let mut app = crate::RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        app.ui.tab = crate::ribbon::OSM_TAB.into();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.step();
        let request = |h: &egui_kittest::Harness<'_, crate::RustGisApp>| h.state().osm_editor.download.as_ref().map(Request::area);
        let button = |h: &egui_kittest::Harness<'_, crate::RustGisApp>| {
            h.get_by_role_and_label(Role::Button, "Download area").accesskit_node().is_disabled()
        };

        // Over a wide view there is no box yet, and nothing to download.
        h.state_mut().run("map.zoomToExtent", serde_json::json!({"extent": [4.0, 50.0, 6.0, 51.0]})).unwrap();
        h.step();
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "download"})).unwrap();
        h.run_steps(3);
        // The dialog opens on the area and its map, which an object's ID has no use for.
        assert!(h.query_by_label("Area map").is_some());
        h.get_by_role_and_label(Role::RadioButton, "Relation").click();
        h.run_steps(3);
        assert!(h.query_by_label("Area map").is_none(), "the map is the area's");
        h.get_by_role_and_label(Role::RadioButton, "Area").click();
        h.run_steps(3);
        assert!(button(&h) && h.query_by_label_contains("Drag a box on the map, or enter").is_some());
        assert_eq!(request(&h), Some(Err("Drag a box on the map first.".into())));

        // A box dragged across most of that map is more than the API takes.
        let rect = h.get_by_label("Area map").rect();
        areapicker::tests::drag(&mut h, egui::PointerButton::Primary, rect.min + egui::vec2(60., 60.), rect.max - egui::vec2(60., 60.));
        assert!(button(&h) && h.query_by_label_contains("more than the 0.25 allowed").is_some());
        assert!(request(&h).is_some_and(|area| area.is_err_and(|why| why.contains("up to 0.25 square degrees"))));

        // A small one is taken.
        let rect = h.get_by_label("Area map").rect();
        areapicker::tests::drag(&mut h, egui::PointerButton::Primary, rect.center(), rect.center() + egui::vec2(8., 8.));
        assert!(!button(&h) && h.query_by_label_contains("more than").is_none());
        assert!(request(&h).is_some_and(|area| area.is_ok_and(|b| areapicker::size(b) < 0.25)));

        // Opened over a view the API takes, the box is that view.
        h.state_mut().run("map.zoomToExtent", serde_json::json!({"extent": [4.3498, 50.8474, 4.3531, 50.8494]})).unwrap();
        h.step();
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "download"})).unwrap();
        h.get_by_role_and_label(Role::RadioButton, "Area").click();
        h.run_steps(3);
        let view = rustgis_engine::cmd::workspace::view_extent(&h.state().session);
        let area = request(&h).and_then(Result::ok).expect("a box");
        for (got, want) in area.iter().zip([view.min_x, view.min_y, view.max_x, view.max_y]) {
            assert!((got - want).abs() < 1e-6, "{area:?} is not the view {view:?}");
        }
        assert!(!button(&h));
    }
}
