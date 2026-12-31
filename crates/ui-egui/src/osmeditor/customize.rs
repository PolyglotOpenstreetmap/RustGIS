//! The dialog for the tags of the selected stop, and moving them to its platform node.
use super::*;
use rustgis_transit::stop::{self, FEATURES, Stop, TEXTS, VEHICLES};

pub(super) struct Form {
    /// What was selected when it was opened. Another selection starts it again.
    of: Vec<ObjectId>,
    /// The stop as it was read, to see whether it was edited elsewhere, and as typed.
    was: Option<Stop>,
    stop: Stop,
    keep: bool,
    /// Not yet laid out: the name gets the keyboard.
    fresh: bool,
}

/// The stop among `picked`, a node before a way, and a platform way beside it.
fn among(data: &Snapshot, picked: &[ObjectId]) -> (Option<ObjectId>, Option<ObjectId>) {
    let node = |id: &&ObjectId| matches!(id, ObjectId::Node(_));
    let fits = |id: &&ObjectId| stop::suits(data, **id);
    let way = picked.iter().filter(|id| !node(id)).find(fits).copied();
    (picked.iter().filter(node).find(fits).copied().or(way), way)
}

fn vehicle(key: &str) -> &'static str {
    match key {
        "bus" => tl!("Bus"),
        "coach" => tl!("Coach"),
        "trolleybus" => tl!("Trolleybus"),
        "share_taxi" => tl!("Share taxi"),
        "tram" => tl!("Tram"),
        "light_rail" => tl!("Light rail"),
        "subway" => tl!("Metro"),
        "train" => tl!("Train"),
        "monorail" => tl!("Monorail"),
        _ => tl!("Ferry"),
    }
}

fn text(key: &str) -> &'static str {
    match key {
        "name" => tl!("Name"),
        "ref" => tl!("Stop number"),
        "route_ref" => tl!("Lines"),
        "network" => tl!("Network"),
        _ => tl!("Operator"),
    }
}

fn feature(key: &str) -> &'static str {
    match key {
        "shelter" => tl!("Shelter"),
        "bench" => tl!("Bench"),
        "bin" => tl!("Bin"),
        "lit" => tl!("Lit"),
        "tactile_paving" => tl!("Tactile paving"),
        _ => tl!("Wheelchair"),
    }
}

