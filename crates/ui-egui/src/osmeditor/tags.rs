//! The tags of the selected object: a preset's form, the full table and the exact key and value.
use super::*;
use rustgis_engine::data::osm::model::Object;
use rustgis_osm_editor::presets::{self, PRESETS, Preset};

#[derive(Default)]
pub(super) struct State {
    /// The preset under review.
    preset: Option<&'static Preset>,
    /// The key being typed into, with its text so far.
    draft: Option<(String, String)>,
}

/// A value edited in place. It is taken when the box is left or Enter is pressed; Escape gives
/// the old value back.
fn value_box(
    ui: &mut egui::Ui,
    draft: &mut Option<(String, String)>,
    salt: &str,
    key: &str,
    value: &str,
    name: &egui::Response,
) -> Option<String> {
    let mut text = match draft {
        Some((k, text)) if k == key => text.clone(),
        _ => value.to_owned(),
    };
    let edit = egui::TextEdit::singleline(&mut text).id_salt((salt, key)).desired_width(f32::INFINITY);
    let response = ui.add(edit).labelled_by(name.id);
    if response.changed() {
        *draft = Some((key.to_owned(), text));
    }
    if !response.lost_focus() {
        return None;
    }
    let (_, text) = draft.take_if(|(k, _)| k == key)?;
    (text != value && !ui.input(|i| i.key_pressed(egui::Key::Escape))).then_some(text)
}

/// Sets `key`, or removes it when its value was emptied.
fn retag(id: ObjectId, key: &str, text: String) -> Edit {
    Edit::Tag(id, key.to_owned(), (!text.trim().is_empty()).then_some(text))
}

