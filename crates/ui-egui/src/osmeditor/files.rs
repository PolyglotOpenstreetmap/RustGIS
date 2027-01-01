//! Explicit, user-picked local files only. Loading a session never follows paths in it.
use super::*;
use rustgis_engine::data::osm::spatial::Whereabouts;
use rustgis_osm_editor::edit::MAX_SESSION_BYTES;

pub(super) fn resume(path: &Path, cancel: &AtomicBool) -> Result<Done, String> {
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular OSM session file".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(MAX_SESSION_BYTES as u64 + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    let (editor, id) = Editor::resume(&bytes, cancel).map_err(|e| if cancel.load(Ordering::Relaxed) { "Cancelled".into() } else { e })?;
    Ok(opened(editor, id, OpenSource::Session))
}

/// A whole `.osm` file as a working copy, with nothing selected.
pub(super) fn open(path: &Path, cancel: &AtomicBool) -> Result<Done, String> {
    let editor = read_copy(path, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    filled(editor, "The OSM file contains no objects")
}

/// The file at `path` for both passes of an area read: the one file opened here, from its start
/// each time, so a file put in its place meanwhile is not read as the rest of it; and a file
/// changed where it lies is refused. The second value says whether it is still as it was.
type Passes = (Box<dyn Fn() -> std::io::Result<std::fs::File>>, Box<dyn Fn() -> bool>);
fn passes(path: &Path) -> std::io::Result<Passes> {
    use std::io::Seek;
    fn stamp(file: &std::fs::File) -> Option<(u64, std::time::SystemTime)> {
        let meta = file.metadata().ok()?;
        Some((meta.len(), meta.modified().ok()?))
    }
    let file = std::sync::Arc::new(std::fs::File::open(path)?);
    let first = stamp(&file);
    let same = {
        let file = file.clone();
        move || stamp(&file) == first
    };
    let unchanged = same.clone();
    let open = move || {
        if !same() {
            return Err(std::io::Error::other("The OSM file changed while it was being read. Open the area again."));
        }
        let mut pass = file.try_clone()?;
        pass.rewind()?;
        Ok(pass)
    };
    Ok((Box::new(open), Box::new(unchanged)))
}

/// Whether an area is read out of `path` as OSM PBF, by its name; as OSM XML otherwise.
fn is_pbf(path: &Path) -> bool {
    path.extension().is_some_and(|s| s.eq_ignore_ascii_case("pbf"))
}

/// A box of the file's own under this many square degrees is chosen to begin with: a larger one
/// is left to choose a part of.
const SMALL: f64 = 0.25;
/// The zoom the area's map opens at over the first node of a file that gives no extent.
const NEAR_ZOOM: f64 = 14.;

/// An `.osm` or `.osm.pbf` file a part of is being chosen from, on a map.
pub(super) struct AreaPick {
    path: String,
    pub(super) picker: areapicker::Picker,
    /// Whether the file has said where its data is, or that it doesn't say.
    located: bool,
    /// What is said of the map shown, when it is not the file's extent.
    pub(super) note: &'static str,
}

/// Where the data of an `.osm` or `.osm.pbf` file is, as its start says: no more of it is read.
pub(super) fn locate(path: &Path) -> Result<Done, String> {
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular OSM XML or PBF file".into());
    }
    let file = std::io::BufReader::with_capacity(1 << 16, std::fs::File::open(path).map_err(|e| e.to_string())?);
    let found = if is_pbf(path) { pbf::whereabouts(file) } else { xml::whereabouts(file) };
    found.map(Done::Located).map_err(|e| e.to_string())
}

/// The part of an `.osm` or `.osm.pbf` file of any size inside `bounds` (west, south, east and
/// north in degrees) as a working copy: the file is read as a stream, twice, and only that part
/// is kept.
pub(super) fn open_area(path: &Path, bounds: [f64; 4], cancel: &AtomicBool) -> Result<Done, String> {
    use rustgis_engine::data::osm::spatial::Area;
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular OSM XML or PBF file".into());
    }
    let [west, south, east, north] = bounds;
    let area = Area::from_degrees(bounds).filter(|_| west < east && south < north).ok_or("Choose an area to open")?;
    let (open, unchanged) = passes(path).map_err(|e| e.to_string())?;
    let doc = if is_pbf(path) {
        pbf::read_area(&open, area, cancel)
    } else {
        xml::read_area(|| open().map(|f| std::io::BufReader::with_capacity(1 << 16, f)), area, cancel)
    };
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled".into());
    }
    if doc.is_ok() && !unchanged() {
        return Err("The OSM file changed while it was being read. Open the area again.".into());
    }
    filled(
        Editor::new(doc.map_err(|e| e.to_string())?)?,
        "The file has no OSM objects in the area chosen. Choose another area and try again.",
    )
}