impl Panel {
    /// Opens the dialog for the selected stop, or says what to select.
    pub(super) fn customize_stop(&mut self) -> Result<(), String> {
        let picked = self.selection();
        let data = &self.editor.as_ref().ok_or("Open an OSM working copy first.")?.document().snapshot;
        let was = among(data, &picked).0.and_then(|id| stop::read(data, id));
        let stop = was.clone().ok_or("Select a stop, or a node or platform to make one")?;
        // Open for this already: what was typed stays.
        if self.stop_form.as_ref().is_none_or(|form| form.of != picked) {
            self.stop_form = Some(Form { of: picked, was, stop, keep: false, fresh: true });
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn customizing(&self) -> bool {
        self.stop_form.is_some()
    }

    pub(super) fn stop_window(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.stop_form.take() else { return };
        let Some(editor) = self.editor.clone() else { return };
        let data = &editor.document().snapshot;
        let picked = self.selection();
        let (Some(id), way) = among(data, &picked) else { return };
        let now = stop::read(data, id);
        if picked != form.of || now != form.was {
            // The map or the tag form moved on, and what was typed was for what is gone.
            let Some(stop) = now.clone() else { return };
            form = Form { of: picked, was: now, stop, keep: form.keep, fresh: false };
        }
        let mut open = true;
        // Below the tabs of the views, which it would cover.
        let at = egui::pos2(70., 255.);
        // Also after the main window shrinks.
        let below = egui::Rect::from_min_max(egui::pos2(0., at.y), ctx.content_rect().max);
        let room = (ctx.content_rect().max.y - at.y - 70.).max(120.);
        let (mut apply, mut transfer) = (false, false);
        egui::Window::new(tl!("Customize stop")).id(egui::Id::unique("osm-customize-stop")).open(&mut open).default_pos(at).default_width(340.).default_height(540.0_f32.min(room)).max_height(room).constrain_to(below).vscroll(true).show(
            ctx,
            |ui| {
                // Not while a changeset is reviewed either: the upload is of what was reviewed.
                ui.add_enabled_ui(!self.occupied(), |ui| {
                    ui.strong(names::short(data, id));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut form.stop.position, false, tl!("Platform")).on_hover_text(tl!("Where one waits, beside the road"));
                        ui.radio_value(&mut form.stop.position, true, tl!("Stop position")).on_hover_text(tl!("Where the vehicle stops, on the road or the track"));
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (key, on) in VEHICLES.iter().zip(&mut form.stop.vehicles) {
                            ui.checkbox(on, vehicle(key)).on_hover_text(*key);
                        }
                    });
                    ui.separator();
                    egui::Grid::new("osm-stop-texts").num_columns(2).show(ui, |ui| {
                        for (key, value) in TEXTS.iter().zip(&mut form.stop.texts) {
                            let label = ui.label(text(key)).on_hover_text(*key);
                            let field = ui.add(egui::TextEdit::singleline(value).char_limit(255).desired_width(200.)).labelled_by(label.id);
                            if std::mem::take(&mut form.fresh) {
                                field.request_focus();
                            }
                            apply |= field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            ui.end_row();
                        }
                        for (key, value) in FEATURES.iter().zip(&mut form.stop.features) {
                            let label = ui.label(feature(key)).on_hover_text(*key);
                            ui.horizontal(|ui| {
                                for (tag, title) in [("", tl!("Unknown")), ("yes", tl!("Yes")), ("no", tl!("No"))] {
                                    ui.selectable_value(value, tag.to_owned(), title).labelled_by(label.id);
                                }
                                // Such as wheelchair=limited: kept unless one of these is chosen.
                                if !["", "yes", "no"].contains(&value.as_str()) {
                                    ui.weak(value.as_str());
                                }
                            });
                            ui.end_row();
                        }
                    });
                    ui.separator();
                    let edits = stop::write(data, id, &form.stop);
                    let why = match &edits {
                        Ok(edits) if edits.is_empty() => tl!("No change"),
                        Ok(_) => "",
                        Err(e) => crate::i18n::t(e),
                    };
                    let node = matches!(id, ObjectId::Node(_)) && !form.stop.position;
                    ui.horizontal(|ui| {
                        apply |= ui.add_enabled(why.is_empty(), egui::Button::new(tl!("Apply tags"))).on_disabled_hover_text(why).clicked();
                        let hint = tl!("Moves name, numbers and the like from the selected platform way and from the stop position to this node, and puts this node in the routes instead of them.");
                        transfer = node && ui.button(tl!("Transfer details to platform node")).on_hover_text(hint).clicked();
                    });
                    if edits.is_err() {
                        ui.weak(why);
                    }
                    if node && way.is_some() {
                        ui.checkbox(&mut form.keep, tl!("Leave public_transport=platform on the platform way"));
                    }
                });
            },
        );
        let edits = stop::write(data, id, &form.stop);
        // What was typed and not applied would be lost by the transfer, which changes the same tags.
        // A space at the end of a name isn't written.
        let typed = form.was.as_ref() != Some(&form.stop) && !matches!(&edits, Ok(edits) if edits.is_empty());
        let plan = (transfer && !typed).then(|| stop::transfer(data, id, way, form.keep));
        drop(editor);
        if transfer && typed {
            self.message = tl!("Apply the tags first.").into();
        } else if let Some(plan) = plan {
            self.line_made(plan, false);
        } else if apply {
            match edits {
                Ok(edits) => {
                    if self.commit(edits) {
                        form.was = self.editor.as_ref().and_then(|e| stop::read(&e.document().snapshot, id));
                        form.stop = form.was.clone().unwrap_or_default();
                    }
                }
                Err(e) => self.message = crate::i18n::t(&e).to_owned(),
            }
        }
        if open {
            self.stop_form = Some(form);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    const TOWN: &str = r#"<osm version="0.6"><node id="1" lat="0" lon="0.001"/><node id="2" lat="0" lon="0.002"><tag k="public_transport" v="stop_position"/><tag k="name" v="A"/><tag k="bus" v="yes"/></node>
        <node id="3" lat="-0.0001" lon="0.002"><tag k="highway" v="bus_stop"/><tag k="name" v="A"/></node><way id="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="primary"/></way>
        <relation id="9"><member type="node" ref="2" role="stop"/><member type="way" ref="1" role=""/><tag k="type" v="route"/><tag k="route" v="bus"/></relation></osm>"#;

    fn harness(object: &str) -> Harness<'static, Panel> {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": object, "text": TOWN})).unwrap();
        p.view.shown = true;
        Harness::builder().with_size(egui::vec2(700., 1000.)).allow_missing_glyphs().build_ui_state(
            |ui, p: &mut Panel| {
                let ctx = ui.ctx().clone();
                p.show(&ctx);
            },
            p,
        )
    }

