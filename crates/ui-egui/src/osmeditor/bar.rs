//! The toolbar above the map: the mapper's choice of the editor's own actions, in their order.
//! A button is an action of `ui.osmAction`, so it runs and is refused as its menu entry is.
use super::*;
use crate::RustGisApp;
use layout::Which;
use serde_json::json;

/// The preference the buttons are kept under.
pub(crate) const PREF: &str = "osm_toolbar";
const VERSION: u64 = 1;
const MAX_ITEMS: usize = 60;
const SEPARATOR: &str = "|";
const STANDARD: &[&str] = &[
    "save",
    "export",
    "changeset",
    SEPARATOR,
    "undo",
    "redo",
    "changes",
    SEPARATOR,
    "geo.Split",
    "geo.Combine",
    "geo.Reverse",
    "geo.Square",
    "geo.Distribute",
    SEPARATOR,
    "stops",
    "stopPosition",
    "edgeSelection",
    "doubleSplit",
    "splitRoundabout",
];

pub(super) struct Bar {
    pub shown: bool,
    pub editing: bool,
    items: Vec<String>,
    query: String,
    /// The preference is a newer version's: shown as far as it goes, and never written over.
    foreign: bool,
    kept: String,
}

impl Default for Bar {
    fn default() -> Self {
        let mut bar = Self { shown: true, editing: false, items: standard(), query: String::new(), foreign: false, kept: String::new() };
        bar.kept = bar.text();
        bar
    }
}

fn standard() -> Vec<String> {
    STANDARD.iter().map(|s| (*s).to_owned()).collect()
}

/// An action a button can run.
#[derive(Clone)]
pub(super) struct Entry {
    pub id: String,
    icon: &'static str,
    group: &'static str,
    /// In the interface language.
    pub title: String,
    hint: String,
}

pub(super) fn geometry_icon(name: &str) -> &'static str {
    match name {
        "Split" => "split",
        "Combine" => "union",
        "Reverse" => "maneuver_uturn",
        "Merge" => "merge",
        "Delete" => "delete",
        "Square" => "g_rect",
        "Circle" => "g_circle",
        "Straighten" => "g_line",
        "Disconnect" => "erase",
        "Distribute" => "vertices",
        "Reflect" => "symDiff",
        "Move" => "explore",
        "Continue" => "line_tool",
        _ => "",
    }
}

/// Everything a button can be, with the shortcuts of `profile`.
pub(super) fn catalogue(profile: interaction::Profile, ctx: &egui::Context) -> Vec<Entry> {
    let mut all = Vec::new();
    let mut add = |id: String, icon, group, title: &str, hint: String| {
        all.push(Entry { id, icon, group, title: title.trim_end_matches('…').to_owned(), hint });
    };
    for cmd in commands::SAVE.iter().chain(commands::HISTORY) {
        add(cmd.id.into(), cmd.icon, tl!("File and history"), tl!(cmd.label), tl!(cmd.description).into());
    }
    add("changeset".into(), "up", tl!("File and history"), tl!("Changeset"), tl!("Sign in, describe and review an upload.").into());
    for tool in commands::tools(profile) {
        add(tool.action.into(), tool.icon, tl!("Drawing tools"), tl!(tool.title), String::new());
    }
    for cmd in commands::commands(profile) {
        let hint = cmd.shortcut.map(|s| ctx.format_shortcut(&s)).unwrap_or_default();
        add(format!("geo.{}", cmd.name), geometry_icon(cmd.name), tl!("Geometry"), tl!(cmd.name), hint);
    }
    add(
        "stops".into(),
        "directions",
        tl!("Public transport"),
        tl!("Route stops"),
        tl!("Read the stop visits and legs of the selected route.").into(),
    );
    add(
        "stopPosition".into(),
        "stop_position",
        tl!("Public transport"),
        tl!("Add stop position"),
        format!(
            "{}\n{}",
            tl!("Click where a vehicle stops on the road or the track. The road is split there where a route ends."),
            ctx.format_shortcut(&commands::STOP)
        ),
    );
    add(
        "edgeSelection".into(),
        "edge_selection",
        tl!("Public transport"),
        tl!("Edge selection"),
        format!(
            "{}\n{}",
            tl!("Click on a road or a track to select it from fork to fork, or up to a stop position."),
            ctx.format_shortcut(&commands::EDGE)
        ),
    );
    add(
        "doubleSplit".into(),
        "double_split",
        tl!("Geometry"),
        tl!("Double split"),
        tl!("Click two places on a way to split it there, and say what is between them: a bus bay, a bridge or a tunnel.").into(),
    );
    add(
        "splitRoundabout".into(),
        "split_roundabout",
        tl!("Public transport"),
        tl!("Split roundabout"),
        tl!("Splits the selected roundabout where the loaded routes enter and leave it. Each route keeps the parts it drives.").into(),
    );
    add(
        "customizeStop".into(),
        "edit",
        tl!("Public transport"),
        tl!("Customize stop"),
        format!(
            "{}\n{}",
            tl!("Tag the selected stop, and transfer its details to the platform node."),
            ctx.format_shortcut(&commands::CUSTOMIZE)
        ),
    );
    for which in Which::ALL {
        add(format!("panel.{}", which.key()), which.icon(), tl!("Panels"), which.title(), String::new());
    }
    for preset in rustgis_osm_editor::presets::PRESETS {
        let tags = preset.tags.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
        add(format!("preset.{}", preset.name), "", tl!("Presets"), tl!(preset.name), tags);
    }
    all
}