/// The copy with nothing selected, or `empty` when it has no objects.
fn filled(editor: Editor, empty: &str) -> Result<Done, String> {
    first_object(&editor).ok_or(empty)?;
    Ok(opened(editor, None, OpenSource::File))
}

pub(super) fn opened(editor: Editor, id: Option<ObjectId>, source: OpenSource) -> Done {
    let bounds = bounds(&editor);
    Done::Opened(editor, id, bounds, source)
}

/// The extent of the copy's placed nodes with a small margin, which the view is fitted to.
pub(super) fn bounds(editor: &Editor) -> Option<[f64; 4]> {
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
    bounds
}

fn first_object(editor: &Editor) -> Option<ObjectId> {
    editor.document().snapshot.objects().next().map(|o| o.id())
}

pub(super) fn output(editor: &Editor, id: Option<ObjectId>, path: &Path, session: bool, cancel: &AtomicBool) -> Result<Done, String> {
    let ext = if session { "rgosm" } else { "osc" };
    if !path.extension().is_some_and(|s| s.eq_ignore_ascii_case(ext)) {
        return Err(format!("Choose a new .{ext} file"));
    }
    if session {
        let write = |out: &mut std::io::BufWriter<_>| editor.write_session(id, out, cancel).map_err(DataError::Format);
        write_new(path, cancel, write, |file, written| editor.is_session(&written, file, cancel).map_err(DataError::Format))?;
        return Ok(Done::Session);
    }
    // At most 16 MiB, and no reader for it to be read back with.
    let bytes = editor.osm_change_while(cancel)?;
    write_bytes(path, &bytes, cancel)?;
    Ok(Done::Export)
}

impl Panel {
    /// The launcher is where a file that can't be read says why, and offers the other sources.
    /// Only a user gesture chooses a source. The command carries no path.
    fn launch(&mut self, bounds: [f64; 4]) {
        self.visible = true;
        if self.editor.is_none() && !self.busy() {
            *self = Self { visible: true, launcher: Some(bounds), ..self.fresh() };
        }
    }

