//! Desktop working copy, where the system's file dialogs are (not the browser or a phone). A map
//! attribute can suggest an ID but never grant access to a file: a copy is read from a file the user
//! picked, or from the source of a layer the user chose to edit ([`Panel::open_file`]).
use rustgis_engine::data::{
    io, open_guard,
    osm::{
        model::{Action, Element, Member, NodeId, ObjectId, Position, Snapshot},
        pbf, xml,
    },
};
use rustgis_osm_editor::edit::{Edit, Editor, Operation, Vertex};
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

/// Reads the file as a stream, so a large extract is never held as text; `cancel` stops the read.
fn read_copy(path: &Path, cancel: &AtomicBool) -> Result<Editor, String> {
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular OSM XML file".into());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let doc = xml::read_from(std::io::BufReader::with_capacity(1 << 16, file), cancel);
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    Editor::new(doc.map_err(|e| e.to_string())?)
}

fn load(path: &Path, id: ObjectId, cancel: &AtomicBool) -> Result<Editor, String> {
    let editor = read_copy(path, cancel)?;
    if editor.document().snapshot.get(id).is_none() {
        return Err(format!("This file does not contain {}", label(id)));
    }
    Ok(editor)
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
    write_new(path, &bytes, cancel)
}

fn write_new(path: &Path, bytes: &[u8], cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let (file, ()) = io::stage_streamed_new(path, None, |w| w.write_all(bytes)).map_err(|e| e.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    file.commit().map_err(|e| e.to_string())
}

enum OpenSource {
    File,
    Session,
    Download,
}

enum Done {
    Style(Result<Option<String>, String>),
    Stops(stops::Report),
    Authorized(rustgis_osm_editor::api::Account),
    Uploaded(rustgis_osm_editor::api::Receipt),
    Incoming(xml::Document),
    Opened(Editor, ObjectId, Option<[f64; 4]>, OpenSource),
    /// Where the data of a file is, for a part of it to be chosen.
    Located(Option<rustgis_engine::data::osm::spatial::Whereabouts>),
    Session,
    Export,
    Catalog(Vec<catalog::Entry>, String),
    Loaded(Editor),
    Saved,
}

/// A file to read or write, asked for by a command, which has no frame to wake when the job ends:
/// the job starts when the panel is next shown.
enum Queued {
    Open(String),
    /// A file to ask where its data is, before a part of it is chosen.
    Locate(String),
    Resume(String),
    Save(String),
    /// A session (`true`) or a change file.
    Output(String, bool),
}

struct Job {
    handle: JoinHandle<Result<Done, String>>,
    cancel: Arc<AtomicBool>,
    /// Writing a copy, which closing the window would cut short; a load only reads.
    saving: bool,
}

/// The `.osm` file a layer was read from by the OSM reader, which a working copy can be made of:
/// its rows name OSM objects, as the Identify popup's Edit OSM copy asks. Not a PBF or Overpass
/// import, nor a file GDAL read.
pub(super) fn layer_file(layer: &rustgis_engine::map::Layer) -> Option<String> {
    let data = &layer.dataset;
    let path = data.source.as_ref()?;
    let osm = Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("osm"));
    (osm && ["osm_object", "parents", "tags"].iter().all(|f| data.field_index(f).is_some())).then(|| path.clone())
}

/// Whether two layer sources name one file: the same text, or the same file by another spelling.
fn same_file(a: &str, b: &str) -> bool {
    a == b || (!a.is_empty() && !b.is_empty() && std::fs::canonicalize(a).is_ok_and(|a| std::fs::canonicalize(b).is_ok_and(|b| a == b)))
}

#[derive(Default)]
pub(super) struct Panel {
    basic: basic::State,
    stops: Option<stops::Report>,
    publish: publish::Publish,
    launcher: Option<[f64; 4]>,
    download: Option<download::Request>,
    /// The file a part of is being chosen from, in place of the launcher.
    area: Option<files::AreaPick>,
    incoming: Option<download::Incoming>,
    imagery: imagery::Background,
    styles: mapcss::Styles,
    inspector_hidden: bool,
    tool: Tool,
    profile: interaction::Profile,
    vertices: Vec<Vertex>,
    operation: Option<Operation>,
    review: Option<(Operation, String)>,
    other: String,
    snap: bool,
    id: Option<ObjectId>,
    /// The file the copy was read from, as the user picked it: shown, never compared.
    source: String,
    /// The source of the layer the copy was opened from, which a later request is compared with.
    origin: String,
    editor: Option<Arc<Editor>>,
    job: Option<Job>,
    queued: Option<Queued>,
    view: view::State,
    key: String,
    value: String,
    remove: bool,
    resolve: bool,
    message: String,
    changes_open: bool,
    session_saved: bool,
    pub(super) extent: Option<[f64; 4]>,
    /// The extent of the copy's placed nodes as its opening found it, off the UI thread: what the
    /// view is fitted to again later, without the copy being gone through for it.
    home: Option<[f64; 4]>,
    confirm: bool,
    visible: bool,
    proposed: Option<Position>,
    slot: usize,
    /// The position picked in a way's geometry tools, apart from `slot` (where a node is inserted,
    /// one past the end included): each keeps its own range.
    vertex: usize,
    target: String,
    role: String,
    relation: relation::Selection,
}

#[derive(Default, PartialEq, Eq)]
enum Tool {
    #[default]
    Select,
    Point,
    Draw,
    Area,
    Extend(bool),
}

impl Panel {
    pub(super) fn imagery_pending(&self) -> bool {
        self.imagery.pending
    }

    /// The panel with no working copy. The interaction settings last for the session, and the
    /// view keeps the map's camera to put back.
    /// Whether work is running or asked for and about to start: nothing else is started, and what
    /// it reads or writes is not replaced or discarded, until its result is in.
    pub(super) fn busy(&self) -> bool {
        self.job.is_some() || self.queued.is_some()
    }

