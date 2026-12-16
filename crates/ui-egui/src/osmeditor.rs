//! Desktop working copy, where the system's file dialogs are (not the browser or a phone). A map attribute can suggest an ID but never grant access to a file.
use rustgis_engine::data::{
    io, open_guard,
    osm::{
        edit::{Edit, Editor},
        model::{Action, Element, Member, NodeId, ObjectId, Position, Snapshot},
        xml,
    },
};
use serde_json::Value;
use std::{
    io::{Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

fn identity(text: &str) -> Result<ObjectId, String> {
    let (kind, n) = text.split_once(' ').ok_or("Expected an OSM type and ID")?;
    let id = n.parse::<i64>().map_err(|_| "Invalid OSM ID")?;
    match kind {
        "node" => Ok(ObjectId::Node(NodeId(id))),
        "way" => Ok(ObjectId::Way(id)),
        "relation" => Ok(ObjectId::Relation(id)),
        _ => Err("Unknown OSM type".into()),
    }
}

fn label(id: ObjectId) -> String {
    match id {
        ObjectId::Node(n) => format!("node {}", n.0),
        ObjectId::Way(w) => format!("way {w}"),
        ObjectId::Relation(r) => format!("relation {r}"),
    }
}

fn load(path: &Path, id: ObjectId) -> Result<Editor, String> {
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular OSM XML file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(xml::MAX_BYTES as u64 + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
    let doc = xml::read(&bytes).map_err(|e| e.to_string())?;
    if doc.snapshot.get(id).is_none() {
        return Err(format!("This file does not contain {}", label(id)));
    }
    Editor::new(doc)
}

fn save(editor: &Editor, path: &Path, cancel: &AtomicBool) -> Result<(), String> {
    if !path.extension().is_some_and(|s| s.eq_ignore_ascii_case("osm")) {
        return Err("Choose a new .osm file".into());
    }
    let bytes = xml::write(editor.document()).map_err(|e| e.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    if &xml::read(&bytes).map_err(|e| e.to_string())? != editor.document() {
        return Err("OSM verification failed".into());
    }
    let (file, ()) = io::stage_streamed_new(path, None, |w| w.write_all(&bytes)).map_err(|e| e.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    file.commit().map_err(|e| e.to_string())
}

enum Done {
    Loaded(Editor),
    Saved,
}
struct Job {
    handle: JoinHandle<Result<Done, String>>,
    cancel: Arc<AtomicBool>,
    /// Writing a copy, which closing the window would cut short; a load only reads.
    saving: bool,
}

/// Whether two layer sources name one file: the same text, or the same file by another spelling.
fn same_file(a: &str, b: &str) -> bool {
    a == b || (!a.is_empty() && !b.is_empty() && std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b)))
}

#[derive(Default)]
pub(super) struct Panel {
    id: Option<ObjectId>,
    /// The file the copy was read from, as the user picked it: shown, never compared.
    source: String,
    /// The source of the layer the copy was opened from, which a later request is compared with.
    origin: String,
    editor: Option<Arc<Editor>>,
    job: Option<Job>,
    key: String,
    value: String,
    remove: bool,
    resolve: bool,
    message: String,
    dirty: bool,
    confirm: bool,
    visible: bool,
    proposed: Option<Position>,
    slot: usize,
    target: String,
    role: String,
    cursor: usize,
    saved: Option<usize>,
}

impl Panel {
    pub(super) fn select(&mut self, p: &Value) -> Result<(), String> {
        let id = identity(p["object"].as_str().unwrap_or_default())?;
        let source = p["source"].as_str().unwrap_or_default();
        self.visible = true;
        if self.job.is_some() {
            return Err("An OSM operation is running".into());
        }
        if self.editor.is_some() && !same_file(&self.origin, source) {
            self.message = "Close the current OSM copy before switching files.".into();
            return Ok(());
        }
        // A small inline snapshot can be used by the headless UI harness without file access.
        if let Some(text) = p["text"].as_str() {
            if self.editor.is_some() || text.len() > 65536 {
                return Err("Inline OSM requires a fresh editor and at most 64 KiB".into());
            }
            let document = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
            self.editor = Some(Arc::new(Editor::new(document)?));
            self.saved = Some(0);
        }
        if self.editor.is_none() || self.source.is_empty() {
            self.source = source.into();
        }
        self.origin = source.into();
        self.focus(id);
        Ok(())
    }

    /// Whether the working copy holds edits that no saved copy has: a request to close the window
    /// waits on it ([`crate::saveprompt::close_requested`]), as quitting would discard them. The
    /// panel then asks to save a new copy or discard the changes; a save being written keeps it too.
    pub(super) fn holds_close(&mut self) -> bool {
        // The save's own result says what follows: saved, or failed with the edits still unsaved.
        if self.job.as_ref().is_some_and(|job| job.saving) {
            self.visible = true;
            return true;
        }
        if !self.dirty {
            return false;
        }
        self.visible = true;
        self.confirm = true;
        self.message = "The OSM working copy has unsaved changes. Save a new copy or discard them, then close again.".into();
        true
    }

    /// Applies one tag edit to the loaded copy, as the form does.
    #[cfg(test)]
    pub(super) fn edit_for_test(&mut self) {
        let (Some(id), Some(editor)) = (self.id, self.editor.as_mut().and_then(Arc::get_mut)) else { return };
        if editor.apply([Edit::Tag(id, "note".into(), Some("edited".into()))]).is_ok_and(|n| n > 0) {
            self.cursor += 1;
            self.dirty = true;
        }
    }

    fn focus(&mut self, id: ObjectId) {
        self.slot = 1;
        self.target.clear();
        self.role.clear();
        self.id = Some(id);
        self.proposed = None;
        self.key.clear();
        self.value.clear();
        self.remove = false;
        self.resolve = false;
        self.confirm = false;
        self.message.clear();
    }

    fn start(&mut self, ctx: &egui::Context, saving: bool, task: impl FnOnce(&AtomicBool) -> Result<Done, String> + Send + 'static) {
        let guard = open_guard::current();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let ctx = ctx.clone();
        match std::thread::Builder::new().name("osm-copy".into()).spawn(move || {
            let result = open_guard::with_guard(guard, || task(&flag));
            ctx.request_repaint();
            result
        }) {
            Ok(handle) => self.job = Some(Job { handle, cancel, saving }),
            Err(e) => self.message = e.to_string(),
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) {
        if !self.visible {
            return;
        }
        if self.job.as_ref().is_some_and(|job| job.handle.is_finished())
            && let Some(job) = self.job.take()
        {
            match job.handle.join() {
                Ok(Ok(Done::Loaded(editor))) if !job.cancel.load(Ordering::Relaxed) => {
                    self.editor = Some(Arc::new(editor));
                    self.saved = Some(0);
                    self.message.clear();
                }
                Ok(Ok(Done::Loaded(_))) => self.message = "Cancelled".into(),
                Ok(Ok(Done::Saved)) => {
                    self.dirty = false;
                    self.saved = Some(self.cursor);
                    self.message = "Copy saved. Open it with Add Data to see the new values.".into();
                }
                Ok(Err(e)) => self.message = e,
                Err(_) => self.message = "OSM operation failed".into(),
            }
        }
        let Some(id) = self.id else { return };
        egui::Window::new(tl!("OSM working copy"))
            .default_pos(egui::pos2(24., 190.))
            .default_size(egui::vec2(390., 520.))
            .resizable(true)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.heading(label(id));
                ui.add(egui::Label::new(egui::RichText::new(&self.source).weak()).truncate()).on_hover_text(&self.source);
                if let Some(job) = &self.job {
                    ui.spinner();
                    ui.label(tl!("Processing OSM copy…"));
                    if ui.button(tl!("Cancel")).clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    return;
                }
                if self.editor.is_none() {
                    ui.label(tl!("Choose the original .osm file to edit a separate copy. The map stays unchanged."));
                    if ui.button(tl!("Choose OSM file…")).clicked()
                        && let Some(path) = crate::dialogs::pick_open(&["osm"], "OpenStreetMap XML")
                    {
                        self.source = path.clone();
                        self.start(ctx, false, move |_| load(Path::new(&path), id).map(Done::Loaded));
                    }
                } else {
                    self.form(ui, id);
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.add_enabled(self.proposed.is_none(), egui::Button::new(tl!("Save new copy…"))).clicked()
                            && let Some(path) = crate::dialogs::pick_save("edited.osm", &["osm"], "OpenStreetMap XML")
                            && let Some(editor) = self.editor.clone()
                        {
                            self.start(ctx, true, move |cancel| save(&editor, Path::new(&path), cancel).map(|_| Done::Saved));
                        }
                        if self.dirty {
                            ui.strong(tl!("Unsaved changes"));
                        }
                    });
                    ui.weak(tl!("Separate from project saves. Save the copy before quitting."));
                }
                if !self.message.is_empty() {
                    ui.label(&self.message);
                }
                if self.job.is_some() {
                    return;
                }
                // Asked only of unsaved edits: a save or an undo back to the saved state answers it.
                self.confirm &= self.dirty;
                if self.confirm {
                    ui.horizontal(|ui| {
                        if ui.button(tl!("Discard changes")).clicked() {
                            *self = Self::default();
                        }
                        if ui.button(tl!("Keep editing")).clicked() {
                            self.confirm = false;
                        }
                    });
                } else if ui.button(tl!("Close")).clicked() {
                    if self.dirty {
                        self.confirm = true;
                    } else {
                        *self = Self::default();
                    }
                }
            });
    }

    fn form(&mut self, ui: &mut egui::Ui, id: ObjectId) {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else { return };
        let data = &editor.document().snapshot;
        let mut next = None;
        let mut edit = None;
        if let Some(o) = data.get(id) {
            ui.separator();
            if let Element::Node { id: node, position: Some(p) } = &o.element {
                ui.strong(tl!("Node position"));
                ui.monospace(format!("{:.7}, {:.7}", p.lat_e7 as f64 / 1e7, p.lon_e7 as f64 / 1e7));
                if let Some(q) = self.proposed {
                    ui.monospace(format!("→ {:.7}, {:.7}", q.lat_e7 as f64 / 1e7, q.lon_e7 as f64 / 1e7));
                    ui.horizontal(|ui| {
                        if ui.button(tl!("Apply move")).clicked() {
                            edit = Some(Edit::Move(*node, q));
                            self.proposed = None;
                        }
                        if ui.button(tl!("Cancel move")).clicked() {
                            self.proposed = None;
                        }
                    });
                } else {
                    ui.weak(tl!("Drag the blue handle to preview a move."));
                    if data.parents(id).nth(256).is_some() {
                        ui.label(tl!("Preview limited to the first 256 parent occurrences."));
                    }
                }
                ui.separator();
            }
            if let Element::Relation { id: relation, members } = &o.element {
                ui.strong(tl!("Relation members"));
                ui.horizontal(|ui| {
                    ui.label(tl!("Position"));
                    ui.add(egui::DragValue::new(&mut self.slot).range(1..=members.len() + 1));
                    ui.label(format!("/ {}", members.len()));
                });
                let at = self.slot.saturating_sub(1);
                if let Some(current) = members.get(at) {
                    let role = current.role.as_deref().map(|s| format!("{s:?}")).unwrap_or_else(|| "—".into());
                    ui.monospace(format!("#{}  {}  {role}", self.slot, label(current.target)));
                    ui.horizontal(|ui| {
                        if ui.add_enabled(at > 0, egui::Button::new(tl!("Move up"))).clicked() {
                            edit = Some(Edit::MoveMember { relation: *relation, from: at, to: at.saturating_sub(1) });
                            self.slot = self.slot.saturating_sub(1);
                        }
                        if ui.add_enabled(at + 1 < members.len(), egui::Button::new(tl!("Move down"))).clicked() {
                            edit = Some(Edit::MoveMember { relation: *relation, from: at, to: at + 1 });
                            self.slot += 1;
                        }
                        if ui.button(tl!("Remove occurrence")).clicked() {
                            edit = Some(Edit::RemoveMember { relation: *relation, at });
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label(tl!("Role"));
                        ui.add(egui::TextEdit::singleline(&mut self.role).desired_width(135.));
                        if ui.button(tl!("Set role")).clicked() {
                            edit = Some(Edit::Role { relation: *relation, at, role: Some(self.role.clone()) });
                        }
                    });
                }
                ui.collapsing(tl!("Insert member here"), |ui| {
                    ui.label(tl!("Enter a loaded object, for example way -2"));
                    ui.text_edit_singleline(&mut self.target);
                    ui.horizontal(|ui| {
                        ui.label(tl!("Role"));
                        ui.text_edit_singleline(&mut self.role);
                    });
                    if ui.button(tl!("Insert member")).clicked() {
                        match identity(self.target.trim()) {
                            Ok(target) if target != id => {
                                edit = Some(Edit::InsertMember {
                                    relation: *relation,
                                    at,
                                    member: Member { target, role: Some(self.role.clone()) },
                                })
                            }
                            Ok(_) => self.message = "Cannot insert a relation into itself".into(),
                            Err(e) => self.message = e,
                        }
                    }
                });
                ui.separator();
            }
            if let Element::Way { id: way, nodes } = &o.element {
                ui.collapsing(tl!("Insert existing node"), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(tl!("Position"));
                        ui.add(egui::DragValue::new(&mut self.slot).range(1..=nodes.len() + 1));
                    });
                    ui.label(tl!("Node ID"));
                    ui.text_edit_singleline(&mut self.target);
                    if ui.button(tl!("Insert node")).clicked() {
                        match self.target.trim().parse::<i64>() {
                            Ok(n) => edit = Some(Edit::InsertNode { way: *way, at: self.slot.saturating_sub(1), node: NodeId(n) }),
                            Err(_) => self.message = "Enter a numeric node ID".into(),
                        }
                    }
                });
            }
            ui.strong(tl!("Tags"));
            egui::ScrollArea::vertical().id_salt("osm-tags").max_height(145.).show(ui, |ui| {
                for (key, value) in o.tags.iter().take(200) {
                    if ui.selectable_label(self.key == *key, format!("{key} = {value}")).clicked() {
                        self.key = key.clone();
                        self.value = value.clone();
                        self.remove = false;
                        self.resolve = false;
                        self.message.clear();
                    }
                }
                if o.tags.len() > 200 {
                    ui.label(tl!("Showing the first 200 tags. Enter another key below."));
                }
            });
            ui.horizontal(|ui| {
                ui.label(tl!("Key"));
                if ui.text_edit_singleline(&mut self.key).changed() {
                    self.resolve = false;
                }
            });
            ui.horizontal(|ui| {
                ui.label(tl!("Value"));
                ui.text_edit_singleline(&mut self.value);
            });
            ui.checkbox(&mut self.remove, tl!("Remove tag"));
            let count = o.tags.iter().filter(|(k, _)| *k == self.key).count();
            if count > 1 {
                ui.checkbox(&mut self.resolve, tl!("Resolve all occurrences of this key"));
            }
            if !self.key.is_empty() {
                let value = (!self.remove).then(|| self.value.clone());
                let old = o.tags.iter().find(|(k, _)| *k == self.key).map(|(_, v)| v.as_str()).unwrap_or("—");
                ui.label(format!("{old}  →  {}", value.as_deref().unwrap_or("—")));
                if ui.add_enabled(count <= 1 || self.resolve, egui::Button::new(tl!("Apply tag"))).clicked() {
                    edit = Some(if count > 1 {
                        Edit::ResolveDuplicates(id, self.key.clone(), value)
                    } else {
                        Edit::Tag(id, self.key.clone(), value)
                    });
                }
            }
            ui.collapsing(tl!("References"), |ui| {
                for p in data.parents(id).take(100) {
                    if ui.link(format!("↑ {}  #{}", label(p.parent), p.position + 1)).clicked() {
                        next = Some(p.parent);
                    }
                }
                match &o.element {
                    Element::Relation { members, .. } => {
                        for (i, m) in members.iter().enumerate().take(100) {
                            if ui.link(format!("#{}  {}  {}", i + 1, label(m.target), m.role.as_deref().unwrap_or(""))).clicked() {
                                next = Some(m.target);
                            }
                        }
                    }
                    Element::Way { nodes, .. } => {
                        for (i, n) in nodes.iter().enumerate().take(100) {
                            if ui.link(format!("#{}  node {}", i + 1, n.0)).clicked() {
                                next = Some(ObjectId::Node(*n));
                            }
                        }
                    }
                    Element::Node { .. } => {}
                }
                ui.weak(tl!("Up to 100 parents and 100 members shown."));
            });
        } else {
            ui.label(tl!("Object missing from this extract."));
        }
        if let Some(edit) = edit {
            match editor.apply([edit]) {
                Ok(0) => self.message = "No change".into(),
                Ok(_) => {
                    if self.saved.is_some_and(|n| n > self.cursor) {
                        self.saved = None;
                    }
                    self.cursor = self.cursor.saturating_add(1);
                    self.dirty = true;
                    self.message = "Applied to working copy".into();
                    self.resolve = false;
                }
                Err(e) => self.message = e,
            }
        }
        ui.horizontal(|ui| {
            let undo = ui.button(tl!("Undo")).clicked();
            let redo = ui.button(tl!("Redo")).clicked();
            if (undo && editor.undo()) || (redo && editor.redo()) {
                self.key.clear();
                self.value.clear();
                self.remove = false;
                self.resolve = false;
                self.cursor = if undo { self.cursor.saturating_sub(1) } else { self.cursor.saturating_add(1) };
                self.dirty = self.saved != Some(self.cursor);
                self.proposed = None;
                self.message.clear();
            }
        });
        if let Some(n) = next {
            if editor.document().snapshot.get(n).is_some() {
                self.focus(n);
            } else {
                self.message = format!("Missing {}", label(n));
            }
        }
    }
}

