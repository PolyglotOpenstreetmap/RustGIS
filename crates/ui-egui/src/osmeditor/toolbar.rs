//! The OSM ribbon tab. Each control is an action of `ui.osmAction`, so the ribbon, the view tab
//! and a walkthrough script reach the working copy the same way. Forms stay in the panel.
use super::*;
use crate::RustGisApp;
use crate::widgets::{big_for, col, group, small_checked_for};
use serde_json::json;

/// What opens a working copy: refused while one is open, as only one is.
const SOURCES: [&str; 4] = ["open", "area", "session", "download"];

impl Panel {
    /// Why `action` can't run now, as its control's tooltip says; `None` when it can.
    pub(crate) fn why_not(&self, action: &str) -> Option<&'static str> {
        // Coming back to the copy's view is never in the way, a running job's progress is read there.
        if action == "show" && self.editor.is_some() {
            return None;
        }
        // Panels come and go whatever is under way, but the inspector holds its question.
        if let Some(key) = action.strip_prefix("panel.")
            && self.editor.is_some()
        {
            return match layout::Which::from_key(key) {
                None => Some("Unknown OSM action"),
                Some(layout::Which::Object) if self.needs_inspector() => Some("Finish the current operation before hiding the inspector."),
                Some(_) => None,
            };
        }
        if self.busy() {
            return Some("An OSM operation is running.");
        }
        if SOURCES.contains(&action) {
            return self.editor.is_some().then_some("Close the current OSM working copy first.");
        }
        if self.editor.is_none() {
            return Some("Open an OSM working copy first.");
        }
        // The panel shows these reviews in place of the object's form.
        if self.publish.reviewing() {
            return Some("Go back to editing from the changeset review first.");
        }
        if self.incoming.is_some() {
            return Some("Apply or cancel the server data review first.");
        }
        if self.review.is_some() {
            return Some("Apply or cancel the geometry review first.");
        }
        if self.basic.pending() || self.operation.is_some() {
            return Some("Apply or cancel the pending edit first.");
        }
        let drafting = !self.vertices.is_empty();
        let pending = drafting || self.proposed.is_some();
        if pending && action.contains('.') {
            return Some("Finish or cancel the sketch or move first.");
        }
        if let Some(name) = action.strip_prefix("geo.") {
            return if geometry(name).is_none() { Some("Unknown OSM action") } else { self.no_geometry() };
        }
        if let Some(name) = action.strip_prefix("preset.") {
            return match preset(name) {
                None => Some("Unknown OSM action"),
                Some(preset) => self.preset_edits(preset).err(),
            };
        }
        match action {
            "stops" if self.route().is_none() => Some("Select a route relation first."),
            "undo" | "redo" => drafting.then_some("Finish or cancel the sketch first."),
            "changes" if !self.dirty() => Some("Nothing changed since the copy was opened or saved."),
            "changeset" if self.publish.uncertain => Some("Upload status needs verification. Check your OSM changesets."),
            "polygon" | "point" if self.profile != interaction::Profile::Id => Some("The JOSM profile places a single node with Draw."),
            "close" | "changes" => None,
            _ => pending.then_some("Finish or cancel the sketch or move first."),
        }
    }

    /// Why no geometry edit can be asked for now.
    fn no_geometry(&self) -> Option<&'static str> {
        (self.confirm || self.tool != Tool::Select || !matches!(self.id, Some(ObjectId::Node(_) | ObjectId::Way(_))))
            .then_some("Select a node or way and finish pending reviews first.")
    }

    /// Runs one of the ribbon's actions. `bounds` is the map's view, which a download starts from.
    pub(crate) fn act(&mut self, action: &str, bounds: [f64; 4]) -> Result<(), String> {
        use interaction::Profile;
        if let Some(why) = self.why_not(action) {
            return Err(why.into());
        }
        if !SOURCES.contains(&action) {
            // What an action did is read in the copy's own view.
            self.reveal();
        }
        if let Some(name) = action.strip_prefix("geo.").and_then(geometry) {
            self.basic.request = Some(name);
            return Ok(());
        }
        if let Some(which) = action.strip_prefix("panel.").and_then(layout::Which::from_key) {
            self.set_open(which, !self.is_open(which));
            return Ok(());
        }
        if let Some(preset) = action.strip_prefix("preset.").and_then(preset) {
            let edits = self.preset_edits(preset)?;
            return if self.commit(edits) { Ok(()) } else { Err(self.message.clone()) };
        }
        match action {
            "customizeStop" => self.customize_stop()?,
            "splitRoundabout" => self.split_roundabout()?,
            "stops" => {
                self.set_open(layout::Which::Transit, true);
                self.queued = Some(Queued::Stops);
            }
            "open" => {
                self.open_file(None, bounds);
            }
            "area" => {
                self.open_area(bounds);
            }
            "session" => {
                self.resume_dialog(bounds);
            }
            "download" => self.download_dialog(bounds),
            "show" => {}
            "josm" | "id" => {
                let profile = if action == "josm" { Profile::Josm } else { Profile::Id };
                if self.profile != profile {
                    self.profile = profile;
                    self.tool = Tool::Select;
                }
            }
            "select" => self.tool = Tool::Select,
            "point" | "polygon" | "draw" | "stopPosition" | "edgeSelection" | "doubleSplit" => {
                // A context-menu pick can still be waiting for the Select inspector.
                self.basic.request = None;
                self.tool = match action {
                    "point" => Tool::Point,
                    "polygon" => Tool::Area,
                    "stopPosition" => Tool::Stop,
                    "edgeSelection" => Tool::Edge,
                    "doubleSplit" => Tool::Piece,
                    _ => Tool::Draw,
                };
            }
            "snap" => self.snap = !self.snap,
            "undo" | "redo" => self.history(action == "undo"),
            "changes" => self.set_open(layout::Which::Changes, true),
            "save" => {
                if let Some(path) = crate::dialogs::pick_save("edited.osm", &["osm"], "OpenStreetMap XML") {
                    self.queued = Some(Queued::Save(path));
                }
            }
            "saveSession" => {
                if let Some(path) = crate::dialogs::pick_save("editing.rgosm", &["rgosm"], "RustGIS OSM session") {
                    self.queued = Some(Queued::Output(path, true));
                }
            }
            "export" => {
                if let Some(path) = crate::dialogs::pick_save("changes.osc", &["osc"], "OSMChange XML") {
                    self.queued = Some(Queued::Output(path, false));
                }
            }
            "changeset" => {
                self.inspector_hidden = false;
                self.publish.open = !self.publish.open;
            }
            "close" => {
                if self.needs_save() {
                    self.confirm = true;
                } else {
                    *self = self.fresh();
                }
            }
            _ => return Err("Unknown OSM action".into()),
        }
        Ok(())
    }

    /// One step back or forward in the copy's history. Nothing is selected once the step took
    /// the selected object away.
    pub(super) fn history(&mut self, undo: bool) {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else { return };
        if !(if undo { editor.undo() } else { editor.redo() }) {
            self.message =
                if undo { tl!("Nothing to undo in the working copy.") } else { tl!("Nothing to redo in the working copy.") }.into();
            return;
        }
        let data = &editor.document().snapshot;
        let gone = self.id.is_some_and(|id| data.get(id).is_none_or(|o| o.metadata.action == Some(Action::Delete)));
        self.basic = Default::default();
        self.tags = Default::default();
        self.touched();
        self.key.clear();
        self.value.clear();
        self.remove = false;
        self.resolve = false;
        self.proposed = None;
        self.message.clear();
        // The places clicked may be on what is gone.
        self.cuts.clear();
        if gone {
            // These tools stay for the next click, also when the last one is taken back.
            let stays = matches!(self.tool, Tool::Stop | Tool::Edge | Tool::Piece);
            let tool = std::mem::replace(&mut self.tool, Tool::Select);
            self.deselect();
            if stays {
                self.tool = tool;
            }
        }
    }
}