    fn tags(h: &Harness<'static, Panel>, id: ObjectId) -> String {
        let data = &h.state().editor.as_ref().unwrap().document().snapshot;
        let mut all: Vec<_> = data.get(id).unwrap().tags.iter().map(|(k, v)| format!("{k}={v}")).collect();
        all.sort();
        all.join("|")
    }

    #[test]
    fn a_stop_is_tagged_and_gets_the_details() {
        let node = |n| ObjectId::Node(NodeId(n));
        let mut h = harness("node 3");
        h.state_mut().act("customizeStop", [0.; 4]).unwrap();
        h.run_steps(3);
        // The name has the keyboard, so it can be typed right away.
        h.input_mut().events.push(egui::Event::Text("B".into()));
        h.run_steps(2);
        assert_eq!(h.state().stop_form.as_ref().unwrap().stop.texts[0], "AB");
        // Asked for again, it keeps what was typed.
        h.state_mut().act("customizeStop", [0.; 4]).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().stop_form.as_ref().unwrap().stop.texts[0], "AB");
        // Another map is in view: the copy can't be changed there, and what was typed waits.
        h.state_mut().view.shown = false;
        h.run_steps(2);
        assert!(h.query_by_label("Apply tags").is_none());
        h.state_mut().view.shown = true;
        h.run_steps(2);
        assert_eq!(h.state().stop_form.as_ref().unwrap().stop.texts[0], "AB");
        // While something else is asked, such as a changeset under review, nothing is applied.
        h.state_mut().confirm = true;
        h.run_steps(2);
        h.get_by_label("Apply tags").click();
        h.run_steps(3);
        assert_eq!(tags(&h, node(3)), "highway=bus_stop|name=A");
        h.state_mut().confirm = false;
        h.run_steps(2);
        h.get_by_label("Transfer details to platform node").click();
        h.run_steps(3);
        assert_eq!(h.state().message, "Apply the tags first.");
        h.get_by_label("Apply tags").click();
        h.run_steps(3);
        assert_eq!(tags(&h, node(3)), "bus=yes|highway=bus_stop|name=AB|public_transport=platform");
        // Undone elsewhere, the dialog follows.
        h.state_mut().history(true);
        h.run_steps(3);
        assert_eq!(h.state().stop_form.as_ref().unwrap().stop.texts[0], "A");
        // The tags as they are now, with a space that changes nothing, are not in the way of the transfer.
        h.get_by_label("Apply tags").click();
        h.run_steps(3);
        h.state_mut().stop_form.as_mut().unwrap().stop.texts[0].push(' ');
        h.get_by_label("Transfer details to platform node").click();
        h.run_steps(3);
        assert_eq!(tags(&h, node(2)), "bus=yes|public_transport=stop_position");
        assert!(h.state().message.contains("platform node: 1"), "{}", h.state().message);
        // With another selection it is about that, and without a stop it closes.
        h.state_mut().focus(node(2));
        h.run_steps(3);
        assert!(h.state().stop_form.as_ref().unwrap().stop.position);
        h.state_mut().focus(ObjectId::Way(1));
        h.run_steps(3);
        assert!(h.state().stop_form.is_none());
        assert!(h.state_mut().act("customizeStop", [0.; 4]).is_err_and(|e| e.contains("Select a stop")));
    }
}