    /// Opens an `.osm` file as a working copy, past the launcher: `path` is the source of a layer
    /// the user chose to edit, and without one the file is asked for. A file that can't be read
    /// leaves the launcher open with the reason. `false` is a cancelled file dialog.
    pub(crate) fn open_file(&mut self, path: Option<String>, bounds: [f64; 4]) -> bool {
        if self.editor.is_some() || self.busy() {
            self.reveal();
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
        self.queued = Some(Queued::Open(path));
        true
    }

    /// Asks for an `.osm` or `.osm.pbf` file of any size to open a part of. The part is chosen
    /// next, on a map of where the file's data is; until the file says, the map is the main
    /// map's view (`bounds`: west, south, east and north in degrees). `false` is a cancelled
    /// file dialog.
    pub(crate) fn open_area(&mut self, bounds: [f64; 4]) -> bool {
        if self.editor.is_some() || self.busy() {
            self.reveal();
            self.message = "Close the current OSM working copy before opening another file.".into();
            return true;
        }
        let Some(path) = crate::dialogs::pick_open(&["osm", "pbf"], "OpenStreetMap XML or PBF") else { return false };
        let pick = AreaPick { path: path.clone(), picker: areapicker::Picker::new(bounds), located: false, note: "" };
        *self = Self { visible: true, area: Some(pick), queued: Some(Queued::Locate(path)), ..self.fresh() };
        true
    }

    /// The file said where its data is: the area's map shows it, outlined, and a small extent
    /// is the box to begin with.
    pub(super) fn located(&mut self, found: Option<Whereabouts>) {
        let Some(pick) = &mut self.area else { return };
        pick.located = true;
        match found {
            Some(Whereabouts::Extent(extent)) => {
                let extent = extent.degrees();
                pick.picker.outline = Some(extent);
                pick.picker.fit(extent);
                if areapicker::size(extent) < SMALL {
                    pick.picker.set(Some(extent));
                }
            }
            Some(Whereabouts::Near(place)) => {
                pick.picker.centre(place.lon_e7 as f64 / 1e7, place.lat_e7 as f64 / 1e7, NEAR_ZOOM);
                pick.note = "The file gives no extent for its data. The map is centred on its first node.";
            }
            None => pick.note = "The file doesn't say where its data is. The map shows the main map view.",
        }
    }

    /// A file that could not be asked where its data is leaves the launcher open with the reason,
    /// as one that can't be opened does.
    pub(super) fn unlocated(&mut self) {
        if let Some(pick) = self.area.take_if(|pick| !pick.located) {
            self.launcher = Some(pick.picker.main());
        }
    }

    /// The map a part of the file is chosen on, and what opens it.
    pub(super) fn area_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(pick) = &mut self.area else { return };
        ui.add(egui::Label::new(egui::RichText::new(&pick.path).weak()).truncate()).on_hover_text(&pick.path);
        ui.label(if pick.picker.outline.is_some() {
            tl!("Drag a box over the part to open. The dashed outline is the file's extent. Drag with the right button to move the map.")
        } else {
            tl!("Drag a box over the part to open. Drag with the right button to move the map.")
        });
        if !pick.note.is_empty() {
            ui.label(crate::i18n::t(pick.note));
        }
        pick.picker.show(ui, None);
        let area = pick.picker.area();
        let (mut open, mut cancel) = (false, false);
        ui.separator();
        if !self.message.is_empty() {
            ui.label(&self.message);
        }
        ui.horizontal(|ui| {
            open = ui
                .add_enabled(area.is_some(), egui::Button::new(tl!("Open area")))
                .on_disabled_hover_text(tl!("Drag a box on the map first."))
                .clicked();
            cancel = ui.button(tl!("Cancel")).clicked();
        });
        if cancel {
            *self = self.fresh();
        } else if open && let Some(bounds) = area {
            self.start_area(ctx, bounds);
        }
    }

    /// Reads the part of the file inside `bounds` as the working copy.
    fn start_area(&mut self, ctx: &egui::Context, bounds: [f64; 4]) {
        let Some(pick) = &self.area else { return };
        let path = pick.path.clone();
        self.source = format!("{path} · {}", bounds.map(|n| format!("{n:.5}")).join(", "));
        self.origin = path.clone();
        self.message.clear();
        self.start(ctx, false, move |cancel| open_area(Path::new(&path), bounds, cancel));
    }

    pub(super) fn launcher_form(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, bounds: [f64; 4]) {
        ui.label(tl!("Choose a source for your working copy."));
        if ui.button(tl!("Open OSM file…")).on_hover_text(tl!("Open an .osm XML file up to 1 GiB.")).clicked()
            && !self.busy()
            && let Some(path) = crate::dialogs::pick_open(&["osm"], "OpenStreetMap XML")
        {
            self.source = path.clone();
            self.origin = path.clone();
            self.message.clear();
            self.start(ctx, false, move |cancel| open(Path::new(&path), cancel));
        }
        if ui.button(tl!("Open OSM session…")).clicked() {
            self.resume_dialog(bounds);
        }
        if ui.button(tl!("Download OSM data…")).clicked() {
            self.download_dialog(bounds);
        }
    }

    pub(super) fn needs_save(&self) -> bool {
        (self.dirty() && !self.session_saved) || self.upload_unsaved || !self.vertices.is_empty() || self.proposed.is_some()
    }