/// Whether `id` names something of this version, whichever profile offers it.
fn known(id: &str) -> bool {
    use interaction::Profile::{Id, Josm};
    id == SEPARATOR
        || matches!(id, "changeset" | "stops" | "stopPosition" | "edgeSelection" | "doubleSplit" | "splitRoundabout" | "customizeStop")
        || commands::SAVE.iter().chain(commands::HISTORY).any(|c| c.id == id)
        || [Josm, Id].into_iter().any(|p| commands::tools(p).any(|t| t.action == id))
        || id.strip_prefix("geo.").is_some_and(|n| commands::commands(Id).iter().any(|c| c.name == n))
        || id.strip_prefix("panel.").is_some_and(|n| Which::from_key(n).is_some())
        || id.strip_prefix("preset.").is_some_and(|n| rustgis_osm_editor::presets::PRESETS.iter().any(|p| p.name == n))
}

impl Bar {
    fn text(&self) -> String {
        json!({"version": VERSION, "shown": self.shown, "buttons": self.items}).to_string()
    }

    pub fn load(&mut self, text: &str) {
        self.foreign = true;
        let Ok(value) = serde_json::from_str::<Value>(text) else { return };
        let Some(rows) = value["buttons"].as_array() else { return };
        self.shown = value["shown"].as_bool().unwrap_or(true);
        self.items = rows.iter().filter_map(Value::as_str).filter(|id| known(id)).take(MAX_ITEMS).map(str::to_owned).collect();
        self.foreign = value["version"].as_u64() != Some(VERSION) || self.items.len() != rows.len();
        self.kept = self.text();
    }

    /// The preference to write, when the buttons changed since it was last read or written.
    pub fn changed(&mut self) -> Option<String> {
        if self.foreign {
            return None;
        }
        let text = self.text();
        (text != self.kept).then(|| {
            self.kept.clone_from(&text);
            text
        })
    }

    fn reset(&mut self) {
        self.items = standard();
        // A preference this version couldn't read may match these once read, and is still replaced.
        if std::mem::take(&mut self.foreign) {
            self.kept.clear();
        }
    }

    /// Puts the button at `from` before the one now at `to`.
    fn reorder(&mut self, from: usize, to: usize) {
        if from < self.items.len() {
            let item = self.items.remove(from);
            let to = if from < to { to - 1 } else { to };
            self.items.insert(to.min(self.items.len()), item);
        }
    }

    fn add(&mut self, id: &str) {
        if self.items.len() < MAX_ITEMS {
            self.items.push(id.to_owned());
        }
    }
}