    fn fresh(&mut self) -> Self {
        // Keep the draft and applied rules, but do not open a window over the GIS map.
        self.styles.open = false;
        Self {
            styles: std::mem::take(&mut self.styles),
            profile: self.profile,
            snap: self.snap,
            view: self.view.closed(),
            ..Default::default()
        }
    }

    pub(super) fn select(&mut self, p: &Value) -> Result<(), String> {
        let id = identity(p["object"].as_str().unwrap_or_default())?;
        let source = p["source"].as_str().unwrap_or_default();
        self.reveal();
        if self.busy() {
            return Err("An OSM operation is running".into());
        }
        if self.editor.is_some() && !same_file(&self.origin, source) {
            self.message = "Close the current OSM copy before switching files.".into();
            return Ok(());
        }
        self.launcher = None;
        self.download = None;
        self.area = None;
        // A small inline snapshot can be used by the headless UI harness without file access.
        if let Some(text) = p["text"].as_str() {
            if self.editor.is_some() || text.len() > 65536 {
                return Err("Inline OSM requires a fresh editor and at most 64 KiB".into());
            }
            let document = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
            self.editor = Some(Arc::new(Editor::new(document)?));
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
        // So does a save asked for and not yet started.
        if self.job.as_ref().is_some_and(|job| job.saving) || matches!(self.queued, Some(Queued::Save(_) | Queued::Output(..))) {
            self.reveal();
            return true;
        }
        if !self.needs_save() {
            return false;
        }
        self.reveal();
        self.confirm = true;
        self.message.clear();
        true
    }

    /// Applies one tag edit to the loaded copy, as the form does.
    #[cfg(test)]
    pub(super) fn edit_for_test(&mut self) {
        let (Some(id), Some(editor)) = (self.id, self.editor.as_mut().and_then(Arc::get_mut)) else { return };
        let _ = editor.apply([Edit::Tag(id, "note".into(), Some("edited".into()))]);
    }

    fn focus(&mut self, id: ObjectId) {
        self.inspector_hidden = false;
        self.basic = Default::default();
        self.stops = None;
        self.tool = Tool::Select;
        self.review = None;
        self.vertices.clear();
        self.other.clear();
        self.slot = 1;
        self.vertex = 1;
        self.target.clear();
        self.role.clear();
        self.relation = relation::Selection::default();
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
        if !self.open() && self.styles.open {
            self.style_window(ctx);
        }
        if !self.visible && self.job.is_none() {
            return;
        }
        match self.queued.take() {
            Some(Queued::Open(path)) => self.start(ctx, false, move |cancel| files::open(Path::new(&path), cancel)),
            Some(Queued::Locate(path)) => self.start(ctx, false, move |_| files::locate(Path::new(&path))),
            Some(Queued::Resume(path)) => self.start(ctx, false, move |cancel| files::resume(Path::new(&path), cancel)),
            Some(Queued::Save(path)) => {
                if let Some(editor) = self.editor.clone() {
                    self.start(ctx, true, move |cancel| save(&editor, Path::new(&path), cancel).map(|_| Done::Saved));
                }
            }
            Some(Queued::Output(path, session)) => {
                if let (Some(id), Some(editor)) = (self.id, self.editor.clone()) {
                    self.start(ctx, true, move |cancel| files::output(&editor, id, Path::new(&path), session, cancel));
                }
            }
            None => {}
        }
        if self.job.as_ref().is_some_and(|job| job.handle.is_finished())
            && let Some(job) = self.job.take()
        {
            self.publish.uploading = false;
            match job.handle.join() {
                Ok(Ok(Done::Style(result))) => {
                    if !job.cancel.load(Ordering::Relaxed) || job.saving {
                        self.styles.finish(result);
                    }
                }
                Ok(Ok(Done::Stops(report))) => {
                    if !job.cancel.load(Ordering::Relaxed) {
                        self.stops = Some(report);
                    }
                }
                Ok(Ok(Done::Authorized(account))) => {
                    if !job.cancel.load(Ordering::Relaxed) {
                        self.publish.signed_in(account);
                        self.message = "Signed in for one upload.".into();
                    }
                }
                Ok(Ok(Done::Uploaded(receipt))) => self.uploaded(receipt),
                Ok(Ok(Done::Incoming(doc))) => {
                    if !job.cancel.load(Ordering::Relaxed) {
                        self.review_download(doc);
                    }
                }
                Ok(Ok(Done::Catalog(rows, status))) if !job.cancel.load(Ordering::Relaxed) => {
                    self.message = crate::i18n::fmt("{n} compatible imagery entries loaded.", &[("n", &rows.len().to_string())]);
                    self.imagery.picker.install(rows, status);
                }
                Ok(Ok(Done::Catalog(..))) => self.message = tl!("Cancelled").into(),
                Ok(Ok(Done::Loaded(editor))) if !job.cancel.load(Ordering::Relaxed) => {
                    self.editor = Some(Arc::new(editor));
                    self.message.clear();
                    self.reveal();
                }
                Ok(Ok(Done::Loaded(_))) => self.message = "Cancelled".into(),
                Ok(Ok(Done::Opened(editor, id, extent, source))) if !job.cancel.load(Ordering::Relaxed) => {
                    self.editor = Some(Arc::new(editor));
                    self.focus(id);
                    self.extent = extent;
                    self.home = extent;
                    self.reveal();
                    self.launcher = None;
                    self.area = None;
                    self.download = None;
                    match source {
                        OpenSource::File => {
                            self.message = tl!("Editing a separate copy. Save a new file to keep your changes.").into();
                            let rounded = self.editor.as_ref().map_or(0, |e| e.document().rounded());
                            if rounded > 0 {
                                self.message += &format!(
                                    " {rounded} coordinates had more than seven decimal places and were rounded to the seven OSM stores."
                                );
                            }
                        }
                        OpenSource::Download => {
                            self.message = "Downloaded from OpenStreetMap. Parent relations and nested members may be missing.".into();
                        }
                        OpenSource::Session => {
                            self.session_saved = true;
                            self.message = "Session reopened. XML checkpoint and edit history restored.".into();
                        }
                    }
                }
                // Cancelled: the map the area was chosen on is still there to choose another.
                Ok(Ok(Done::Opened(..))) if self.area.is_some() => self.message = tl!("Cancelled").into(),
                Ok(Ok(Done::Opened(..))) => self.visible = false,
                Ok(Ok(Done::Located(found))) if !job.cancel.load(Ordering::Relaxed) => self.located(found),
                Ok(Ok(Done::Located(_))) => *self = self.fresh(),
                Ok(Ok(Done::Session)) => {
                    self.session_saved = true;
                    self.message = "Session saved. The XML checkpoint is unchanged.".into();
                }
                Ok(Ok(Done::Export)) => self.message = "Local change file written. No upload was made.".into(),
                Ok(Ok(Done::Saved)) => {
                    if let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) {
                        editor.mark_saved();
                    }
                    self.message = "Copy saved. Open it with Add Data to see the new values.".into();
                }
                // A job's own error is worded off the UI thread, where no language is set.
                Ok(Err(e)) => {
                    self.message = crate::i18n::t(&e).to_owned();
                    self.unlocated();
                }
                Err(_) => self.message = "OSM operation failed".into(),
            }
        }
        // The active copy has a dock. Only setup and file prompts need standalone windows.
        if !self.visible || self.editor.is_some() {
            return;
        }
        let Some(id) = self.id else {
            let title = if self.launcher.is_some() {
                tl!("OSM Editor")
            } else if self.download.is_some() {
                tl!("Download OSM data")
            } else if self.area.is_some() {
                tl!("Open area of file")
            } else {
                tl!("Open OSM session")
            };
            // Wide enough for the map an area is chosen on.
            let width = if self.download.is_some() || self.area.is_some() { 436. } else { 340. };
            egui::Window::new(title).pivot(egui::Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).default_width(width).show(
                ctx,
                |ui| {
                    if let Some(job) = &self.job {
                        ui.spinner();
                        if ui.button(tl!("Cancel")).clicked() {
                            job.cancel.store(true, Ordering::Relaxed);
                        }
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    } else if self.area.is_some() {
                        // The form has its own Cancel, and says what went wrong beside it.
                        self.area_form(ui, ctx);
                    } else {
                        if let Some(bounds) = self.launcher {
                            self.launcher_form(ui, ctx, bounds);
                        } else {
                            self.download_form(ui, ctx);
                        }
                        if !self.message.is_empty() {
                            ui.label(&self.message);
                        }
                        ui.separator();
                        if ui.button(tl!("Close")).clicked() {
                            self.visible = false;
                        }
                    }
                },
            );
            return;
        };
        // Below the view tabs, which the copy's own tab is among.
        egui::Window::new(tl!("OSM object"))
            .default_pos(egui::pos2(24., 216.))
            .default_size(egui::vec2(390., 520.))
            .resizable(true)
            .vscroll(true)
            .show(ctx, |ui| {
                self.inspector(ui, ctx, id);
            });
    }

