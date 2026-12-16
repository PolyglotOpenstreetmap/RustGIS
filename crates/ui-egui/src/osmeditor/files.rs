//! Explicit, user-picked local files only. Loading a session never follows paths in it.
use super::*;
use rustgis_engine::data::osm::edit::MAX_SESSION_BYTES;

fn resume(path: &Path, cancel: &AtomicBool) -> Result<Done, String> {
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular OSM session file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MAX_SESSION_BYTES as u64 + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let (editor, id) = Editor::resume(&bytes)?;
    Ok(opened(editor, id))
}

/// A whole `.osm` file as a working copy, with its first object that is not deleted selected.
pub(super) fn open(path: &Path, cancel: &AtomicBool) -> Result<Done, String> {
    let editor = read_copy(path, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let data = &editor.document().snapshot;
    let id = data
        .objects()
        .find(|o| o.metadata.visible != Some(false) && o.metadata.action != Some(Action::Delete))
        .or_else(|| data.objects().next())
        .ok_or("The OSM file contains no objects")?
        .id();
    Ok(opened(editor, id))
}

pub(super) fn opened(editor: Editor, id: ObjectId) -> Done {
    let data = &editor.document().snapshot;
    let mut bounds: Option<[f64; 4]> = None;
    for o in data.objects() {
        if let Element::Node { id, .. } = o.element
            && let Some(p) = node_position(data, id)
        {
            let (x, y) = (p.lon_e7 as f64 / 1e7, p.lat_e7 as f64 / 1e7);
            let b = bounds.get_or_insert([x, y, x, y]);
            b[0] = b[0].min(x);
            b[1] = b[1].min(y);
            b[2] = b[2].max(x);
            b[3] = b[3].max(y);
        }
    }
    if let Some(b) = &mut bounds {
        b[0] = (b[0] - 0.0003).max(-180.);
        b[1] = (b[1] - 0.0003).max(-90.);
        b[2] = (b[2] + 0.0003).min(180.);
        b[3] = (b[3] + 0.0003).min(90.);
    }
    Done::Opened(editor, id, bounds)
}

fn output(editor: &Editor, id: ObjectId, path: &Path, session: bool, cancel: &AtomicBool) -> Result<Done, String> {
    let ext = if session { "rgosm" } else { "osc" };
    if !path.extension().is_some_and(|s| s.eq_ignore_ascii_case(ext)) {
        return Err(format!("Choose a new .{ext} file"));
    }
    let bytes = if session {
        let bytes = editor.session_bytes(id)?;
        let (other, selected) = Editor::resume(&bytes)?;
        if selected != id || other.document() != editor.document() {
            return Err("Session verification failed".into());
        }
        bytes
    } else {
        editor.osm_change()?
    };
    write_new(path, &bytes, cancel)?;
    Ok(if session { Done::Session } else { Done::Export })
}

impl Panel {
    /// Only a user gesture in the launcher chooses a source. The command carries no path.
    pub(crate) fn launch(&mut self, bounds: [f64; 4]) {
        self.visible = true;
        if self.editor.is_none() && self.job.is_none() {
            *self = Self { visible: true, profile: self.profile, snap: self.snap, launcher: Some(bounds), ..Default::default() };
        }
    }

    /// Opens an `.osm` file as a working copy, past the launcher: `path` is the source of a layer
    /// the user chose to edit, and without one the file is asked for. A file that can't be read
    /// leaves the launcher open with the reason. `false` is a cancelled file dialog.
    pub(crate) fn open_file(&mut self, path: Option<String>, bounds: [f64; 4]) -> bool {
        if self.editor.is_some() || self.job.is_some() {
            self.visible = true;
            // The copy already open is the one asked for: show it, edits and all.
            if !path.as_deref().is_some_and(|p| self.editor.is_some() && same_file(&self.origin, p)) {
                self.message = "Close the current OSM working copy before opening another file.".into();
            }
            return true;
        }
        let Some(path) = path.or_else(|| crate::dialogs::pick_open(&["osm"], "OpenStreetMap XML")) else { return false };
        self.launch(bounds);
        self.source = path.clone();
        self.origin = path.clone();
        self.queued = Some(path);
        true
    }

    pub(super) fn launcher_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, bounds: [f64; 4]) {
        ui.label(tl!("Choose a source for your working copy."));
        if ui.button(tl!("Open OSM file…")).on_hover_text(tl!("Open an .osm XML file up to 1 GiB.")).clicked()
            && let Some(path) = crate::dialogs::pick_open(&["osm"], "OpenStreetMap XML")
        {
            self.source = path.clone();
            self.origin = path.clone();
            self.message.clear();
            self.start(ctx, false, move |cancel| open(Path::new(&path), cancel));
        }
        if ui.button(tl!("Open OSM session…")).clicked() {
            self.resume_dialog(ctx);
        }
        if ui.button(tl!("Download OSM data…")).clicked() {
            self.download_dialog(bounds);
        }
    }

    pub(super) fn needs_save(&self) -> bool {
        (self.dirty() && !self.session_saved) || !self.vertices.is_empty() || self.proposed.is_some()
    }

    pub(crate) fn resume_dialog(&mut self, ctx: &egui::Context) -> bool {
        if self.editor.is_some() || self.job.is_some() {
            self.message = "Close the current OSM working copy before opening another session.".into();
            self.visible = true;
            return true;
        }
        let Some(path) = crate::dialogs::pick_open(&["rgosm"], "RustGIS OSM session") else { return false };
        *self = Self {
            visible: true,
            source: path.clone(),
            origin: path.clone(),
            profile: self.profile,
            snap: self.snap,
            ..Default::default()
        };
        self.start(ctx, false, move |cancel| resume(Path::new(&path), cancel));
        true
    }

    pub(super) fn session_buttons(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(id) = self.id else { return };
        let ready = self.review.is_none() && self.proposed.is_none() && self.vertices.is_empty() && self.job.is_none();
        ui.add_enabled_ui(ready, |ui| {
            ui.horizontal_wrapped(|ui| {
                let session = ui
                    .button(tl!("Save session…"))
                    .on_hover_text(tl!("Includes the working copy, original metadata and edit history."))
                    .clicked();
                let export = ui
                    .button(tl!("Export changes…"))
                    .on_hover_text(tl!("Includes pending OSM actions and temporary objects, even after saving XML."))
                    .clicked();
                if !session && !export {
                    return;
                }
                let path = if session {
                    crate::dialogs::pick_save("editing.rgosm", &["rgosm"], "RustGIS OSM session")
                } else {
                    crate::dialogs::pick_save("changes.osc", &["osc"], "OSMChange XML")
                };
                if let (Some(path), Some(editor)) = (path, self.editor.clone()) {
                    self.start(ctx, true, move |cancel| output(&editor, id, Path::new(&path), session, cancel));
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restart_from_disk_and_export_without_overwrite() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = dir.path().join("recover.rgosm");
        let osc = dir.path().join("review.osc");
        let cancel = AtomicBool::new(false);
        let id = ObjectId::Node(NodeId(1));
        let mut editor =
            Editor::new(xml::read(br#"<osm version="0.6"><node id="1" lat="50" lon="4" version="3"/></osm>"#).map_err(|e| e.to_string())?)?;
        editor.apply([Edit::Tag(id, "name".into(), Some("Test".into()))])?;
        assert!(output(&editor, id, &path, true, &AtomicBool::new(true)).is_err());
        assert!(!path.exists());
        output(&editor, id, &path, true, &cancel)?;
        drop(editor);
        let Done::Opened(mut editor, selected, Some(_)) = resume(&path, &cancel)? else { return Err("Session lost".into()) };
        assert_eq!(selected, id);
        assert!(output(&editor, id, &path, true, &cancel).is_err());
        output(&editor, id, &osc, false, &cancel)?;
        assert!(output(&editor, id, &osc, false, &cancel).is_err());
        assert!(std::fs::read_to_string(osc).map_err(|e| e.to_string())?.contains("<modify>"));
        assert!(editor.undo());
        assert_eq!(editor.changes().len(), 0);
        Ok(())
    }
}
