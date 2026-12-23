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
        match action {
            "undo" | "redo" => drafting.then_some("Finish or cancel the sketch first."),
            "changes" if !self.dirty() => Some("Nothing changed since the copy was opened or saved."),
            "changeset" if self.publish.uncertain => Some("Upload status needs verification. Check your OSM changesets."),
            "polygon" | "point" if self.profile != interaction::Profile::Id => Some("The JOSM profile places a single node with Draw."),
            "close" | "changes" => None,
            _ => pending.then_some("Finish or cancel the sketch or move first."),
        }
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
        match action {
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
            "point" => self.tool = Tool::Point,
            "polygon" => self.tool = Tool::Area,
            "draw" => self.tool = Tool::Draw,
            "snap" => self.snap = !self.snap,
            "undo" | "redo" => self.history(action == "undo"),
            "changes" => self.changes_open = true,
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

    /// One step back or forward in the copy's history. The selection moves on when the step took
    /// its object away.
    fn history(&mut self, undo: bool) {
        let (Some(id), Some(editor)) = (self.id, self.editor.as_mut().and_then(Arc::get_mut)) else { return };
        if !(if undo { editor.undo() } else { editor.redo() }) {
            return;
        }
        let data = &editor.document().snapshot;
        let next = data
            .get(id)
            .is_none_or(|o| o.metadata.action == Some(Action::Delete))
            .then(|| data.objects().find(|o| o.metadata.action != Some(Action::Delete)).map(|o| o.id()))
            .flatten();
        self.basic = Default::default();
        self.stops = None;
        self.session_saved = false;
        self.key.clear();
        self.value.clear();
        self.remove = false;
        self.resolve = false;
        self.proposed = None;
        self.relation.loaded = None;
        self.message.clear();
        if let Some(next) = next {
            self.focus(next);
        }
    }
}

/// The tab's groups. A control that can't run now is drawn disabled, with the reason in its tooltip.
pub(crate) fn tab(app: &mut RustGisApp, ui: &mut egui::Ui) {
    use interaction::Profile;
    let run = "ui.osmAction";
    let params = |action: &str| json!({"action": action});
    let why = |app: &RustGisApp, action: &str| app.osm_editor.why_not(action);
    group(ui, "Working Copy", |ui| {
        if !app.osm_editor.active() {
            col(ui, |ui| {
                for (icon, label, desc, action) in [
                    ("add_data", "Open OSM file…", "Open an .osm XML file as a separate working copy.", "open"),
                    ("history", "Open OSM session…", "Reopen a saved session with its edit history.", "session"),
                    (
                        "web_data",
                        "Download OSM data…",
                        "Fetch an object or an area from api.openstreetmap.org for local editing.",
                        "download",
                    ),
                ] {
                    let why = why(app, action);
                    small_checked_for(ui, app, icon, label, desc, run, params(action), false, why);
                }
            });
            col(ui, |ui| {
                let why = why(app, "area");
                small_checked_for(
                    ui,
                    app,
                    "zoom_box",
                    "Open area of file…",
                    "Open a part of an .osm or .osm.pbf file of any size: pick the file, then drag a box on a map of where its data is.",
                    run,
                    params("area"),
                    false,
                    why,
                );
            });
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
    group(ui, "Imagery", |ui| {
        ui.menu_button(tl!("Imagery"), |ui| {
            ui.add_enabled_ui(app.osm_editor.editor.is_some() && app.osm_editor.job.is_none(), |ui| {
                if ui.button(tl!("Street imagery…")).clicked() {
                    app.osm_editor.reveal();
                    app.osm_editor.imagery.street.open = true;
                    ui.close();
                }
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
        col(ui, |ui| {
            for (icon, label, desc, action) in [
                ("back", "Undo", "Undo the last change to the working copy.", "undo"),
                ("run", "Redo", "Redo the change you undid.", "redo"),
                ("history", "Changes", "Review the changes since the copy was opened or saved, and restore that copy.", "changes"),
            ] {
                let (why, checked) = (why(app, action), action == "changes" && app.osm_editor.changes_open);
                small_checked_for(ui, app, icon, label, desc, run, params(action), checked, why);
            }
        });
    });
    group(ui, "Save", |ui| {
        col(ui, |ui| {
            for (icon, label, desc, action) in [
                ("save_as", "Save new copy…", "Write the working copy to a new .osm file, checked by reading it back.", "save"),
                ("save", "Save session…", "Includes the working copy, original metadata and edit history.", "saveSession"),
                ("export_layer", "Export changes…", "Includes pending OSM actions and temporary objects, even after saving XML.", "export"),
            ] {
                let why = why(app, action);
                small_checked_for(ui, app, icon, label, desc, run, params(action), false, why);
            }
        });
    });
    group(ui, "OpenStreetMap", |ui| {
        let (why, checked) = (why(app, "changeset"), app.osm_editor.publish.open);
        let desc = "Sign in, write the changeset comment and preview the upload in the panel. Nothing is uploaded from here.";
        big_for(ui, app, "up", "Changeset", desc, run, params("changeset"), checked, why);
    });
}