/// The geometry command of that name, whichever profile has a shortcut for it.
fn geometry(name: &str) -> Option<&'static str> {
    commands::commands(interaction::Profile::Id).into_iter().map(|c| c.name).find(|n| *n == name)
}

fn preset(name: &str) -> Option<&'static rustgis_osm_editor::presets::Preset> {
    rustgis_osm_editor::presets::PRESETS.iter().find(|p| p.name == name)
}

fn buttons(ui: &mut egui::Ui, app: &mut RustGisApp, actions: &[commands::Action]) {
    for chunk in actions.chunks(3) {
        col(ui, |ui| {
            for cmd in chunk {
                let why = app.osm_editor.why_not(cmd.id);
                let checked = cmd.id == "changes" && app.osm_editor.changes_open;
                small_checked_for(ui, app, cmd.icon, cmd.label, cmd.description, "ui.osmAction", json!({"action":cmd.id}), checked, why);
            }
        });
    }
}

/// The layer read from an `.osm` file that a working copy is offered of: the selected one first.
fn map_layer(app: &RustGisApp) -> Option<u32> {
    let map = app.session.map();
    let selected = app.session.active_layer.and_then(|id| map.layer(id));
    selected.into_iter().chain(&map.layers).find(|l| layer_file(l).is_some()).map(|l| l.id)
}