fn node_position(data: &Snapshot, id: NodeId) -> Option<Position> {
    let obj = data.get(ObjectId::Node(id))?;
    if obj.metadata.action == Some(Action::Delete) || obj.metadata.visible == Some(false) {
        return None;
    }
    let Element::Node { position: Some(p), .. } = obj.element else { return None };
    (p.lon_e7.unsigned_abs() <= 1_800_000_000 && p.lat_e7.unsigned_abs() <= 900_000_000).then_some(p)
}

/// Draw only immediate incident segments. Missing neighbours never cause a bridge.
pub(super) fn handle(app: &mut crate::RustGisApp, ui: &mut egui::Ui, rect: egui::Rect) {
    use crate::mapview::{lonlat_to_screen, screen_to_lonlat};
    use rustgis_engine::geom::Coord;
    let panel = &app.osm_editor;
    if !panel.visible || panel.job.is_some() {
        return;
    }
    let (Some(ObjectId::Node(node)), Some(editor)) = (panel.id, &panel.editor) else { return };
    let data = &editor.document().snapshot;
    let Some(origin) = node_position(data, node) else { return };
    let project = |p: Position| lonlat_to_screen(app, rect, Coord::new(p.lon_e7 as f64 / 1e7, p.lat_e7 as f64 / 1e7));
    let Some(center) = project(panel.proposed.unwrap_or(origin)).filter(|p| rect.contains(*p)) else { return };
    let response = ui.interact(
        egui::Rect::from_center_size(center, egui::vec2(22., 22.)),
        ui.scope_id().with(("osm-node", node)),
        egui::Sense::drag(),
    );
    let painter = ui.painter_at(rect);
    let ink = egui::Color32::from_rgb(0, 104, 197);
    for occurrence in data.parents(ObjectId::Node(node)).take(256) {
        let Some(parent) = data.get(occurrence.parent) else { continue };
        if parent.metadata.action == Some(Action::Delete) || parent.metadata.visible == Some(false) {
            continue;
        }
        let Element::Way { nodes, .. } = &parent.element else { continue };
        let at = occurrence.position;
        for i in [at.checked_sub(1), at.checked_add(1)].into_iter().flatten() {
            if let Some(other) = nodes.get(i).filter(|n| **n != node)
                && let Some(p) = node_position(data, *other).and_then(project)
                && p.distance(center) < rect.width().max(rect.height()) * 2.
            {
                painter.line_segment([center, p], egui::Stroke::new(2.5, ink));
            }
        }
    }
    painter.circle_filled(center, 9., egui::Color32::WHITE);
    painter.circle_stroke(center, 8., egui::Stroke::new(3., ink));
    painter.circle_filled(center, 3., ink);
    if response.dragged()
        && let Some(pointer) = response.interact_pointer_pos().filter(|p| rect.contains(*p))
        && let Some(c) = screen_to_lonlat(app, rect, pointer)
        && (-180.0..=180.).contains(&c.x)
        && (-90.0..=90.).contains(&c.y)
    {
        app.osm_editor.proposed = Some(Position { lon_e7: (c.x * 1e7).round() as i64, lat_e7: (c.y * 1e7).round() as i64 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_verify_save_and_refuse_overwrite() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = dir.path().join("edited.osm");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/src/osm/walk.osm");
        let way = ObjectId::Way(-2);
        let mut editor = load(&source, way)?;
        editor.apply([Edit::Tag(way, "name".into(), Some("Updated & checked".into()))])?;
        assert!(save(&editor, &path, &AtomicBool::new(true)).is_err());
        assert!(!path.exists());
        let cancel = AtomicBool::new(false);
        save(&editor, &path, &cancel)?;
        let saved = load(&path, way)?;
        assert_eq!(saved.document(), editor.document());
        assert!(editor.undo());
        assert!(save(&editor, &path, &cancel).is_err());
        assert_eq!(load(&path, way)?.document(), saved.document());
        assert_eq!(load(&source, way)?.document(), editor.document());
        Ok(())
    }

    #[test]
    fn a_request_from_the_same_file_is_taken_by_another_spelling() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let file = dir.path().join("a.osm");
        std::fs::write(&file, "<osm version='0.6'/>").map_err(|e| e.to_string())?;
        let (plain, dotted) = (file.display().to_string(), dir.path().join(".").join("a.osm").display().to_string());
        assert!(same_file(&plain, &dotted) && same_file("", ""));
        assert!(!same_file(&plain, &dir.path().join("b.osm").display().to_string()) && !same_file(&plain, ""));
        // A copy read from a picked file keeps the layer it was opened from.
        let text = "<osm version='0.6'><node id='1' lat='1' lon='2'/><node id='2' lat='1' lon='2'/></osm>";
        let mut panel = Panel::default();
        panel.select(&serde_json::json!({"object": "node 1", "source": plain, "text": text}))?;
        panel.source = "/picked/elsewhere.osm".into();
        panel.select(&serde_json::json!({"object": "node 2", "source": dotted}))?;
        assert_eq!((panel.id, panel.message.as_str()), (Some(ObjectId::Node(NodeId(2))), ""));
        panel.select(&serde_json::json!({"object": "node 1", "source": "/other/file.osm"}))?;
        assert_eq!(panel.id, Some(ObjectId::Node(NodeId(2))));
        assert!(panel.message.contains("Close the current OSM copy"));
        // Closing waits on a save being written and on unsaved edits, not on an unchanged copy.
        assert!(!panel.holds_close());
        panel.edit_for_test();
        assert!(panel.holds_close() && panel.confirm);
        Ok(())
    }
}