    /// Asks for a session file and reads it when the panel is next shown. `false` is a cancelled
    /// file dialog.
    pub(crate) fn resume_dialog(&mut self, bounds: [f64; 4]) -> bool {
        if self.editor.is_some() || self.busy() {
            self.message = "Close the current OSM working copy before opening another session.".into();
            self.reveal();
            return true;
        }
        let Some(path) = crate::dialogs::pick_open(&["rgosm"], "RustGIS OSM session") else { return false };
        // Keep the source chooser and map extent available if the session cannot be read.
        self.launch(bounds);
        self.source = path.clone();
        self.origin = path.clone();
        self.queued = Some(Queued::Resume(path));
        true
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
        let id = ObjectId::Node(NodeId(2));
        let mut editor = Editor::new(
            xml::read(
                br#"<osm version="0.6"><node id="1" lat="50" lon="4" version="3"/><node id="2" lat="50" lon="4" version="3"/></osm>"#,
            )
            .map_err(|e| e.to_string())?,
        )?;
        editor.apply([Edit::Tag(id, "name".into(), Some("Test".into()))])?;
        assert!(output(&editor, Some(id), &path, true, &AtomicBool::new(true)).is_err());
        assert!(!path.exists());
        output(&editor, Some(id), &path, true, &cancel)?;
        drop(editor);
        let Done::Opened(mut editor, selected, Some(_), OpenSource::Session) = resume(&path, &cancel)? else {
            return Err("Session lost".into());
        };
        assert_eq!(selected, Some(id));
        // The copy's first object is a selection like another.
        let first = dir.path().join("first.rgosm");
        output(&editor, Some(ObjectId::Node(NodeId(1))), &first, true, &cancel)?;
        assert!(matches!(resume(&first, &cancel)?, Done::Opened(_, Some(ObjectId::Node(NodeId(1))), ..)));
        // Saved with nothing selected, it opens so.
        let none = dir.path().join("none.rgosm");
        output(&editor, None, &none, true, &cancel)?;
        assert!(matches!(resume(&none, &cancel)?, Done::Opened(_, None, Some(_), OpenSource::Session)));
        assert!(output(&editor, Some(id), &path, true, &cancel).is_err());
        output(&editor, Some(id), &osc, false, &cancel)?;
        assert!(output(&editor, Some(id), &osc, false, &cancel).is_err());
        assert!(std::fs::read_to_string(osc).map_err(|e| e.to_string())?.contains("<modify>"));
        assert!(editor.undo());
        assert_eq!(editor.changes().len(), 0);
        Ok(())
    }

    /// A file that gives bounds opens the area's map on them: outlined, and chosen whole when
    /// they are small. One that can't be read leaves the launcher with the reason to show.
    #[test]
    fn the_area_map_opens_on_the_bounds_a_file_gives() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let main = [100., 0., 101., 1.];
        let asked = |name: &str, bounds: &str| -> Result<Panel, String> {
            let path = dir.path().join(name);
            let text =
                format!("<osm version='0.6' generator='JOSM'>{bounds}<node id='1' version='1' lat='50.84812345678' lon='4.35'/></osm>");
            std::fs::write(&path, text).map_err(|e| e.to_string())?;
            crate::dialogs::PICKED.with(|p| p.replace(Some(path.display().to_string())));
            let mut panel = Panel::default();
            assert!(panel.open_area(main) && matches!(panel.queued, Some(Queued::Locate(_))));
            let Done::Located(found) = locate(&path)? else { return Err("Not located".into()) };
            panel.located(found);
            Ok(panel)
        };
        let town = asked("town.osm", "<bounds minlat='50.8' minlon='4.3' maxlat='50.9' maxlon='4.4'/>")?;
        let pick = town.area.as_ref().ok_or("No area map")?;
        assert_eq!((pick.picker.outline, pick.picker.area(), pick.note), (Some([4.3, 50.8, 4.4, 50.9]), Some([4.3, 50.8, 4.4, 50.9]), ""));
        // A country's worth is outlined, and the part of it is left to choose.
        let country = asked("country.osm", "<bounds minlat='49.5' minlon='2.5' maxlat='51.5' maxlon='6.4'/>")?;
        let pick = country.area.as_ref().ok_or("No area map")?;
        assert_eq!((pick.picker.outline, pick.picker.area()), (Some([2.5, 49.5, 6.4, 51.5]), None));
        // No bounds: around the first node, whose longer decimals JOSM wrote.
        let bare = asked("bare.osm", "")?;
        let pick = bare.area.as_ref().ok_or("No area map")?;
        assert!(pick.picker.outline.is_none() && pick.picker.area().is_none() && pick.note.contains("first node"));
        assert!((pick.picker.screen(4.35, 50.8481235) - egui::vec2(210., 150.)).length() < 0.01);
        assert_eq!(pick.picker.main(), main);