/// The tab's groups. A control that can't run now is drawn disabled, with the reason in its tooltip.
pub(crate) fn tab(app: &mut RustGisApp, ui: &mut egui::Ui) {
    use interaction::Profile;
    let run = "ui.osmAction";
    let params = |action: &str| json!({"action": action});
    let why = |app: &RustGisApp, action: &str| app.osm_editor.why_not(action);
    group(ui, "Working Copy", |ui| {
        if !app.osm_editor.active() {
            // An .osm file opened with Add Data is on the map as layers, which are not edited as OSM.
            if let Some(layer) = map_layer(app) {
                let why = why(app, "open");
                big_for(
                    ui,
                    app,
                    "vertices",
                    "Edit Map\nLayer",
                    "Edit the .osm file of the selected layer, or of the first one on the map, as a working copy.",
                    "ui.osmEdit",
                    json!({"layer": layer}),
                    false,
                    why,
                );
            }
            buttons(ui, app, commands::OPEN);
        }
        let why = why(app, "close");
        big_for(
            ui,
            app,
            "close",
            "Close\nCopy",
            "Close the working copy. Unsaved changes are asked about first.",
            run,
            params("close"),
            false,
            why,
        );
    });
    if !app.osm_editor.active() {
        group(ui, "Tools", |ui| {
            let profile = app.osm_editor.profile;
            let on = |app: &RustGisApp, tool: Tool| app.osm_editor.tool == tool;
            let (select, checked) = (why(app, "select"), on(app, Tool::Select));
            big_for(
                ui,
                app,
                "select",
                "Select",
                "Click a node or a way to select it. Drag the selected node to move it.",
                run,
                params("select"),
                checked,
                select,
            );
            if profile == Profile::Id {
                let (point, checked) = (why(app, "point"), on(app, Tool::Point));
                big_for(ui, app, "point_tool", "Point (1)", "Click to place a node.", run, params("point"), checked, point);
            }
            let (draw, checked) = (why(app, "draw"), on(app, Tool::Draw));
            let label = if profile == Profile::Id { "Line (2)" } else { "Draw (A)" };
            big_for(
                ui,
                app,
                "line_tool",
                label,
                "Click vertices, then finish the way in the panel or with Enter.",
                run,
                params("draw"),
                checked,
                draw,
            );
            if profile == Profile::Id {
                let why = why(app, "polygon");
                let active = on(app, Tool::Area);
                big_for(ui, app, "polygon_tool", "Area (3)", "Draw a closed way.", run, params("polygon"), active, why);
            }
            col(ui, |ui| {
                let (snap, checked) = (why(app, "snap"), app.osm_editor.snap);
                small_checked_for(
                    ui,
                    app,
                    "vertices",
                    "Snap",
                    "Reuse a nearby node or insert a shared vertex on a way. Hold Ctrl in JOSM or Alt in iD to bypass.",
                    run,
                    params("snap"),
                    checked,
                    snap,
                );
            });
        });
    }
    if app.osm_editor.active() {
        group(ui, "Workspace", |ui| {
            col(ui, |ui| {
                workspace::menus(&mut app.osm_editor, ui);
            })
        });
        group(ui, "Edit", |ui| {
            col(ui, |ui| {
                let p = &mut app.osm_editor;
                edit_menus(ui, p);
            })
        });
    }
    group(ui, "Imagery", |ui| {
        ui.menu_button(tl!("Imagery"), |ui| {
            if ui.button(tl!("Street imagery…")).clicked() {
                if app.run("ui.streetImagery", Value::Null).is_ok() && app.osm_editor.open() {
                    app.osm_editor.reveal();
                }
                ui.close();
            }
            ui.add_enabled_ui(app.osm_editor.editor.is_some() && app.osm_editor.job.is_none(), |ui| {
                for (title, request) in
                    [(tl!("Background and offsets"), None), (tl!("Find imagery"), Some(false)), (tl!("Refresh catalogues"), Some(true))]
                {
                    if ui.button(title).clicked() {
                        app.osm_editor.reveal();
                        app.osm_editor.imagery.picker.expand = true;
                        app.osm_editor.imagery.picker.request = request;
                        ui.close();
                    }
                }
            });
            ui.separator();
            for (title, name) in [(tl!("Custom XYZ / TMS…"), "addTiles"), (tl!("WMS / WMTS service…"), "addService")] {
                if ui.button(title).clicked() {
                    ui.close();
                    if let Err(e) = app.run("ui.dialog", json!({"name":name})) {
                        app.osm_editor.message = e.to_string();
                    }
                }
            }
        });
    });
    group(ui, "Style", |ui| {
        if ui.button(tl!("MapCSS…")).clicked() {
            if app.osm_editor.open() {
                app.osm_editor.reveal();
            }
            app.osm_editor.styles.open = true;
        }
    });
    group(ui, "History", |ui| {
        buttons(ui, app, commands::HISTORY);
    });
    group(ui, "Save", |ui| {
        buttons(ui, app, commands::SAVE);
    });
    group(ui, "OpenStreetMap", |ui| {
        let (why, checked) = (why(app, "changeset"), app.osm_editor.publish.open);
        let desc = "Sign in, write the changeset comment and preview the upload in the panel. Nothing is uploaded from here.";
        big_for(ui, app, "up", "Changeset", desc, run, params("changeset"), checked, why);
    });
}

fn edit_menus(ui: &mut egui::Ui, p: &mut Panel) {
    let why = p.why_not("select").or_else(|| p.no_geometry()).map(crate::i18n::t);
    for (group, title) in [(commands::Group::Geometry, tl!("Geometry")), (commands::Group::Shape, tl!("Shape"))] {
        let response = ui.add_enabled_ui(why.is_none(), |ui| {
            ui.menu_button(title, |ui| {
                for cmd in commands::commands(p.profile).into_iter().filter(|c| c.group == group) {
                    let mut button = egui::Button::new(tl!(cmd.name));
                    if let Some(shortcut) = cmd.shortcut {
                        button = button.shortcut_text(ui.ctx().format_shortcut(&shortcut));
                    }
                    if ui.add(button).clicked() {
                        p.basic.request = Some(cmd.name);
                        ui.close();
                    }
                }
            })
        });
        if let Some(reason) = why {
            response.response.on_disabled_hover_text(reason);
        }
    }
}