    fn inspector(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: ObjectId) {
        ui.heading(label(id));
        ui.add(egui::Label::new(egui::RichText::new(&self.source).weak()).truncate()).on_hover_text(&self.source);
        if let Some(job) = &self.job {
            ui.spinner();
            if self.publish.uploading {
                ui.label(tl!("Uploading changeset. Wait for the server response."));
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            ui.label(tl!("Processing OSM copy…"));
            if ui.button(tl!("Cancel")).clicked() {
                job.cancel.store(true, Ordering::Relaxed);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        // Asked only of unsaved edits: a save or an undo back to the saved state answers it.
        self.confirm &= self.needs_save();
        if self.confirm {
            ui.scroll_to_rect(ui.min_rect(), Some(egui::Align::Min));
            ui.label(tl!("The working copy has unsaved changes."));
            ui.horizontal(|ui| {
                if ui.button(tl!("Discard changes")).clicked() {
                    *self = self.fresh();
                }
                if ui.button(tl!("Keep editing")).clicked() {
                    self.confirm = false;
                }
            });
            if !self.visible {
                return;
            }
        }
        if self.editor.is_none() {
            ui.label(tl!("Choose the original .osm file to edit a separate copy. It opens in a view tab of its own beside the map."));
            if ui.button(tl!("Choose OSM file…")).clicked()
                && let Some(path) = crate::dialogs::pick_open(&["osm"], "OpenStreetMap XML")
            {
                self.source = path.clone();
                self.start(ctx, false, move |cancel| load(Path::new(&path), id, cancel).map(Done::Loaded));
            }
        } else {
            if self.publish.reviewing() {
                self.preview_form(ui, ctx);
                return;
            }
            if self.incoming.is_some() {
                self.merge_form(ui);
                return;
            }
            if self.stop_inspector(ui, ctx, id) {
                return;
            }
            if self.basic_controls(ui, id) {
                return;
            }
            self.form(ui, id);
            ui.separator();
            self.update_buttons(ui, ctx, id);
            self.publish_controls(ui, ctx);
            ui.weak(tl!("Save, session and export are on the OSM tab, separate from project saves. Export does not save the session."));
        }
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        // A copy that is open closes from the OSM tab or its view tab; before a file was
        // chosen there is neither.
        if self.editor.is_none() && !self.busy() && ui.button(tl!("Close")).clicked() {
            *self = self.fresh();
        }
    }

    fn form(&mut self, ui: &mut egui::Ui, id: ObjectId) {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else { return };
        let data = &editor.document().snapshot;
        if let Some((op, description)) = &mut self.review {
            ui.label(description.as_str());
            let mut ready = true;
            if let Operation::Merge { source, keep } = *op {
                *op = Operation::ResolveMerge { source, keep, choices: Default::default() };
            }
            if let Operation::ResolveMerge { source, keep, choices } = op {
                ui.weak(tl!("Only loaded references can be checked."));
                if let (Some(from), Some(to)) = (data.get(ObjectId::Node(*source)), data.get(ObjectId::Node(*keep))) {
                    for (key, value) in &from.tags {
                        if let Some((_, retained)) = to.tags.iter().find(|(k, v)| k == key && v != value) {
                            ui.label(format!("{} · {key}", tl!("Choose a value")));
                            for (id, option) in [(*keep, retained), (*source, value)] {
                                if ui.selectable_label(choices.get(key) == Some(option), format!("{} · {option}", id.0)).clicked() {
                                    choices.insert(key.clone(), option.clone());
                                }
                            }
                            ready &= choices.get(key).is_some_and(|v| v == retained || v == value);
                        }
                    }
                } else {
                    ready = false;
                    ui.label(tl!("Missing merge node"));
                }
            }
            match op {
                Operation::Reverse(way) => basic::way_review(ui, data, *way, None),
                Operation::Join { way, other } => basic::way_review(ui, data, *way, Some(*other)),
                _ => {}
            }
            if let Operation::RouteSplit { visits, .. } | Operation::Cuts { visits, .. } = op {
                ui.label(crate::i18n::fmt(
                    "{n} loaded visits · the first part in way order keeps the ID",
                    &[("n", &visits.len().to_string())],
                ));
                egui::ScrollArea::vertical().id_salt("split-visits").max_height(190.).show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    visits.len(),
                    |ui, range| {
                        for i in range {
                            let Some(v) = visits.get_mut(i) else { continue };
                            ui.horizontal(|ui| {
                                ui.label(format!("{} #{}", v.relation, v.index + 1));
                                if matches!(v.role.as_deref(), Some("forward" | "backward")) {
                                    ui.label(if v.backward == Some(true) {
                                        tl!("backward · reverse order")
                                    } else {
                                        tl!("forward · original order")
                                    });
                                } else {
                                    ui.selectable_value(&mut v.backward, Some(false), tl!("Forward"));
                                    ui.selectable_value(&mut v.backward, Some(true), tl!("Backward"));
                                    ui.add(egui::Label::new(format!("{:?}", v.role.as_deref().unwrap_or(""))).truncate());
                                }
                            });
                        }
                    },
                );
                ready = visits.iter().all(|v| v.backward.is_some());
                if !ready {
                    ui.label(tl!("Choose the traversal order for each undecided visit."));
                }
            }
            let mut accept = false;
            let mut cancel = false;
            ui.horizontal(|ui| {
                accept = ui.add_enabled(ready, egui::Button::new(tl!("Apply geometry"))).clicked();
                cancel = ui.button(tl!("Cancel")).clicked();
            });
            if cancel {
                self.review = None;
            }
            if !accept {
                return;
            }
            self.operation = self.review.take().map(|(op, _)| op);
        }
        let mut next = None;
        let mut edit = None;
        let mut bulk = None;
        interaction::draft(ui, id, self.profile, &mut self.tool, &mut self.vertices, &mut self.operation);
        if matches!(self.tool, Tool::Area | Tool::Draw | Tool::Extend(_)) && self.operation.is_none() {
            return;
        }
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
                    ui.collapsing(tl!("Merge into another node"), |ui| {
                        ui.label(tl!("Keep target position and redirect all loaded references."));
                        ui.text_edit_singleline(&mut self.other);
                        if ui.button(tl!("Merge into node ID")).clicked() {
                            match self.other.trim().parse() {
                                Ok(n) => self.review = Some((Operation::Merge { source: *node, keep: NodeId(n) },crate::i18n::fmt("Redirect {count} loaded references to node {keep} and retire node {node}. Unloaded references cannot be checked.", &[("count", &data.parents(id).count().to_string()), ("keep", &n.to_string()), ("node", &node.0.to_string())]))),
                                Err(_) => self.message = tl!("Enter a numeric target node ID").into(),
                            }
                        }
                    });
                }
                ui.separator();
            }
            if let Element::Relation { id: relation, members } = &o.element {
                let before = self.slot;
                self.relation.list(ui, data, *relation, members, &mut self.slot);
                if before != self.slot || self.relation.loaded != Some(self.slot) {
                    self.role = members.get(self.slot.saturating_sub(1)).and_then(|m| m.role.clone()).unwrap_or_default();
                    self.relation.loaded = Some(self.slot);
                }
                let at = self.slot.saturating_sub(1);
                if let Some(current) = members.get(at) {
                    let role = current.role.as_deref().map(|s| format!("{s:?}")).unwrap_or_else(|| "—".into());
                    ui.horizontal(|ui| {
                        ui.label(format!("#{}  {}  {role}", self.slot, label(current.target)));
                        if ui.button(tl!("Open member")).clicked() {
                            next = Some(current.target);
                        }
                    });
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
                        ui.text_edit_singleline(&mut self.relation.insert_role);
                    });
                    if ui.button(tl!("Insert member")).clicked() {
                        match identity(self.target.trim()) {
                            Ok(target) if target != id => {
                                edit = Some(Edit::InsertMember {
                                    relation: *relation,
                                    at,
                                    member: Member { target, role: Some(self.relation.insert_role.clone()) },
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
                ui.collapsing(tl!("Way geometry"), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(tl!("Node position"));
                        ui.add(egui::DragValue::new(&mut self.vertex).range(1..=nodes.len().max(1)));
                        if let Some(n) = nodes.get(self.vertex.saturating_sub(1)) {
                            ui.monospace(format!("node {}", n.0));
                        }
                    });
                    let at = self.vertex.saturating_sub(1);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tl!("Split here")).clicked() {
                            match editor.split_preview(*way, at) {
                                Ok(visits) => {
                                    self.review = Some((
                                        Operation::RouteSplit { way: *way, at, visits },
                                        crate::i18n::fmt(
                                            "Split way {way} at position {at}. Both parts keep the tags. Only loaded relations are checked.",
                                            &[("way", &way.to_string()), ("at", &(at + 1).to_string())],
                                        ),
                                    ))
                                }
                                Err(e) => self.message = e,
                            }
                        }
                        if ui.button(tl!("Disconnect")).clicked() {
                            self.operation = Some(Operation::Disconnect { way: *way, at });
                        }
                        if ui.button(tl!("Reverse")).clicked() {
                            self.review = Some((Operation::Reverse(*way), crate::i18n::fmt("Reverse way {way}?", &[("way", &way.to_string())])));
                        }
                    });
                    ui.label(tl!("Other way ID (retain selected way)"));
                    ui.text_edit_singleline(&mut self.other);
                    if ui.button(tl!("Join ways")).clicked() {
                        match self.other.trim().parse() {
                            Ok(other) => {
                                self.review = Some((
                                    Operation::Join { way: *way, other },
                                    crate::i18n::fmt(
                                        "Join way {other} into way {way} and retire way {other}. Only loaded references can be checked.",
                                        &[("other", &i64::to_string(&other)), ("way", &way.to_string())],
                                    ),
                                ))
                            }
                            Err(_) => self.message = tl!("Enter a numeric way ID").into(),
                        }
                    }
                });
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
                if !self.basic.extra.is_empty() {
                    let selection = std::iter::once(id).chain(self.basic.extra.iter().copied());
                    let mut old_values = std::collections::BTreeMap::new();
                    let mut duplicate = false;
                    for target in selection.clone() {
                        if let Some(obj) = data.get(target) {
                            let mut values = obj.tags.iter().filter(|(k, _)| *k == self.key);
                            *old_values.entry(values.next().map(|(_, v)| v.as_str())).or_insert(0usize) += 1;
                            duplicate |= values.next().is_some();
                        }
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
                            bulk = Some(selection.map(|target| Edit::Tag(target, self.key.clone(), value.clone())).collect::<Vec<_>>());
                        }
                    });
                }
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
        let mut deleted = false;
        let outcome = if let Some(op) = self.operation.take() {
            let delete = matches!(op, Operation::Delete(_));
            Some(editor.geometry(op).map(|id| {
                next = Some(id);
                deleted = delete;
                1
            }))
        } else {
            bulk.map(|edits| editor.apply(edits)).or_else(|| edit.map(|e| editor.apply([e])))
        };
        if let Some(result) = outcome {
            match result {
                Ok(0) => self.message = "No change".into(),
                Ok(_) => {
                    self.session_saved = false;
                    self.relation.loaded = None;
                    self.message = "Applied to working copy".into();
                    self.resolve = false;
                    ui.ctx().request_repaint();
                }
                Err(e) => self.message = e,
            }
        }
        if let Some(n) = next {
            let data = &editor.document().snapshot;
            let focus = if data.get(n).is_some_and(|o| o.metadata.action != Some(Action::Delete)) {
                Some(n)
            } else if !deleted {
                // A reference to an object this copy doesn't hold: the selection stays.
                None
            } else {
                data.objects().find(|o| o.metadata.action != Some(Action::Delete)).map(|o| o.id())
            };
            if let Some(other) = focus {
                self.focus(other);
            } else {
                self.message = crate::i18n::fmt("Missing {object}", &[("object", &label(n))]);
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

mod areapicker;
mod basic;
mod canvas;
mod catalog;
mod changes;
mod commands;
mod download;
mod files;
mod imagery;
mod interaction;
mod mapcss;
mod picker;
mod publish;
mod relation;
mod stops;
mod street;
mod style_paint;
mod toolbar;
mod view;
pub(super) mod workspace;
pub(super) use canvas::{begin_drag, handle};
pub(super) use street::show_street;
pub(super) use toolbar::tab;
pub(super) use view::{fit_pending, follow_view, leave, tab_name, take_fit, with_map_camera};

#[cfg(test)]
mod tests {
    use super::*;

    // Dispatch the click, then pump frames until the UI has consumed the worker result.
    fn settle(h: &mut egui_kittest::Harness<'static, crate::RustGisApp>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.step();
        while h.state().osm_editor.busy() {
            assert!(std::time::Instant::now() < deadline, "OSM file operation did not finish within 60 seconds");
            std::thread::yield_now();
            h.step();
        }
        h.step();
    }

    #[test]
    fn stop_inspector_selects_the_repeated_occurrence() {
        use egui_kittest::kittest::Queryable;
        let mut app = crate::RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let xml = r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><relation id="42">
            <member type="node" ref="1" role="stop"/><member type="node" ref="1" role="stop_exit_only"/>
            <tag k="type" v="route"/><tag k="route" v="bus"/></relation></osm>"#;
        h.state_mut().run("ui.osmTags", serde_json::json!({"object":"relation 42","text":xml})).unwrap();
        settle(&mut h);
        h.get_by_label("Inspect stops").click();
        settle(&mut h);
        h.get_by_label("Stop #2").click();
        settle(&mut h);
        h.get_by_label("Back to members").click();
        settle(&mut h);
        let panel = &h.state().osm_editor;
        assert_eq!(panel.slot, 2);
        assert_eq!(panel.role, "stop_exit_only");
        assert!(panel.stops.is_none());
    }

    /// A link to an object the copy doesn't hold leaves the selection; a deletion moves it on.
    #[test]
    fn a_missing_reference_keeps_the_selection_and_a_deletion_moves_it() {
        use egui_kittest::kittest::Queryable;
        let mut app = crate::RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let xml = r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="51" lon="4"/>
            <relation id="42"><member type="way" ref="9" role=""/></relation></osm>"#;
        h.state_mut().run("ui.osmTags", serde_json::json!({"object":"relation 42","text":xml})).unwrap();
        settle(&mut h);
        h.get_by_label("Open member").click();
        settle(&mut h);
        let panel = &h.state().osm_editor;
        assert_eq!((panel.id, panel.message.as_str()), (Some(ObjectId::Relation(42)), "Missing way 9"));

        let gone = ObjectId::Node(NodeId(1));
        h.state_mut().osm_editor.focus(gone);
        h.state_mut().osm_editor.operation = Some(Operation::Delete(gone));
        settle(&mut h);
        assert_eq!(h.state().osm_editor.id, Some(ObjectId::Node(NodeId(2))));
    }

    #[test]
    fn failed_session_restores_chooser_and_allows_retry() {
        use egui_kittest::kittest::Queryable;
        let mut app = crate::RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 800.0)).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("retry.rgosm");
        let bounds = [4.0, 50.0, 5.0, 51.0];
        let pick = || crate::dialogs::PICKED.with(|p| p.replace(Some(path.display().to_string())));
        std::fs::write(&path, b"broken").unwrap();
        pick();
        assert!(h.state_mut().osm_editor.resume_dialog(bounds));
        settle(&mut h);
        let panel = &h.state().osm_editor;
        assert_eq!(panel.launcher, Some(bounds));
        assert!(panel.editor.is_none() && !panel.message.is_empty());
        assert!(h.query_by_label("Open OSM file…").is_some());
        assert!(h.query_by_label("Download OSM data…").is_some());

        let doc = xml::read(b"<osm version='0.6'><node id='1' lat='50' lon='4'/></osm>").unwrap();
        let id = ObjectId::Node(NodeId(1));
        let mut editor = Editor::new(doc).unwrap();
        editor.apply([Edit::Tag(id, "name".into(), Some("Local edit".into()))]).unwrap();
        std::fs::write(&path, editor.session_bytes(id).unwrap()).unwrap();
        pick();
        h.get_by_label("Open OSM session…").click();
        settle(&mut h);
        let panel = &h.state().osm_editor;
        assert_eq!(panel.id, Some(id));
        assert!(panel.launcher.is_none() && panel.session_saved);
        assert!(panel.dirty() && !panel.needs_save());
    }

    /// The ribbon's Open area of file asks for the file, then shows where its data is on a map of
    /// its own, wherever the main map is. The box dragged there is what opens; one off the data
    /// says so and leaves the map to choose another on.
    #[test]
    fn a_part_of_a_file_is_chosen_on_a_map_and_opened() {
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
        assert!(h.query_by_label("Open area of file…").is_some());
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/src/osm/walk.osm").display().to_string();
        let pick = |path: &str| crate::dialogs::PICKED.with(|p| p.replace(Some(path.to_owned())));

        // The main map is far from the file's data, and stays there.
        h.state_mut().run("map.zoomToExtent", serde_json::json!({"extent": [100.0, 0.0, 101.0, 1.0]})).unwrap();
        h.step();
        let camera = h.state().session.map().camera;
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "area"})).unwrap();
        assert!(h.state().osm_editor.area.is_none(), "a cancelled file dialog asks nothing");
        pick(&source);
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "area"})).unwrap();
        settle(&mut h);
        // The file gives no bounds: the area's map is centred on its first node, West gate.
        assert!(h.query_by_label("Open area of file").is_some() && h.query_by_label_contains("centred on its first node").is_some());
        // The map's place in the window, and West gate's on it: the window is laid out again
        // around what it says.
        let map = |h: &egui_kittest::Harness<'static, crate::RustGisApp>| {
            let rect = h.get_by_label("Area map").rect();
            let chosen = h.state().osm_editor.area.as_ref().expect("an area map");
            (rect, rect.min + chosen.picker.screen(4.3503, 50.8478))
        };
        let (rect, gate) = map(&h);
        let chosen = h.state().osm_editor.area.as_ref().expect("an area map");
        assert!(chosen.picker.area().is_none() && chosen.picker.outline.is_none());
        assert!((gate - rect.center()).length() < 0.5, "{gate:?}");
        assert!(h.get_by_role_and_label(Role::Button, "Open area").accesskit_node().is_disabled());
        // No copy yet: the other sources are still offered, and the copy's own controls are not.
        let panel = &h.state().osm_editor;
        assert!(panel.why_not("open").is_none() && panel.why_not("download").is_none() && panel.why_not("save").is_some());

        // A box off the data: nothing to open, the reason, and the map still there.
        areapicker::tests::drag(&mut h, egui::PointerButton::Primary, rect.min + egui::vec2(30., 40.), rect.min + egui::vec2(120., 110.));
        assert!(h.state().osm_editor.area.as_ref().is_some_and(|chosen| chosen.picker.area().is_some()));
        h.get_by_role_and_label(Role::Button, "Open area").click();
        settle(&mut h);
        assert!(!h.state().osm_editor.open());
        assert!(h.state().osm_editor.message.contains("no OSM objects in the area chosen"), "{}", h.state().osm_editor.message);
        assert!(h.query_by_label("Area map").is_some() && h.query_by_label_contains("no OSM objects in the area chosen").is_some());

        // A box around West gate alone: that node, and the way through it whole, which brings
        // Junction and East gate with it. The spur from Junction to North gate is left out.
        let (_, gate) = map(&h);
        areapicker::tests::drag(&mut h, egui::PointerButton::Primary, gate - egui::vec2(5., 5.), gate + egui::vec2(5., 5.));
        let [west, south, east, north] = h.state().osm_editor.area.as_ref().and_then(|chosen| chosen.picker.area()).expect("a box");
        assert!(west < 4.3503 && 4.3503 < east && east < 4.3514 && south < 50.8478 && 50.8478 < north, "not around West gate alone");
        h.get_by_role_and_label(Role::Button, "Open area").click();
        settle(&mut h);
        assert!(h.state().osm_editor.active(), "{}", h.state().osm_editor.message);
        let panel = &h.state().osm_editor;
        let data = &panel.editor.as_ref().unwrap().document().snapshot;
        assert!(data.get(ObjectId::Node(NodeId(-4))).is_some() && data.get(ObjectId::Way(-2)).is_some());
        assert!(data.get(ObjectId::Node(NodeId(-3))).is_some() && data.get(ObjectId::Node(NodeId(-2))).is_some());
        assert!(data.get(ObjectId::Relation(-1)).is_some());
        assert!(data.get(ObjectId::Node(NodeId(-1))).is_none() && data.get(ObjectId::Way(-1)).is_none());
        assert!(panel.source.contains(" · ") && !panel.needs_save() && panel.area.is_none());
        assert!(panel.message.contains("Editing a separate copy"), "{}", panel.message);
        assert!(h.query_by_label("Area map").is_none());
        // One copy at a time: the sources are off until it is closed.
        assert!(h.state().osm_editor.why_not("area").is_some());

        // Closed, and asked again: Cancel puts the map away and leaves nothing open.
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "close"})).unwrap();
        h.run_steps(3);
        assert_eq!(h.state().session.map().camera, camera, "the main map was never moved");
        pick(&source);
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "area"})).unwrap();
        settle(&mut h);
        assert!(h.query_by_label("Area map").is_some());
        h.get_by_role_and_label(Role::Button, "Cancel").click();
        h.run_steps(3);
        let panel = &h.state().osm_editor;
        assert!(panel.area.is_none() && !panel.visible && !panel.open() && h.query_by_label("Area map").is_none());
    }

    /// A file JOSM saved, with its longer coordinates, opens, and the copy says what was rounded.
    #[test]
    fn a_file_saved_by_josm_opens_with_its_coordinates_rounded() {
        let mut app = crate::RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.step();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("josm.osm");
        std::fs::write(
            &path,
            "<?xml version='1.0' encoding='UTF-8'?>\n<osm version='0.6' generator='JOSM'>\n  <node id='-1' action='modify' visible='true' lat='50.84812345678' lon='4.35012344321' />\n  <node id='7' version='1' visible='true' lat='50.85' lon='4.35' />\n</osm>\n",
        )
        .unwrap();
        crate::dialogs::PICKED.with(|p| p.replace(Some(path.display().to_string())));
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "open"})).unwrap();
        settle(&mut h);
        let panel = &h.state().osm_editor;
        assert!(panel.active(), "{}", panel.message);
        assert!(panel.message.contains("2 coordinates had more than seven decimal places"), "{}", panel.message);
        let data = &panel.editor.as_ref().unwrap().document().snapshot;
        let Some(Element::Node { position: Some(place), .. }) = data.get(ObjectId::Node(NodeId(-1))).map(|o| &o.element) else {
            panic!("no node")
        };
        assert_eq!((place.lat_e7, place.lon_e7), (508_481_235, 43_501_234));
    }

    #[test]
    fn osm_ribbon_opens_file_and_preserves_edits() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut app = crate::RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        app.ui.tab = "Edit".into();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1280.0, 800.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        for _ in 0..3 {
            h.step();
        }
        // The Edit tab's button brings up the OSM tab, where the sources are.
        h.get_by_role_and_label(Role::Button, "OSM Editor").click();
        for _ in 0..4 {
            h.step();
        }
        assert_eq!(h.state().ui.tab, crate::ribbon::OSM_TAB);
        assert!(h.query_by_label("OSM working copy").is_none(), "no view tab without a copy");
        let map = h.state().session.map().name.clone();
        let camera = h.state().session.map().camera;
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/src/osm/walk.osm");
        crate::dialogs::PICKED.with(|p| p.replace(Some(source.display().to_string())));
        h.get_by_role_and_label(Role::Button, "Open OSM file…").click();
        settle(&mut h);
        assert!(h.state().osm_editor.active(), "{}", h.state().osm_editor.message);
        h.state_mut().osm_editor.edit_for_test();
        let id = h.state().osm_editor.id;
        let steps = |h: &mut egui_kittest::Harness<'static, crate::RustGisApp>| {
            for _ in 0..4 {
                h.step();
            }
        };
        steps(&mut h);
        // The editor's controls are on the OSM tab, and the copy has a view tab beside the map's.
        for label in [
            "Area (3)",
            "Select",
            "Point (1)",
            "Line (2)",
            "Snap",
            "Undo",
            "Redo",
            "Changes",
            "Save new copy…",
            "Save session…",
            "Export changes…",
            "Changeset",
            "Close Copy",
        ] {
            assert!(h.query_all_by_role_and_label(Role::Button, label).next().is_some(), "{label} on the OSM tab");
        }
        assert!(h.query_by_label("OSM object").is_some(), "the object's panel goes with the copy's view");
        // Panel visibility is independent of the copy, selection and history.
        h.get_by_role_and_label(Role::Button, "Object inspector").click();
        steps(&mut h);
        assert!(h.query_by_label("OSM object").is_none());
        for button in ["Working copy changes", "Background and offsets", "Street imagery", "MapCSS styles"] {
            h.get_by_role_and_label(Role::Button, button).click();
            steps(&mut h);
            let p = &h.state().osm_editor;
            assert!(match button {
                "Working copy changes" => p.changes_open,
                "Background and offsets" => p.imagery.picker.expand,
                "Street imagery" => p.imagery.street.open,
                _ => p.styles.open,
            });
            h.get_by_role_and_label(Role::Button, button).click();
            steps(&mut h);
        }
        h.get_by_role_and_label(Role::Button, "Object inspector").click();
        steps(&mut h);
        assert!(h.query_by_label("OSM object").is_some());
        assert_eq!(h.state().osm_editor.id, id);
        assert!(h.state().osm_editor.needs_save());
        // Only one working copy is open: the sources wait for it to be closed.
        assert!(h.state().osm_editor.why_not("open").is_some() && h.state().osm_editor.why_not("download").is_some());
        // The map's tab shows the map as it was, and the copy stays open behind its own tab.
        h.get_by_role_and_label(Role::Button, map.as_str()).click();
        steps(&mut h);
        assert!(h.state().osm_editor.open() && !h.state().osm_editor.active());
        assert_eq!(h.state().session.map().camera, camera, "the map keeps its own camera");
        assert!(h.query_by_label("OSM object").is_none());
        h.get_by_role_and_label(Role::Button, "OSM working copy").click();
        steps(&mut h);
        assert!(h.state().osm_editor.active() && h.state().osm_editor.needs_save());
        assert_eq!(h.state().osm_editor.id, id);
        // The profile is switched from the status bar, and changes the tools offered.
        h.get_by_label("OSM · iD").click();
        steps(&mut h);
        h.get_by_label("JOSM").click();
        steps(&mut h);
        assert!(h.query_by_label("Draw (A)").is_some() && h.query_by_label("Point (1)").is_none());
        // Undo takes the edit back, and Redo brings it again. (The title bar has an Undo of its
        // own, the project's, so the tab's is run by its command.)
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "undo"})).unwrap();
        steps(&mut h);
        assert!(!h.state().osm_editor.needs_save());
        h.state_mut().run("ui.osmAction", serde_json::json!({"action": "redo"})).unwrap();
        steps(&mut h);
        assert!(h.state().osm_editor.needs_save());
        assert!(h.state_mut().run("ui.osmAction", serde_json::json!({"action": "noSuchAction"})).is_err());

        // Closing asks first, in the panel, and keeps the copy until answered.
        h.get_by_role_and_label(Role::Button, "Close Copy").click();
        steps(&mut h);
        assert!(h.state().osm_editor.open() && h.query_by_label_contains("unsaved changes").is_some());
        h.get_by_role_and_label(Role::Button, "Discard changes").click();
        steps(&mut h);
        assert!(!h.state().osm_editor.open() && h.query_by_label("OSM working copy").is_none());
        assert_eq!(h.state().session.map().camera, camera, "closing the copy gives the map its camera back");
    }

    #[test]
    fn edit_verify_save_and_refuse_overwrite() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let path = dir.path().join("edited.osm");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/src/osm/walk.osm");
        let way = ObjectId::Way(-2);
        let mut editor = load(&source, way, &AtomicBool::new(false))?;
        editor.apply([Edit::Tag(way, "name".into(), Some("Updated & checked".into()))])?;
        assert!(save(&editor, &path, &AtomicBool::new(true)).is_err());
        assert!(!path.exists());
        assert_eq!(editor.changes().len(), 1);
        let cancel = AtomicBool::new(false);
        save(&editor, &path, &cancel)?;
        editor.mark_saved();
        assert_eq!(editor.changes().len(), 0);
        let saved = load(&path, way, &AtomicBool::new(false))?;
        assert_eq!(saved.document(), editor.document());
        assert!(editor.undo());
        assert!(save(&editor, &path, &cancel).is_err());
        assert_eq!(load(&path, way, &AtomicBool::new(false))?.document(), saved.document());
        assert_eq!(load(&source, way, &AtomicBool::new(false))?.document(), editor.document());
        assert_eq!(editor.restore_saved(), 1);
        assert_eq!(editor.document(), saved.document());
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

    /// A working copy is reached past the launcher: from a layer read from an `.osm` file, with
    /// no second file prompt, and from a file asked for on the start screen.
    #[test]
    fn a_layer_or_a_picked_file_opens_as_a_working_copy() {
        use crate::RustGisApp;
        use egui_kittest::kittest::Queryable;
        let mut app = RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 860.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/src/osm/walk.osm").display().to_string();
        // The sample's own layers were not read from an .osm file.
        let other = h.state().session.map().layers[0].id;
        assert!(h.state_mut().run("ui.osmEdit", serde_json::json!({"layer": other})).is_err());
        assert!(!h.state().osm_editor.visible);

        h.state_mut().run("layer.addData", serde_json::json!({"path": source})).unwrap();
        let layer = h.state().session.map().layers.iter().find(|l| layer_file(l).is_some()).map(|l| l.id).expect("an OSM layer");
        h.state_mut().run("ui.osmEdit", serde_json::json!({"layer": layer})).unwrap();
        settle(&mut h);
        assert!(h.state().osm_editor.active(), "{}", h.state().osm_editor.message);
        assert!(h.query_by_label("OSM · iD").is_some());
        // Asked for again, the copy already open is shown as it is.
        h.state_mut().run("ui.osmEdit", serde_json::json!({"layer": layer})).unwrap();
        assert!(h.state().osm_editor.active() && !h.state().osm_editor.message.contains("Close the current"));

        // From the start screen: the file dialog's answer is the file opened.
        h.state_mut().osm_editor = Panel::default();
        h.state_mut().run("ui.osmEdit", Value::Null).unwrap();
        assert!(!h.state().osm_editor.visible, "a cancelled dialog opens nothing");
        crate::dialogs::PICKED.with(|p| *p.borrow_mut() = Some(source));
        h.state_mut().run("ui.osmEdit", Value::Null).unwrap();
        settle(&mut h);
        assert!(h.state().osm_editor.active() && !h.state().ui.backstage);
        assert!(!h.state().osm_editor.needs_save());
    }
}