/// The toolbar and, while it is changed, its editor.
pub(super) fn show(app: &mut RustGisApp, ui: &mut egui::Ui) {
    if app.osm_editor.bar.shown {
        egui::Panel::top("osm_toolbar").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| buttons(app, ui));
        });
    }
    if app.osm_editor.bar.editing {
        let mut open = true;
        // Below the view tabs, and as tall as that leaves room for.
        let at = ui.available_rect_before_wrap().min + egui::vec2(60., 50.);
        let room = ui.ctx().content_rect().max - at;
        egui::Window::new(tl!("Customize OSM toolbar"))
            .open(&mut open)
            .default_pos(at)
            .default_width(520.0_f32.min(room.x - 20.))
            .default_height(420.0_f32.min(room.y - 70.))
            // Also after the main window shrinks.
            .max_height(room.y - 70.)
            .constrain_to(egui::Rect::from_min_max(at, ui.ctx().content_rect().max))
            .show(ui.ctx(), |ui| editor(&mut app.osm_editor, ui));
        app.osm_editor.bar.editing &= open;
    }
}

fn buttons(app: &mut RustGisApp, ui: &mut egui::Ui) {
    let entries = catalogue(app.osm_editor.profile, ui.ctx());
    let mut run = None;
    for id in &app.osm_editor.bar.items {
        if id == SEPARATOR {
            ui.separator();
            continue;
        }
        // A tool the other profile offers has no button in this one, and comes back with it.
        let Some(entry) = entries.iter().find(|e| e.id == *id) else { continue };
        let why = app.osm_editor.why_not(id).map(crate::i18n::t);
        let active = app.osm_editor.shows(id);
        let clicked = if entry.icon.is_empty() {
            let button = ui.add_enabled(why.is_none(), egui::Button::new(&entry.title).selected(active));
            button.on_hover_text(&entry.hint).on_disabled_hover_text(why.unwrap_or_default()).clicked()
        } else {
            let hint = if entry.hint.is_empty() { entry.title.clone() } else { format!("{}\n{}", entry.title, entry.hint) };
            workspace::icon(ui, entry.icon, &entry.title, &hint, active, why)
        };
        if clicked {
            run = Some(id.clone());
        }
    }
    let editing = app.osm_editor.bar.editing;
    let title = tl!("Customize toolbar");
    if workspace::icon(ui, "settings", title, title, editing, None) {
        app.osm_editor.bar.editing = !editing;
    }
    if let Some(id) = run
        && let Err(e) = app.run("ui.osmAction", json!({"action": id}))
    {
        app.osm_editor.message = e.to_string();
    }
}

/// The row being dragged.
struct Dragged(usize);

fn editor(panel: &mut Panel, ui: &mut egui::Ui) {
    let entries = catalogue(panel.profile, ui.ctx());
    let bar = &mut panel.bar;
    if bar.foreign {
        ui.weak(tl!("This toolbar was saved by another version. Changes last until you quit, unless you restore the defaults."));
    }
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut bar.shown, tl!("Show toolbar"));
        if ui.button(tl!("Add separator")).clicked() {
            bar.add(SEPARATOR);
        }
        if ui.button(tl!("Restore defaults")).clicked() {
            bar.reset();
        }
    });
    ui.separator();
    let height = (ui.available_height() - 40.).max(90.);
    ui.columns(2, |columns| {
        let [left, right] = columns else { return };
        left.strong(tl!("On the toolbar"));
        egui::ScrollArea::vertical().id_salt("osm-bar-items").max_height(height).show(left, |ui| rows(bar, &entries, ui));
        right.strong(tl!("Available buttons"));
        right.add(egui::TextEdit::singleline(&mut bar.query).hint_text(tl!("Search")).desired_width(f32::INFINITY));
        let query = bar.query.trim().to_lowercase();
        egui::ScrollArea::vertical().id_salt("osm-bar-all").max_height(height - 28.).auto_shrink([false, true]).show(right, |ui| {
            let mut group = "";
            let mut any = false;
            for entry in &entries {
                if bar.items.contains(&entry.id)
                    || !(entry.title.to_lowercase().contains(&query) || entry.group.to_lowercase().contains(&query))
                {
                    continue;
                }
                if group != entry.group {
                    group = entry.group;
                    ui.weak(group);
                }
                any = true;
                if ui.button(format!("+ {}", entry.title)).on_hover_text(&entry.hint).clicked() {
                    bar.add(&entry.id);
                }
            }
            if !any {
                ui.weak(tl!("No matching button."));
            }
        });
    });
}