fn value_of<'a>(object: &'a Object, key: &str) -> (Option<&'a str>, usize) {
    let mut held = object.tags.iter().filter(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let first = held.next();
    (first, usize::from(first.is_some()) + held.count())
}

impl Panel {
    /// What an edit makes out of date.
    pub(super) fn touched(&mut self) {
        self.session_saved = false;
        self.stops = None;
        self.missing = None;
        self.relation.edited();
        self.route_editor.edited();
        self.transit.stale = true;
        self.validation.stale = true;
    }

    /// Applies `edits` in one undo step and says how it went.
    pub(super) fn commit(&mut self, edits: Vec<Edit>) -> bool {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else { return false };
        let done = editor.apply(edits);
        self.message = match &done {
            Ok(0) => tl!("No change").into(),
            Ok(_) => tl!("Applied to working copy").into(),
            Err(e) => e.clone(),
        };
        if matches!(done, Ok(n) if n > 0) {
            self.touched();
        }
        done.is_ok()
    }

    /// The edits that apply `preset` to the whole selection, or why it can't be.
    pub(super) fn preset_edits(&self, preset: &Preset) -> Result<Vec<Edit>, &'static str> {
        let data = &self.editor.as_ref().ok_or("Open an OSM working copy first.")?.document().snapshot;
        if self.id.is_none() {
            return Err("Select an object first.");
        }
        let mut edits = Vec::new();
        for id in self.selection() {
            let object = data.get(id).ok_or("Object missing from this extract.")?;
            if !preset.fits(object) {
                return Err("This preset describes another kind of object.");
            }
            let plan = preset.plan(object);
            if !plan.conflicts.is_empty() {
                return Err("A tag of this preset already has another value.");
            }
            if !plan.duplicates.is_empty() {
                return Err("Resolve duplicate keys individually first.");
            }
            edits.extend(preset.edits(object));
        }
        if edits.is_empty() { Err("The selection already has every tag of this preset.") } else { Ok(edits) }
    }

    pub(super) fn tags_panel(&mut self, ui: &mut egui::Ui, id: ObjectId) {
        // Held only while drawing: an edit needs the copy to itself.
        let Some(editor) = self.editor.clone() else { return };
        let data = &editor.document().snapshot;
        let Some(object) = data.get(id) else {
            ui.label(tl!("Object missing from this extract."));
            return;
        };
        let name = names::line(&[&names::full(data, id)]);
        ui.add(egui::Label::new(egui::RichText::new(name).weak()).truncate());
        let mut edits = self.preset_controls(ui, data, object);
        if edits.is_empty() {
            edits = self.table(ui, object);
        }
        ui.separator();
        if let Some(asked) = self.tag_form(ui, data, object) {
            edits = asked;
        }
        drop(editor);
        if !edits.is_empty() {
            self.commit(edits);
        }
    }

    fn preset_controls(&mut self, ui: &mut egui::Ui, data: &Snapshot, object: &Object) -> Vec<Edit> {
        let current = presets::matching(object);
        ui.horizontal(|ui| {
            ui.menu_button(tl!("Presets"), |ui| {
                let mut group = "";
                for preset in PRESETS {
                    if preset.group == group {
                        continue;
                    }
                    group = preset.group;
                    let rows: Vec<_> = PRESETS.iter().filter(|p| p.group == group && p.fits(object)).collect();
                    if rows.is_empty() {
                        continue;
                    }
                    crate::widgets::submenu(ui, tl!(group), |ui| {
                        for row in rows {
                            if ui.button(tl!(row.name)).clicked() {
                                self.tags.preset = Some(row);
                                ui.close();
                            }
                        }
                    });
                }
            });
            ui.strong(current.map_or(tl!("No matching preset"), |p| tl!(p.name)));
        });
        if let Some(preset) = self.tags.preset {
            return self.preset_review(ui, data, preset);
        }
        let Some(current) = current.filter(|p| !p.fields.is_empty()) else { return Vec::new() };
        let mut edits = Vec::new();
        // The iD profile leads with the form, the JOSM profile with the table.
        egui::CollapsingHeader::new(tl!("Suggested tags"))
            .id_salt("osm-preset-fields")
            .default_open(self.profile == interaction::Profile::Id)
            .show(ui, |ui| {
                egui::Grid::new("osm-fields").num_columns(2).show(ui, |ui| {
                    for key in current.fields {
                        let (value, count) = value_of(object, key);
                        let name = ui.label(*key);
                        if count > 1 {
                            ui.weak(tl!("Several values"));
                        } else if let Some(text) = value_box(ui, &mut self.tags.draft, "field", key, value.unwrap_or_default(), &name) {
                            edits.push(retag(object.id(), key, text));
                        }
                        ui.end_row();
                    }
                });
            });
        edits
    }

    /// What the preset would add, and what stands in its way, before anything changes.
    fn preset_review(&mut self, ui: &mut egui::Ui, data: &Snapshot, preset: &'static Preset) -> Vec<Edit> {
        let ready = self.preset_edits(preset);
        let mut result = Vec::new();
        ui.group(|ui| {
            ui.strong(tl!(preset.name));
            let ids = self.selection();
            for id in ids.iter().take(20) {
                let Some(object) = data.get(*id) else { continue };
                if ids.len() > 1 {
                    ui.label(label(*id));
                }
                let plan = preset.plan(object);
                for (key, value) in &plan.add {
                    ui.monospace(format!("+ {key} = {value}"));
                }
                for (key, value) in preset.tags.iter().filter(|(key, _)| plan.present.contains(key)) {
                    ui.weak(format!("{key} = {value}"));
                }
                for (key, value) in &plan.conflicts {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{key} = {value}")).on_hover_text(tl!("Kept as it is"));
                }
                for key in &plan.duplicates {
                    ui.colored_label(ui.visuals().error_fg_color, format!("{key} ×"));
                }
            }
            if ids.len() > 20 {
                ui.weak(crate::i18n::fmt("and {n} more", &[("n", &(ids.len() - 20).to_string())]));
            }
            if let Err(why) = &ready {
                ui.label(tl!(why));
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(ready.is_ok(), egui::Button::new(tl!("Add tags"))).clicked() {
                    self.tags.preset = None;
                    result = ready.unwrap_or_default();
                }
                if ui.button(tl!("Cancel")).clicked() {
                    self.tags.preset = None;
                }
            });
        });
        result
    }

    fn table(&mut self, ui: &mut egui::Ui, object: &Object) -> Vec<Edit> {
        let mut edits = Vec::new();
        if object.tags.is_empty() {
            ui.weak(tl!("No tags"));
        }
        egui::Grid::new("osm-tags").num_columns(3).striped(true).show(ui, |ui| {
            for (row, (key, value)) in object.tags.iter().take(200).enumerate() {
                let gone = crate::i18n::fmt("Remove {key}", &[("key", key)]);
                let single = value_of(object, key).1 == 1;
                if crate::widgets::flat_icon_button(ui, "close", &gone, &gone, single).clicked() && single {
                    edits.push(Edit::Tag(object.id(), key.clone(), None));
                }
                let name = ui.selectable_label(self.key == *key, key);
                if name.clicked() {
                    self.key.clone_from(key);
                    self.value.clone_from(value);
                    self.remove = false;
                    self.resolve = false;
                    self.message.clear();
                }
                if single {
                    if let Some(text) = value_box(ui, &mut self.tags.draft, "row", key, value, &name) {
                        edits.push(retag(object.id(), key, text));
                    }
                } else {
                    ui.push_id(row, |ui| {
                        ui.label(value).on_hover_text(tl!("This key occurs more than once. Select it to resolve it below."))
                    });
                }
                ui.end_row();
            }
        });
        if object.tags.len() > 200 {
            ui.label(tl!("Showing the first 200 tags. Enter another key below."));
        }
        edits
    }

    /// One key and value, exactly as typed: a new tag, a duplicate to resolve or a tag for the
    /// whole selection.
    fn tag_form(&mut self, ui: &mut egui::Ui, data: &Snapshot, object: &Object) -> Option<Vec<Edit>> {
        let id = object.id();
        let mut asked = None;
        ui.horizontal(|ui| {
            let name = ui.label(tl!("Key"));
            if ui.text_edit_singleline(&mut self.key).labelled_by(name.id).changed() {
                self.resolve = false;
            }
        });
        ui.horizontal(|ui| {
            let name = ui.label(tl!("Value"));
            ui.text_edit_singleline(&mut self.value).labelled_by(name.id);
        });
        ui.checkbox(&mut self.remove, tl!("Remove tag"));
        let (old, count) = value_of(object, &self.key);
        if count > 1 {
            ui.checkbox(&mut self.resolve, tl!("Resolve all occurrences of this key"));
        }
        if self.key.is_empty() {
            return None;
        }
        let value = (!self.remove).then(|| self.value.clone());
        ui.label(format!("{}  →  {}", old.unwrap_or("—"), value.as_deref().unwrap_or("—")));
        if !self.basic.extra.is_empty() {
            let selection = self.selection();
            let mut old_values = std::collections::BTreeMap::new();
            let mut duplicate = false;
            for object in selection.iter().filter_map(|id| data.get(*id)) {
                let (value, count) = value_of(object, &self.key);
                *old_values.entry(value).or_insert(0usize) += 1;
                duplicate |= count > 1;
            }
            ui.collapsing(tl!("Review tag across selection"), |ui| {
                egui::ScrollArea::vertical().id_salt("osm-values").max_height(90.).show(ui, |ui| {
                    for (v, n) in old_values {
                        ui.label(format!("{n} × {} → {}", v.unwrap_or("—"), value.as_deref().unwrap_or("—")));
                    }
                });
                if duplicate {
                    ui.label(tl!("Resolve duplicate keys individually first."));
                } else if ui.button(tl!("Apply tag to selection")).clicked() {
                    asked = Some(selection.iter().map(|target| Edit::Tag(*target, self.key.clone(), value.clone())).collect());
                }
            });
        }
        if ui.add_enabled(count <= 1 || self.resolve, egui::Button::new(tl!("Apply tag"))).clicked() {
            asked = Some(vec![if count > 1 {
                Edit::ResolveDuplicates(id, self.key.clone(), value)
            } else {
                Edit::Tag(id, self.key.clone(), value)
            }]);
            self.resolve = false;
        }
        asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn tag(p: &Panel, key: &str) -> Option<String> {
        let data = &p.editor.as_ref()?.document().snapshot;
        value_of(data.get(p.id?)?, key).0.map(str::to_owned)
    }

    fn harness(object: &str, text: &str) -> Harness<'static, Panel> {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": object, "text": text})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(420., 900.)).build_ui_state(
            |ui, p: &mut Panel| {
                if let Some(id) = p.id {
                    p.tags_panel(ui, id);
                }
            },
            p,
        );
        h.run_steps(3);
        h
    }

    const STOP: &str = r#"<osm version="0.6"><node id="1" lat="50" lon="4"><tag k="highway" v="bus_stop"/><tag k="public_transport" v="platform"/>
        <tag k="bus" v="yes"/><tag k="name" v="Centre"/></node><node id="2" lat="50" lon="4"/></osm>"#;

    /// The form of the preset an object matches edits its tags; Escape takes nothing.
    #[test]
    fn a_suggested_tag_is_typed_in_place() {
        use egui::Key;
        let mut h = harness("node 1", STOP);
        assert!(h.query_by_label("Bus stop").is_some());
        let shelter = |h: &Harness<'static, Panel>| tag(h.state(), "shelter");
        for (text, key, expected) in [("no", Key::Escape, None), ("yes", Key::Enter, Some("yes"))] {
            h.get_by_label("shelter").focus();
            h.run_steps(2);
            h.get_by_label("shelter").type_text(text);
            h.run_steps(2);
            assert_eq!(shelter(&h), None, "nothing is taken while typing");
            h.key_press(key);
            h.run_steps(3);
            assert_eq!(shelter(&h).as_deref(), expected);
        }
        assert_eq!(tag(h.state(), "name").as_deref(), Some("Centre"));
        h.get_by_label("Remove name").click();
        h.run_steps(3);
        assert_eq!(tag(h.state(), "name"), None);
    }

    #[test]
    fn a_preset_is_reviewed_before_it_changes_anything() {
        let mut h = harness("node 2", STOP);
        let bench = PRESETS.iter().find(|p| p.name == "Bench").unwrap();
        h.state_mut().tags.preset = Some(bench);
        h.run_steps(3);
        assert!(h.query_by_label("+ amenity = bench").is_some() && !h.state().dirty());
        h.get_by_label("Add tags").click();
        h.run_steps(3);
        assert_eq!(tag(h.state(), "amenity").as_deref(), Some("bench"));
        // Another feature now stands in the way, and nothing is overwritten.
        let basket = PRESETS.iter().find(|p| p.name == "Waste basket").unwrap();
        assert!(h.state().preset_edits(basket).is_err());
        assert!(h.state().preset_edits(bench).is_err(), "nothing left to add");
        // One object of the selection with a conflict holds the whole preset back.
        let lamp = PRESETS.iter().find(|p| p.name == "Street lamp").unwrap();
        h.state_mut().pick(ObjectId::Node(NodeId(1)), true, false);
        assert!(h.state().preset_edits(lamp).is_err());
    }
}