        // A cancelled file dialog asks nothing, and a file that is not there is not chosen from.
        let mut panel = Panel::default();
        assert!(!panel.open_area(main) && panel.area.is_none() && !panel.visible);
        crate::dialogs::PICKED.with(|p| p.replace(Some(dir.path().join("missing.osm").display().to_string())));
        assert!(panel.open_area(main) && panel.area.is_some());
        panel.message = locate(&dir.path().join("missing.osm")).err().ok_or("Located a missing file")?;
        panel.unlocated();
        assert!(panel.area.is_none() && panel.launcher == Some(main) && panel.message.contains("Choose a regular OSM"));
        Ok(())
    }

    /// A file named `.pbf`, in any case, is read as OSM PBF; under another name the same bytes
    /// are no OSM XML.
    #[test]
    fn an_area_of_a_pbf_file_is_read_as_pbf() -> Result<(), String> {
        fn varint(mut v: u64, out: &mut Vec<u8>) {
            while v >= 0x80 {
                out.push(v as u8 | 0x80);
                v >>= 7;
            }
            out.push(v as u8);
        }
        fn field(number: u64, bytes: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            varint(number << 3 | 2, &mut out);
            varint(bytes.len() as u64, &mut out);
            out.extend_from_slice(bytes);
            out
        }
        fn blob(kind: &[u8], data: &[u8], out: &mut Vec<u8>) {
            let body = field(1, data);
            let mut header = field(1, kind);
            varint(3 << 3, &mut header);
            varint(body.len() as u64, &mut header);
            out.extend_from_slice(&(header.len() as u32).to_be_bytes());
            out.extend_from_slice(&header);
            out.extend_from_slice(&body);
        }
        // One dense node, 7, at 50° north, 4° east: its id and coordinates as zigzag varints.
        let mut dense = Vec::new();
        for (number, value) in [(1, 7u64), (8, 500_000_000), (9, 40_000_000)] {
            let mut packed = Vec::new();
            varint(value << 1, &mut packed);
            dense.extend(field(number, &packed));
        }
        let block = [field(1, &field(1, b"")), field(2, &field(2, &dense))].concat();
        let mut bytes = Vec::new();
        blob(b"OSMHeader", &field(4, b"DenseNodes"), &mut bytes);
        blob(b"OSMData", &block, &mut bytes);
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let cancel = AtomicBool::new(false);
        let view = [3.9, 49.9, 4.1, 50.1];
        let whereabouts = |path: &Path| match locate(path) {
            Ok(Done::Located(found)) => Ok(found),
            Ok(_) => Err("Not located".to_owned()),
            Err(e) => Err(e),
        };
        for name in ["town.osm.pbf", "TOWN.OSM.PBF"] {
            let path = dir.path().join(name);
            std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
            assert!(is_pbf(&path));
            // The file has no box of its own: its data is around its first node.
            assert_eq!(whereabouts(&path)?, Some(Whereabouts::Near(Position { lon_e7: 40_000_000, lat_e7: 500_000_000 })));
            let Done::Opened(editor, selected, Some(_), OpenSource::File) = open_area(&path, view, &cancel)? else {
                return Err("Not opened".into());
            };
            assert_eq!(
                (selected, first_object(&editor), editor.document().snapshot.objects().len()),
                (None, Some(ObjectId::Node(NodeId(7))), 1)
            );
        }
        assert!(open_area(&dir.path().join("town.osm.pbf"), [10., 10., 11., 11.], &cancel).is_err_and(|e| e.contains("no OSM objects")));
        let other = dir.path().join("town.osm");
        std::fs::write(&other, &bytes).map_err(|e| e.to_string())?;
        assert!(!is_pbf(&other) && open_area(&other, view, &cancel).is_err_and(|e| e.contains("OSM XML")));
        // Read as OSM XML it says nothing of where its data is, and a file that is not there is refused.
        assert_eq!(whereabouts(&other)?, None);
        assert!(whereabouts(&dir.path().join("missing.osm.pbf")).is_err());
        assert!(open_area(&other, [4.1, 49.9, 3.9, 50.1], &cancel).is_err_and(|e| e.contains("Choose an area")));
        Ok(())
    }
}