fn rows(bar: &mut Bar, entries: &[Entry], ui: &mut egui::Ui) {
    let (mut remove, mut order) = (None, None);
    let count = bar.items.len();
    for (i, id) in bar.items.iter().enumerate() {
        let title = match entries.iter().find(|e| e.id == *id) {
            Some(entry) => entry.title.as_str(),
            None if id == SEPARATOR => tl!("Separator"),
            None => tl!("Not in this profile"),
        };
        let row = ui.horizontal(|ui| {
            use crate::widgets::flat_icon_button;
            if flat_icon_button(ui, "up", tl!("Move up"), tl!("Move up"), i > 0).clicked() {
                order = Some((i, i - 1));
            }
            if flat_icon_button(ui, "down", tl!("Move down"), tl!("Move down"), i + 1 < count).clicked() {
                order = Some((i, i + 2));
            }
            if flat_icon_button(ui, "close", tl!("Remove button"), tl!("Remove button"), true).clicked() {
                remove = Some(i);
            }
            let handle = ui.add(egui::Label::new(title).truncate().sense(egui::Sense::drag())).on_hover_text(tl!("Drag to reorder"));
            handle.dnd_set_drag_payload(Dragged(i));
            handle.on_hover_cursor(egui::CursorIcon::Grab);
        });
        let row = row.response;
        let below = ui.input(|input| input.pointer.hover_pos()).is_some_and(|p| p.y > row.rect.center().y);
        if row.dnd_hover_payload::<Dragged>().is_some() {
            let y = if below { row.rect.bottom() } else { row.rect.top() };
            ui.painter().hline(row.rect.x_range(), y, egui::Stroke::new(2., ui.visuals().selection.stroke.color));
        }
        if let Some(from) = row.dnd_release_payload::<Dragged>() {
            order = Some((from.0, if below { i + 1 } else { i }));
        }
    }
    if let Some(i) = remove {
        bar.items.remove(i);
    } else if let Some((from, to)) = order {
        bar.reorder(from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_button_is_known_and_every_default_offered() {
        let ctx = egui::Context::default();
        for profile in [interaction::Profile::Josm, interaction::Profile::Id] {
            let all = catalogue(profile, &ctx);
            for (i, e) in all.iter().enumerate() {
                assert!(known(&e.id) && !e.title.is_empty(), "{}", e.id);
                assert!(!all[..i].iter().any(|o| o.id == e.id), "{} twice", e.id);
            }
            for id in STANDARD.iter().filter(|id| **id != SEPARATOR) {
                assert!(all.iter().any(|e| e.id == *id), "{id}");
            }
        }
    }

    #[test]
    fn buttons_are_kept_and_a_newer_toolbar_is_not_written_over() -> Result<(), String> {
        let mut bar = Bar::default();
        assert!(bar.changed().is_none());
        bar.reorder(0, 3);
        assert_eq!(bar.items[..3], ["export", "changeset", "save"]);
        bar.reorder(2, 0);
        bar.add("preset.Bus stop");
        let text = bar.changed().ok_or("nothing to save")?;
        let mut read = Bar::default();
        read.load(&text);
        assert!(!read.foreign && read.items == bar.items && read.changed().is_none());

        for newer in [r#"{"version":1,"buttons":["undo","teleport"]}"#, r#"{"version":9,"buttons":["undo"]}"#, "?"] {
            read.load(newer);
            read.add("redo");
            assert!(read.changed().is_none(), "{newer}");
        }
        read.reset();
        assert!(read.changed().is_some());

        // Its buttons are the standard ones: replaced all the same, once.
        read.load(&json!({"version": 9, "shown": true, "buttons": standard()}).to_string());
        assert!(read.changed().is_none());
        read.reset();
        assert!(read.changed().is_some() && read.changed().is_none());
        Ok(())
    }
}
