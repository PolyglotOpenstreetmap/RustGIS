//! The route editor: the members of a public transport route in two columns, each stop beside the way
//! it is at, with the tags above and what is selected on the map next to them. It stays with its
//! route while other objects are selected, so that these can be added to it.
//!
//! The layout and what each button does follow PT Assistant's `StopsBesideWaysTab`, ported by its
//! author; see doc/PT-ORIGIN.md. Each change is made at once, as one undo step.
use super::beside::{badge, stop_hint, way_hint};
use super::relation::Selection;
use super::*;
use crate::i18n::fmt;
use egui::{Align, Color32, Layout, Rect, UiBuilder, pos2, vec2};
use rustgis_engine::data::osm::pt::RouteError;
use rustgis_osm_editor::edit::members;
use rustgis_transit::beside::{self, Added, Beside, Missing, Problem, Put};
use rustgis_transit::check::Fix;
use rustgis_transit::line;
use std::collections::BTreeSet;

/// Roles of stops, for choosing instead of typing.
const ROLES: [&str; 6] = ["platform", "platform_entry_only", "platform_exit_only", "stop", "stop_entry_only", "stop_exit_only"];
/// Narrower than this, as in the dock, the roles are left out and the selection goes below.
const WIDE: f32 = 620.;
const BAR: f32 = 38.;
/// How far from a way of the route a stop it passes may be, in metres.
const REACH: f64 = 20.;

#[derive(Default)]
pub(super) struct State {
    pub(super) route: Option<i64>,
    /// The members the buttons work on.
    pub(super) chosen: Selection,
    /// The members the choice was made among. `None` when it was made after the last edit.
    among: Option<Vec<Member>>,
    slot: usize,
    /// The route as it is laid out, until the next edit.
    found: Option<Beside>,
    /// The role being typed in a cell, and its member.
    draft: Option<(usize, String)>,
    /// Whether that cell was drawn. It isn't once its row is scrolled out of view.
    drawn: bool,
    role: String,
    /// The member to scroll to.
    reveal: Option<usize>,
    /// The member to show in the middle, once it is known how much room there is.
    center: Option<usize>,
    /// Whether it was looked at if the ways end where the stops do.
    ends_checked: bool,
    /// From where and how far the columns are in view.
    view: (f32, f32),
    /// The route this one was made from, to go back to when that is undone.
    pub(super) from: Option<i64>,
    /// What is typed in the tag form here, apart from that for the object selected on the map.
    tags: Tags,
}

/// The parts of the panel the tag form works with.
#[derive(Default)]
struct Tags {
    id: Option<ObjectId>,
    state: tags::State,
    basic: basic::State,
    key: String,
    value: String,
    remove: bool,
    resolve: bool,
}

impl State {
    pub(super) fn edited(&mut self) {
        self.found = None;
    }

    /// After an edit, Undo or Redo: a row that now has another member is no longer chosen or typed in.
    fn follow(&mut self, members: &[Member]) {
        if let Some(before) = self.among.take() {
            let same = |row: usize| before.get(row).zip(members.get(row)).is_some_and(|(a, b)| a.target == b.target);
            self.chosen.rows.retain(|row| same(*row));
            self.draft.take_if(|(row, _)| !same(*row));
        }
        self.among = Some(members.to_vec());
    }

    /// Chooses these of the members as they are now.
    fn choose(&mut self, rows: BTreeSet<usize>) {
        self.among = None;
        self.draft = None;
        self.slot = rows.first().map_or(1, |row| row + 1);
        self.reveal = rows.first().copied();
        self.chosen.rows = rows;
    }

    /// Goes to the first stop if there are ways too many or too few there, else to the last if it is so
    /// there: once, when all members are loaded, and not when something is chosen already.
    fn check_ends(&mut self, found: &Beside) {
        if self.ends_checked || !found.complete {
            return;
        }
        self.ends_checked = true;
        if self.chosen.rows.is_empty() {
            let end = [false, true].into_iter().find(|last| found.end_wrong(*last));
            self.center = end.and_then(|last| found.end_stop(last).first().copied());
        }
    }
}

/// The members of a column, as it shows them.
fn column(found: &Beside, stops: bool) -> Vec<usize> {
    let ways = found.rows.iter().filter(|r| r.first).filter_map(|r| r.way);
    if stops { found.rows.iter().filter_map(|r| r.stop).collect() } else { ways.collect() }
}

/// What a column shows from one member to another. `None` when they aren't in the same one.
fn between(found: &Beside, a: usize, b: usize) -> Option<BTreeSet<usize>> {
    let own = column(found, found.is_stop(a));
    let place = |slot| own.iter().position(|s| *s == slot);
    let (a, b) = (place(a)?, place(b)?);
    own.get(a.min(b)..=a.max(b)).map(|slots| slots.iter().copied().collect())
}

enum Ask {
    Choose(usize, egui::Modifiers),
    Go(usize),
    /// Chooses the first or the last stop, and shows what is around it.
    End(BTreeSet<usize>),
    /// Chooses all stops, or all ways.
    All(bool),
    Shift(bool),
    Remove,
    Sort(Option<usize>),
    SortStops,
    Reverse,
    AddWays,
    Insert(Put),
    /// The role typed for a member that went out of view: what is chosen and shown stays.
    Typed(usize, String),
    Role(BTreeSet<usize>, String),
    /// Selects these members on the map, and shows them there.
    Show(BTreeSet<usize>),
    /// Chooses the members that are selected on the map.
    Find,
    History(bool),
    Line(Tool),
}

/// What is done to the route as a whole, or with the others of its line.
#[derive(Clone, Copy)]
enum Tool {
    Version2,
    Opposite,
    Master,
    Missing,
}

/// The buttons that have a key, the same as in JOSM's relation editor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Up,
    Down,
    Remove,
    Sort,
}

impl Press {
    fn shortcut(self) -> egui::KeyboardShortcut {
        let key = match self {
            Self::Up => egui::Key::ArrowUp,
            Self::Down => egui::Key::ArrowDown,
            Self::Remove => egui::Key::Delete,
            Self::Sort => egui::Key::End,
        };
        egui::KeyboardShortcut::new(egui::Modifiers::ALT, key)
    }
}

/// The columns have the keyboard focus as a whole, so that it stays when rows scroll out of view.
pub(super) fn focus() -> egui::Id {
    egui::Id::unique("osm-route-columns")
}

/// What a row is drawn from.
struct Table<'a> {
    data: &'a Snapshot,
    members: &'a [Member],
    found: &'a Beside,
    chosen: &'a BTreeSet<usize>,
    /// The objects selected on the map.
    picked: BTreeSet<ObjectId>,
    height: f32,
    wide: bool,
}

impl Table<'_> {
    /// The member that `key` goes to from `lead`.
    fn step(&self, key: egui::Key, lead: Option<usize>) -> Option<usize> {
        let rows = &self.found.rows;
        let Some(lead) = lead else { return rows.iter().find_map(|r| r.way.or(r.stop)) };
        let stop = self.found.is_stop(lead);
        let own = column(self.found, stop);
        let place = own.iter().position(|slot| *slot == lead);
        match key {
            egui::Key::ArrowUp => own.get(place?.checked_sub(1)?).copied(),
            egui::Key::ArrowDown => own.get(place? + 1).copied(),
            egui::Key::Home => own.first().copied(),
            egui::Key::End => own.last().copied(),
            egui::Key::ArrowLeft if !stop => None,
            egui::Key::ArrowRight if stop => None,
            _ => {
                // To what is beside it in the other column, or else the nearest there.
                let at = rows.iter().position(|r| if stop { r.stop } else { r.way } == Some(lead))?;
                let other = |r: &beside::Row| if stop { r.way } else { r.stop };
                let after = rows.iter().skip(at).find_map(other);
                after.or_else(|| rows.iter().take(at).rev().find_map(other))
            }
        }
    }
}

/// The keys, while the columns have the focus. Elsewhere they are the map's, where Delete deletes
/// the object itself.
fn keys(ui: &egui::Ui, t: &Table<'_>, state: &mut State) -> (Option<Press>, Option<Ask>) {
    use egui::{Key, Modifiers};
    if !ui.memory(|m| m.has_focus(focus())) {
        return (None, None);
    }
    let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
    ui.memory_mut(|m| m.set_focus_lock_filter(focus(), filter));
    // Those with Alt first: egui takes Alt+↑ for ↑ too.
    let all = [Press::Up, Press::Down, Press::Remove, Press::Sort];
    let press = all.into_iter().find(|p| ui.input_mut(|i| i.consume_shortcut(&p.shortcut())));
    if press.is_some() {
        return (press, None);
    }
    // Where Shift goes on from, and what is chosen in its column as that is shown.
    let from = Some(state.slot.saturating_sub(1)).filter(|slot| t.chosen.contains(slot)).or(t.chosen.first().copied());
    let own = from.map(|from| column(t.found, t.found.is_stop(from))).unwrap_or_default();
    let mut chosen = own.iter().copied().filter(|slot| t.chosen.contains(slot));
    let (first, last) = (chosen.next(), chosen.next_back());
    let last = last.or(first);
    if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A)) {
        return (None, Some(Ask::All(first.is_some_and(|row| t.found.is_stop(row)))));
    }
    let pressed = |key: &Key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, *key));
    if pressed(&Key::Delete) {
        return (Some(Press::Remove), None);
    }
    let Some(key) = [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::Home, Key::End].into_iter().find(pressed) else {
        return (None, None);
    };
    // With Shift the first one chosen stays, and the other end moves.
    let lead = if first != from { first } else { last };
    let Some(row) = t.step(key, lead) else { return (None, None) };
    state.reveal = Some(row);
    let across = matches!(key, Key::ArrowLeft | Key::ArrowRight);
    let shift = !across && ui.input(|i| i.modifiers.shift);
    (None, Some(Ask::Choose(row, if shift { Modifiers::SHIFT } else { Modifiers::NONE })))
}

/// The cells of a row: the role, the name and the line of a way, then the number, the role and the name
/// of a stop.
fn cells(row: Rect, wide: bool) -> [Rect; 6] {
    let (way_role, stop_role) = if wide { (56., 128.) } else { (0., 0.) };
    let (line, number) = (20., 34.);
    let names = (row.width() - way_role - stop_role - line - number).max(80.);
    let mut x = row.left();
    [way_role, names * 0.5, line, number, stop_role, names * 0.5].map(|width| {
        let cell = Rect::from_min_max(pos2(x, row.top()), pos2(x + width, row.bottom()));
        x += width;
        cell
    })
}

/// What a route tool makes of a route, asking whether to carry on.
type Make = fn(&Snapshot, i64, &dyn Fn() -> bool) -> Result<line::Plan, String>;

impl Panel {
    /// Opens the editor on a route. The selection is let go of, for the objects to add to it.
    pub(crate) fn edit_route(&mut self, route: i64) {
        self.choose(None);
        self.route_editor = State { route: Some(route), slot: 1, ..State::default() };
        self.set_open(layout::Which::Route, true);
    }

    /// The route in the route editor while that is open. Its vehicle is that of the map tools, which a
    /// route in an editor that was closed has no say in.
    pub(super) fn edited_route(&self) -> Option<i64> {
        self.route_editor.route.filter(|_| self.is_open(layout::Which::Route))
    }

    pub(super) fn route_panel(&mut self, ui: &mut egui::Ui) {
        let Some(editor) = self.editor.clone() else { return };
        let data = &editor.document().snapshot;
        let mut state = std::mem::take(&mut self.route_editor);
        let edited = state.found.is_none();
        if edited {
            state.found = state.route.and_then(|route| match beside::beside(data, route) {
                Ok(found) => Some(found),
                Err(why) => {
                    if why == RouteError::TooLarge {
                        self.message = crate::i18n::t(beside::refusal(why)).into();
                    }
                    None
                }
            });
        }
        let object = state.route.and_then(|route| Some((route, data.get(ObjectId::Relation(route))?)));
        let (Some((route, object)), Some(found)) = (object, state.found.take()) else {
            // Made here, and that was undone.
            if let Some(from) = state.from.filter(|from| beside::beside(data, *from).is_ok()) {
                self.edit_route(from);
                ui.ctx().request_repaint();
                return;
            }
            // Opened by its button, or the route was deleted.
            state = State::default();
            let own = self.route().map(|route| (route, beside::beside(data, route).err()));
            ui.label(match own {
                Some((_, Some(why @ RouteError::TooLarge))) => crate::i18n::t(beside::refusal(why)),
                _ => tl!("Select a public transport route on the map or in a list, then edit it here."),
            });
            let own = own.and_then(|(route, why)| why.is_none().then_some(route));
            if ui.add_enabled(own.is_some(), egui::Button::new(tl!("Edit this route"))).clicked()
                && let Some(route) = own
            {
                self.edit_route(route);
                return;
            }
            self.route_editor = state;
            return;
        };
        let Element::Relation { members, .. } = &object.element else { return };
        if edited || state.among.is_none() {
            state.follow(members);
        }
        state.chosen.rows.retain(|row| *row < members.len());
        state.check_ends(&found);
        let mut asked = None;
        let place = self.layout.item(layout::Which::Route).map(|i| i.place).unwrap_or_default();

        ui.horizontal(|ui| {
            for (undo, icon, title) in [(true, "undo", tl!("Undo")), (false, "redo", tl!("Redo"))] {
                if crate::widgets::flat_icon_button(ui, icon, title, title, true).clicked() {
                    asked = Some(Ask::History(undo));
                }
            }
            ui.menu_button(tl!("Route tools"), |ui| {
                let version = object.tags.iter().any(|(k, v)| k == "public_transport:version" && v == "2");
                // What isn't loaded can't be seen here, and would be made a second time.
                let loaded = tl!("Only what is loaded is looked at: make sure that it isn't on OpenStreetMap already.");
                for (tool, title, hint, why) in [
                    (
                        Tool::Version2,
                        tl!("Convert to version 2"),
                        tl!("Stops first, then the ways, with the roles of version 2. A route with both directions in one becomes two."),
                        version.then(|| tl!("The route has version 2 already")),
                    ),
                    (
                        Tool::Opposite,
                        tl!("Create the opposite direction"),
                        loaded,
                        (!version).then(|| tl!("Convert the route to version 2 first")),
                    ),
                    (Tool::Master, tl!("Put the line in a route master"), loaded, None),
                    (
                        Tool::Missing,
                        tl!("Add the stops it passes"),
                        tl!("Adds the loaded stops within 20 m of the ways, on the side where one gets on, each at its place."),
                        (!members.iter().any(|m| matches!(m.target, ObjectId::Way(_)))).then(|| tl!("The route has no ways yet")),
                    ),
                ] {
                    let item = ui.add_enabled(why.is_none(), egui::Button::new(title)).on_hover_text(hint);
                    if item.on_disabled_hover_text(why.unwrap_or_default()).clicked() {
                        asked = Some(Ask::Line(tool));
                    }
                }
            });
            status(ui, &found);
            ui.add(egui::Label::new(egui::RichText::new(names::short(data, object.id())).strong()).truncate())
                .on_hover_text(names::detail(data, object.id()));
        });
        let folded = egui::CollapsingHeader::new(fmt("Tags ({n})", &[("n", &object.tags.len().to_string())])).id_salt("route-tags");
        let id = object.id();
        // An edit in the form needs the copy to itself, and takes the layout with it.
        drop(editor);
        self.route_editor.found = Some(Beside::default());
        folded.show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("route-tags").max_height(190.).show(ui, |ui| {
                state.tags.id = Some(id);
                self.swap(&mut state.tags);
                self.tags_panel(ui, id);
                self.swap(&mut state.tags);
            });
        });
        let same = self.route_editor.found.is_some();
        let (Some(editor), true) = (self.editor.clone(), same) else {
            state.edited();
            self.route_editor = state;
            ui.ctx().request_repaint();
            return;
        };
        let data = &editor.document().snapshot;
        let Some(Element::Relation { members, .. }) = data.get(id).map(|o| &o.element) else { return };

        let picked = self.selection();
        let table = Table {
            data,
            members,
            found: &found,
            chosen: &state.chosen.rows.clone(),
            picked: picked.iter().copied().collect(),
            height: ui.spacing().interact_size.y,
            wide: ui.available_width() >= WIDE,
        };
        // The row with the role is below the columns.
        let foot = table.height + 12.;
        let room = match place {
            layout::Place::Float => ui.available_height() - foot,
            layout::Place::Below => ui.clip_rect().bottom() - ui.cursor().top() - foot,
            layout::Place::Dock => 14. * table.height,
        };
        let (body, _) = ui.allocate_exact_size(vec2(ui.available_width(), room.clamp(130., 2000.)), egui::Sense::hover());
        let side = if table.wide { (body.width() * 0.24).clamp(170., 280.) } else { 0. };
        let [mut left, mut middle, mut right, mut select] = [body; 4];
        left.max.x = body.left() + BAR;
        select.min.x = body.right() - side;
        right.max.x = select.min.x - if table.wide { 8. } else { 0. };
        right.min.x = right.max.x - BAR;
        middle = Rect::from_x_y_ranges(left.right() + 2. ..=right.left() - 2., middle.y_range());
        let part = |ui: &mut egui::Ui, rect: Rect, salt: &str| {
            let mut part = ui.new_child(UiBuilder::new().id_salt(salt).max_rect(rect).layout(Layout::top_down(Align::Min)));
            part.shrink_clip_rect(rect);
            part
        };
        let say = |new: Option<Ask>, asked: &mut Option<Ask>| *asked = asked.take().or(new);
        let (press, moved) = keys(ui, &table, &mut state);
        say(moved, &mut asked);
        say(way_buttons(&mut part(ui, left, "way-buttons"), &table, press), &mut asked);
        say(stop_buttons(&mut part(ui, right, "stop-buttons"), &table), &mut asked);
        say(columns(&mut part(ui, middle, "columns"), &table, &mut state), &mut asked);
        if table.wide {
            say(selection(&mut part(ui, select, "selection"), &table, &picked), &mut asked);
        }
        say(role_row(ui, &table, &mut state.role), &mut asked);
        if !table.wide {
            ui.separator();
            say(selection(ui, &table, &picked), &mut asked);
        }

        // Out of view a cell can't say that it was left, so the role typed there is taken now.
        if asked.is_none()
            && !state.drawn
            && let Some((slot, text)) = state.draft.take()
            && members.get(slot).is_some_and(|m| m.role.as_deref().unwrap_or_default() != text)
        {
            asked = Some(Ask::Typed(slot, text));
        }
        state.found = Some(found);
        let members = members.clone();
        self.route_editor = state;
        // An edit needs the copy to itself.
        drop(editor);
        if let Some(asked) = asked {
            // After a button or a member the keys are for the columns, until something else is clicked.
            // Asked again while they have them, egui would take the next arrow for itself.
            if !matches!(asked, Ask::Role(..) | Ask::Typed(..)) && !ui.memory(|m| m.has_focus(focus())) {
                ui.memory_mut(|m| m.request_focus(focus()));
            }
            ui.ctx().request_repaint();
            self.route_asked(ui.ctx(), route, &members, asked);
        }
    }

    /// Lets the tag form work on the route instead of on the selection, and back.
    fn swap(&mut self, tags: &mut Tags) {
        std::mem::swap(&mut self.id, &mut tags.id);
        std::mem::swap(&mut self.tags, &mut tags.state);
        std::mem::swap(&mut self.basic, &mut tags.basic);
        std::mem::swap(&mut self.key, &mut tags.key);
        std::mem::swap(&mut self.value, &mut tags.value);
        std::mem::swap(&mut self.remove, &mut tags.remove);
        std::mem::swap(&mut self.resolve, &mut tags.resolve);
    }

    fn route_asked(&mut self, ctx: &egui::Context, route: i64, members: &[Member], asked: Ask) {
        let Some(editor) = self.editor.clone() else { return };
        let data = &editor.document().snapshot;
        let state = &mut self.route_editor;
        let rows = state.chosen.rows.clone();
        let nothing = tl!("No change");
        // The edits, and what is chosen after them.
        let (edits, then): (Result<Vec<Edit>, String>, _) = match asked {
            Ask::Choose(row, modifiers) => {
                let shown = state.found.as_ref().filter(|_| modifiers.shift && !state.chosen.rows.is_empty());
                match shown.and_then(|found| between(found, state.slot.saturating_sub(1), row)) {
                    Some(rows) => state.chosen.rows = rows,
                    None => state.chosen.choose(row, &mut state.slot, modifiers),
                }
                if modifiers.is_none() {
                    state.role = members.get(row).and_then(|m| m.role.clone()).unwrap_or_default();
                }
                return;
            }
            Ask::Typed(row, role) => {
                drop(editor);
                self.commit(members::set_role(route, &BTreeSet::from([row]), &role));
                return;
            }
            Ask::Go(row) => {
                state.choose(BTreeSet::from([row]));
                return;
            }
            Ask::End(rows) => {
                state.choose(rows);
                state.center = state.reveal.take();
                return;
            }
            Ask::All(stops) => {
                let rows = state.found.as_ref().map(|found| column(found, stops)).unwrap_or_default();
                state.slot = rows.first().map_or(1, |row| row + 1);
                state.chosen.rows = rows.into_iter().collect();
                return;
            }
            Ask::History(undo) => {
                drop(editor);
                self.history(undo);
                return;
            }
            Ask::Line(tool) => {
                let make: Make = match tool {
                    Tool::Missing => {
                        drop(editor);
                        self.find_stops(ctx, route);
                        return;
                    }
                    Tool::Version2 => line::to_version_2,
                    Tool::Opposite => line::opposite,
                    Tool::Master => line::master,
                };
                let open = matches!(tool, Tool::Opposite);
                self.start(ctx, false, move |cancel| {
                    let go = || !cancel.load(Ordering::Relaxed);
                    make(&editor.document().snapshot, route, &go).map(|plan| Done::Line(plan, open))
                });
                return;
            }
            Ask::Find => {
                let picked = self.selection();
                let rows: BTreeSet<usize> =
                    members.iter().enumerate().filter(|(_, m)| picked.contains(&m.target)).map(|(row, _)| row).collect();
                if rows.is_empty() {
                    self.message = tl!("Nothing that is selected on the map is in this route.").into();
                }
                self.route_editor.choose(rows);
                return;
            }
            Ask::Show(rows) => {
                let live = |id: &ObjectId| data.get(*id).is_some_and(|o| o.metadata.action != Some(Action::Delete));
                let targets: Vec<ObjectId> = rows.iter().filter_map(|row| members.get(*row)).map(|m| m.target).filter(live).collect();
                let extent = extent(data, &targets);
                self.choose(None);
                for target in targets {
                    self.pick(target, true, false);
                }
                self.extent = extent.or(self.extent);
                return;
            }
            Ask::AddWays => {
                drop(editor);
                self.find_ways(ctx, route, rows);
                return;
            }
            Ask::Shift(up) => match members::shift(route, &rows, members.len(), up) {
                Some((edits, moved)) => (Ok(edits), moved),
                None => return,
            },
            Ask::Remove => (Ok(members::remove(route, &rows)), BTreeSet::new()),
            Ask::Role(rows, role) => (Ok(members::set_role(route, &rows, &role)), rows),
            Ask::Insert(put) => match beside::insert(data, route, &self.selection(), put, &rows) {
                Some((fix, rows)) => (fix.edits(data), rows),
                None => (Err(tl!("Select ways or stops on the map first.").into()), rows),
            },
            Ask::Sort(below) => {
                let why = tl!("Sorting doesn't close any of the gaps.");
                (edits_of(beside::sort_ways(data, route, below), data, why), BTreeSet::new())
            }
            Ask::SortStops => {
                let why = tl!("The stops are in order, or their order can't be told until the ways are connected.");
                (edits_of(beside::sort_stops(data, route), data, why), BTreeSet::new())
            }
            Ask::Reverse => {
                let edits = edits_of(beside::reverse(data, route, &rows), data, nothing);
                // Two or more change places among themselves; for fewer, the whole route is reversed.
                (edits, if rows.len() < 2 { BTreeSet::new() } else { rows })
            }
        };
        drop(editor);
        match edits {
            Ok(edits) => {
                if self.commit(edits) {
                    // The map and this list show what was done.
                    self.route_editor.choose(then);
                }
            }
            Err(e) => self.message = crate::i18n::t(&e).to_owned(),
        }
    }

    /// Applies what a tool made and says what is left to look at. `open` goes on with the new route.
    pub(super) fn line_made(&mut self, plan: Result<line::Plan, String>, open: bool) {
        let done = plan.and_then(|plan| {
            let editor = self.editor.as_mut().and_then(Arc::get_mut).ok_or("The working copy is busy")?;
            let mut said: Vec<String> =
                plan.notes.iter().map(|(text, n)| fmt("{what}: {n}", &[("what", crate::i18n::t(text)), ("n", &n.to_string())])).collect();
            let new = plan.apply(editor)?;
            if let Some(id) = new {
                said.insert(0, fmt("Created {name}", &[("name", &names::short(&editor.document().snapshot, id))]));
            }
            Ok((new, said))
        });
        match done {
            Ok((new, said)) => {
                self.touched();
                if let (true, Some(ObjectId::Relation(id))) = (open, new) {
                    let from = self.route_editor.route;
                    self.edit_route(id);
                    self.route_editor.from = from;
                }
                self.message = if said.is_empty() { tl!("Applied to working copy").into() } else { said.join(". ") };
            }
            Err(e) => self.message = crate::i18n::t(&e).to_owned(),
        }
    }

    /// Looks for stops the route passes, in the background.
    fn find_stops(&mut self, ctx: &egui::Context, route: i64) {
        let Some(editor) = self.editor.clone() else { return };
        self.start(ctx, false, move |cancel| {
            let go = || !cancel.load(Ordering::Relaxed);
            beside::missing_stops(&editor.document().snapshot, route, REACH, &go).map(Done::Missing)
        });
    }

    /// Adds the stops that were found, chosen where the route is being edited.
    pub(super) fn stops_found(&mut self, missing: &Missing) {
        let (Some(fix), Some(editor)) = (&missing.fix, &self.editor) else {
            self.message = tl!("No other stops are loaded along the route.").into();
            return;
        };
        let edits = match fix.edits(&editor.document().snapshot) {
            Ok(edits) => edits,
            Err(e) => {
                self.message = crate::i18n::t(&e).to_owned();
                return;
            }
        };
        if !self.commit(edits) {
            return;
        }
        let members = self.editor.as_ref().and_then(|e| e.document().snapshot.get(ObjectId::Relation(fix.route())));
        if let (true, Some(Element::Relation { members, .. })) = (self.route_editor.route == Some(fix.route()), members.map(|o| &o.element))
        {
            let new = members.iter().enumerate().filter(|(_, m)| missing.stops.contains(&m.target));
            let rows = new.map(|(row, _)| row).collect();
            self.route_editor.choose(rows);
        }
        self.message = fmt("Stops added: {n}. Check them.", &[("n", &missing.stops.len().to_string())]);
        if missing.unsure > 0 {
            let unsure = fmt("Perhaps on the wrong side, as the direction isn't known there: {n}", &[("n", &missing.unsure.to_string())]);
            self.message = format!("{} {unsure}", self.message);
        }
    }

    /// Looks for the ways next to the stops, in the background.
    pub(super) fn find_ways(&mut self, ctx: &egui::Context, route: i64, chosen: BTreeSet<usize>) {
        let Some(editor) = self.editor.clone() else { return };
        self.start(ctx, false, move |cancel| {
            let go = || !cancel.load(Ordering::Relaxed);
            beside::add_ways(&editor.document().snapshot, route, &chosen, &go).map(Done::Ways).ok_or("Cancelled".into())
        });
    }

    /// Chooses the ways that were added, where the route is being edited.
    pub(super) fn ways_added(&mut self, route: i64, added: &Added, rows: &BTreeSet<usize>) {
        if self.route_editor.route == Some(route) && !added.ways.is_empty() {
            self.route_editor.choose(rows.clone());
        }
    }
}

fn edits_of(fix: Option<Fix>, data: &Snapshot, why: &str) -> Result<Vec<Edit>, String> {
    fix.ok_or_else(|| why.to_owned())?.edits(data)
}

/// The box around objects in degrees, with some room.
fn extent(data: &Snapshot, targets: &[ObjectId]) -> Option<[f64; 4]> {
    let nodes = targets.iter().flat_map(|target| match (target, data.get(*target).map(|o| &o.element)) {
        (ObjectId::Node(n), _) => vec![*n],
        (_, Some(Element::Way { nodes, .. })) => nodes.clone(),
        _ => vec![],
    });
    let at = nodes.filter_map(|n| node_position(data, n)).map(|p| (p.lon_e7 as f64 / 1e7, p.lat_e7 as f64 / 1e7));
    let around = at.fold(None, |found: Option<[f64; 4]>, (x, y)| {
        let [w, s, e, n] = found.unwrap_or([x, y, x, y]);
        Some([w.min(x), s.min(y), e.max(x), n.max(y)])
    })?;
    let pad = ((around[2] - around[0]).max(around[3] - around[1]) * 0.2).max(0.0008);
    Some([around[0] - pad, around[1] - pad, around[2] + pad, around[3] + pad])
}

/// Whether the route is ready, or how many gaps there are.
fn status(ui: &mut egui::Ui, found: &Beside) {
    if !found.gaps.is_empty() {
        ui.colored_label(problem(ui), fmt("{n} gaps", &[("n", &found.gaps.len().to_string())]));
    }
    if !found.complete {
        ui.label("?").on_hover_text(tl!("Not all members are in this copy, so there can be other gaps."));
    } else if found.whole() {
        let hint = tl!("The ways are connected from the first to the last, and all stops are at one of them.");
        ui.colored_label(Color32::from_rgb(46, 139, 87), "✔").on_hover_text(hint);
    } else if found.gaps.is_empty() {
        ui.weak("…").on_hover_text(tl!(
            "The ways are connected, but not all stops are at one of them in the right order, or there are ways beyond the first or the last stop."
        ));
    }
}

fn problem(ui: &egui::Ui) -> Color32 {
    ui.visuals().error_fg_color
}

fn button(ui: &mut egui::Ui, icon: &str, title: &str, hint: &str, why: Option<&str>) -> bool {
    workspace::icon(ui, icon, title, &format!("{title}\n{hint}"), false, why)
}

/// Left of the ways, in the order the plugin has them. `pressed` is the button whose key was pressed.
fn way_buttons(ui: &mut egui::Ui, t: &Table<'_>, pressed: Option<Press>) -> Option<Ask> {
    let mut asked = None;
    let keyed = |ui: &mut egui::Ui, key: Press, icon: &str, title: &str, hint: &str, why: Option<&str>| {
        let hint = format!("{hint}\n{}", ui.ctx().format_shortcut(&key.shortcut()));
        button(ui, icon, title, &hint, why) || pressed == Some(key) && why.is_none()
    };
    let none = t.chosen.is_empty().then_some(tl!("Choose members in the columns first."));
    egui::ScrollArea::vertical().id_salt("way-buttons").show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.;
        for (up, icon, title) in [(true, "up", tl!("Move up")), (false, "down", tl!("Move down"))] {
            let stays = t.found.can_move(t.chosen, up);
            let why = none.or((!stays).then_some(tl!("They are at the end of their column.")));
            let key = if up { Press::Up } else { Press::Down };
            if keyed(ui, key, icon, title, tl!("Moves the chosen members by one place."), why) {
                asked = Some(Ask::Shift(up));
            }
        }
        ui.separator();
        for (forward, icon, title) in [(false, "gap_previous", tl!("Previous gap")), (true, "gap_next", tl!("Next gap"))] {
            let gap = t.found.next_gap(t.chosen, forward);
            let why = gap.is_none().then_some(tl!("There is no gap on that side."));
            if button(ui, icon, title, tl!("Goes to the way before the gap."), why) {
                asked = gap.map(Ask::Go);
            }
        }
        let below = t.chosen.iter().rev().copied().find(|row| !t.found.is_stop(*row));
        let whole = t.found.gaps.is_empty().then_some(tl!("The ways have no gaps."));
        let why = whole.or(below.is_none().then_some(tl!("Choose the way to sort from first.")));
        if button(ui, "sort_below", tl!("Sort below"), tl!("Sorts the ways after the chosen one."), why) {
            asked = Some(Ask::Sort(below));
        }
        ui.separator();
        let hint = tl!("Reverses the chosen members, or all if fewer than two are chosen. The ways and the stops are reversed separately.");
        if button(ui, "reverse_members", tl!("Reverse"), hint, None) {
            asked = Some(Ask::Reverse);
        }
        ui.separator();
        if keyed(ui, Press::Remove, "delete", tl!("Remove from the route"), tl!("The objects themselves stay."), none) {
            asked = Some(Ask::Remove);
        }
        if keyed(ui, Press::Sort, "sort_ways", tl!("Sort the ways"), tl!("Puts all ways in an order with fewer gaps."), whole) {
            asked = Some(Ask::Sort(None));
        }
        if button(ui, "zoom_sel", tl!("Show on the map"), tl!("Selects the chosen members on the map and zooms to them."), none) {
            asked = Some(Ask::Show(t.chosen.clone()));
        }
    });
    asked
}

/// Right of the stops.
fn stop_buttons(ui: &mut egui::Ui, t: &Table<'_>) -> Option<Ask> {
    let mut asked = None;
    egui::ScrollArea::vertical().id_salt("stop-buttons").show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.;
        for (last, icon, title, hint) in [
            (false, "stop_first", tl!("First stop"), tl!("Goes to the first stop.")),
            (true, "stop_last", tl!("Last stop"), tl!("Goes to the last stop.")),
        ] {
            let stop = t.found.end_stop(last);
            let why = stop.is_empty().then_some(tl!("The route has no stops."));
            if button(ui, icon, title, hint, why) {
                asked = Some(Ask::End(stop));
            }
        }
        ui.separator();
        let hint = tl!("Puts the stops in the order in which the route passes them.");
        if button(ui, "sort_stops", tl!("Sort the stops"), hint, None) {
            asked = Some(Ask::SortStops);
        }
        let hint = tl!("Adds a way for the chosen stops that have none, or for all of them if none is chosen. Only loaded ways are used.");
        let why = (!t.found.without_way()).then_some(tl!("Every stop is at a way of the route."));
        if button(ui, "ways_at_stops", tl!("Add the ways next to the stops"), hint, why) {
            asked = Some(Ask::AddWays);
        }
    });
    asked
}

fn columns(ui: &mut egui::Ui, t: &Table<'_>, state: &mut State) -> Option<Ask> {
    let mut asked = None;
    ui.spacing_mut().item_spacing.y = 0.;
    let whole = ui.max_rect();
    let response = ui.interact(whole, focus(), egui::Sense::focusable_noninteractive());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, tl!("Ways and stops of the route")));
    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.height), egui::Sense::hover());
    let titles = [tl!("Role"), tl!("Ways"), "", tl!("No."), tl!("Role"), tl!("Stops")];
    for (cell, title) in cells(head, t.wide).into_iter().zip(titles) {
        if cell.width() > 1. && !title.is_empty() {
            let mut ui = ui.new_child(UiBuilder::new().max_rect(cell.shrink2(vec2(4., 0.))).layout(Layout::left_to_right(Align::Center)));
            ui.add(egui::Label::new(egui::RichText::new(title).strong()).truncate());
        }
    }
    ui.painter().hline(head.x_range(), head.bottom(), ui.visuals().widgets.noninteractive.bg_stroke);
    let mut area = egui::ScrollArea::vertical().id_salt(("route-members", state.route)).auto_shrink([false, false]);
    let (reveal, middle, room) = (state.reveal.take(), state.center.take(), state.view.1);
    let place = |slot: usize| t.found.rows.iter().position(|r| r.way == Some(slot) || r.stop == Some(slot)).map(|at| at as f32 * t.height);
    if let Some(slot) = reveal
        && let Some(offset) = place(slot).and_then(|y| scroll_to(y, t.height, state.view))
    {
        area = area.vertical_scroll_offset(offset);
    }
    if let Some(y) = middle.and_then(place)
        && room >= t.height
    {
        area = area.vertical_scroll_offset(center(y, t.height, room, t.found.rows.len()));
    }
    let typed = state.draft.as_ref().map(|(slot, _)| *slot);
    state.drawn = typed.is_none();
    let shown = area.show_rows(ui, t.height, t.found.rows.len(), |ui, range| {
        ui.spacing_mut().item_spacing.y = 0.;
        for at in range {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), t.height), egui::Sense::hover());
            asked = row(ui, t, at, rect, &mut state.draft).or(asked.take());
            state.drawn |=
                t.wide && t.found.rows.get(at).is_some_and(|r| typed.is_some() && ((r.first && r.way == typed) || r.stop == typed));
        }
    });
    state.view = (shown.state.clamped_offset().y, shown.inner_rect.height());
    if state.view.1 != room && (reveal.is_some() || middle.is_some()) {
        // It was looked for in columns of another height.
        (state.reveal, state.center) = (reveal, middle);
        ui.ctx().request_repaint();
    }
    if response.has_focus() {
        ui.painter().rect_stroke(whole, 0., ui.visuals().selection.stroke, egui::StrokeKind::Inside);
    }
    asked
}

/// The offset that brings a row at `y` into view, `None` when it is: by one row from just outside it,
/// and from further away with two rows above it.
fn scroll_to(y: f32, height: f32, (top, room): (f32, f32)) -> Option<f32> {
    let bottom = y + height;
    if room >= height {
        if y >= top && bottom <= top + room {
            return None;
        }
        if bottom >= top && y < top {
            return Some(y);
        }
        if y <= top + room && bottom > top + room {
            return Some(bottom - room);
        }
    }
    Some((y - 2. * height).max(0.))
}

/// The offset that shows a row at `y` in the middle, or as near to it as the ends of the list allow.
fn center(y: f32, height: f32, room: f32, rows: usize) -> f32 {
    (y - (room - height) / 2.).min(rows as f32 * height - room).max(0.)
}

fn row(ui: &mut egui::Ui, t: &Table<'_>, at: usize, rect: Rect, draft: &mut Option<(usize, String)>) -> Option<Ask> {
    let row = t.found.rows.get(at)?;
    let [way_role, way_name, line, number, stop_role, stop_name] = cells(rect, t.wide);
    let mut asked = None;
    let grid = ui.visuals().widgets.noninteractive.bg_stroke;
    let next = t.found.rows.get(at + 1);
    // Between two ways, and around each stop; the rows of one way are not divided.
    if next.is_none_or(|n| n.first || n.way != row.way) {
        ui.painter().hline(way_role.left()..=line.right(), rect.bottom(), grid);
    }
    if row.stop.is_some() || next.is_some_and(|n| n.stop.is_some()) {
        ui.painter().hline(number.left()..=stop_name.right(), rect.bottom(), grid);
    }
    paint_line(ui, t, at, line);

    if let Some((slot, member)) = row.way.and_then(|slot| Some((slot, t.members.get(slot)?))) {
        let (beyond, twice) = (t.found.beyond(slot), t.found.repeated.contains(&slot));
        let fill = twice.then(|| ui.visuals().warn_fg_color.gamma_multiply(0.18));
        background(ui, t, Rect::from_min_max(way_role.min, way_name.max), slot, member, fill);
        if row.first {
            let hint = way_hint(t.data, member, slot, beyond, twice);
            asked = name(ui, t, way_name, slot, member, beyond, &hint).or(asked);
            asked = role(ui, t, way_role, slot, member, draft).or(asked);
        }
    } else if row.problem == Problem::NoWay {
        let mut ui = ui.new_child(UiBuilder::new().max_rect(way_name.shrink2(vec2(4., 0.))).layout(Layout::left_to_right(Align::Center)));
        ui.add(egui::Label::new(egui::RichText::new(tl!("no way for this stop")).color(problem(&ui))).truncate());
    }
    if let Some((slot, member)) = row.stop.and_then(|slot| Some((slot, t.members.get(slot)?))) {
        background(ui, t, Rect::from_min_max(stop_role.min, stop_name.max), slot, member, None);
        let mut cell = ui.new_child(UiBuilder::new().max_rect(number.shrink2(vec2(3., 1.))).layout(Layout::left_to_right(Align::Center)));
        badge(&mut cell, t.found, slot);
        let wrong = matches!(row.problem, Problem::NoWay | Problem::OutOfOrder);
        asked = name(ui, t, stop_name, slot, member, wrong, &stop_hint(t.data, member, slot, row.problem)).or(asked);
        asked = role(ui, t, stop_role, slot, member, draft).or(asked);
    }
    asked
}

/// The fill of a chosen member, over all rows of a way, and a bar for what is selected on the map.
fn background(ui: &egui::Ui, t: &Table<'_>, rect: Rect, slot: usize, member: &Member, fill: Option<Color32>) {
    let fill = if t.chosen.contains(&slot) { Some(ui.visuals().selection.bg_fill) } else { fill };
    if let Some(fill) = fill {
        ui.painter().rect_filled(rect.shrink2(vec2(0., 0.5)), 0., fill);
    }
    if t.picked.contains(&member.target) {
        let bar = Rect::from_min_size(rect.min, vec2(3., rect.height()));
        ui.painter().rect_filled(bar, 0., Color32::from_rgb(255, 20, 20));
    }
}

fn name(ui: &mut egui::Ui, t: &Table<'_>, rect: Rect, slot: usize, member: &Member, wrong: bool, hint: &str) -> Option<Ask> {
    let mut text = egui::RichText::new(names::short(t.data, member.target));
    if wrong {
        text = text.color(problem(ui));
    } else if t.data.get(member.target).is_none() {
        text = text.weak();
    }
    let mut ui = ui.new_child(UiBuilder::new().id_salt(("name", slot)).max_rect(rect).layout(Layout::top_down_justified(Align::Min)));
    // The fill is that of the whole row of cells.
    let response = ui.add(egui::Button::selectable(t.chosen.contains(&slot), text).truncate().fill(Color32::TRANSPARENT));
    let response = response.on_hover_text(hint);
    if response.double_clicked() {
        return Some(Ask::Show(BTreeSet::from([slot])));
    }
    let mut asked = None;
    response.context_menu(|ui| {
        // The menu is for all that is chosen when this is part of it.
        let rows = if t.chosen.contains(&slot) { t.chosen.clone() } else { BTreeSet::from([slot]) };
        if ui.button(tl!("Show on the map")).clicked() {
            asked = Some(Ask::Show(rows.clone()));
            ui.close();
        }
        if t.found.is_stop(slot) {
            ui.separator();
            for role in ROLES {
                if ui.button(role).clicked() {
                    asked = Some(Ask::Role(rows.clone(), role.into()));
                    ui.close();
                }
            }
        }
    });
    asked.or_else(|| response.clicked().then(|| Ask::Choose(slot, ui.input(|i| i.modifiers))))
}

/// A role, typed in its cell. Enter or leaving it takes it, Escape gives the old one back.
fn role(ui: &mut egui::Ui, t: &Table<'_>, rect: Rect, slot: usize, member: &Member, draft: &mut Option<(usize, String)>) -> Option<Ask> {
    if !t.wide {
        return None;
    }
    let old = member.role.as_deref().unwrap_or_default();
    let mut text = draft.as_ref().filter(|(own, _)| *own == slot).map_or_else(|| old.to_owned(), |(_, text)| text.clone());
    let mut ui = ui.new_child(
        UiBuilder::new().id_salt(("role", slot)).max_rect(rect.shrink2(vec2(4., 0.))).layout(Layout::left_to_right(Align::Center)),
    );
    let edit = egui::TextEdit::singleline(&mut text)
        .id_salt(("route-role", slot))
        .align(egui::Align2::LEFT_CENTER)
        .min_size(vec2(0., rect.height()))
        .frame(egui::Frame::NONE)
        .desired_width(rect.width() - 8.);
    let response = ui.add(edit);
    let title = fmt("Role of #{n}", &[("n", &(slot + 1).to_string())]);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, &title));
    if response.changed() {
        *draft = Some((slot, text));
    }
    if !response.lost_focus() {
        return None;
    }
    let (_, text) = draft.take_if(|(own, _)| *own == slot)?;
    (text != old && !ui.input(|i| i.key_pressed(egui::Key::Escape))).then(|| Ask::Role(BTreeSet::from([slot]), text))
}

/// The line beside the ways: whole where they touch, with a cross where they don't.
fn paint_line(ui: &egui::Ui, t: &Table<'_>, at: usize, rect: Rect) {
    let way = |at: usize| t.found.rows.get(at).and_then(|r| r.way);
    // A stop without a way stands between two of them.
    let own = way(at);
    let before = (0..at).rev().find_map(way);
    let after = (at + 1..t.found.rows.len()).find_map(way);
    let held = |slot: Option<usize>| {
        slot.and_then(|slot| t.members.get(slot)).is_some_and(|m| matches!(m.target, ObjectId::Way(_)) && t.data.get(m.target).is_some())
    };
    let joined = |a: Option<usize>, b: Option<usize>| held(a) && held(b) && (a == b || a.is_some_and(|a| !t.found.gaps.contains(&a)));
    let (x, middle) = (rect.center().x, rect.center().y);
    let stroke = egui::Stroke::new(4., Color32::from_rgb(46, 139, 87));
    let from = own.or(before);
    if own.is_none() {
        if joined(before, after) {
            ui.painter().vline(x, rect.y_range(), stroke);
        }
    } else {
        if joined(before, own) {
            ui.painter().vline(x, rect.top()..=middle, stroke);
        }
        if joined(own, after) {
            ui.painter().vline(x, middle..=rect.bottom(), stroke);
        }
        if held(own) && t.found.rows.get(at).is_some_and(|r| r.first) {
            ui.painter().circle_filled(pos2(x, middle), 4., stroke.color);
        } else if !held(own) {
            ui.painter().circle_stroke(pos2(x, middle), 3., egui::Stroke::new(1.5, ui.visuals().weak_text_color()));
        }
    }
    // On the border below the last row before the gap.
    let last = after.is_some() && after != from && way(at + 1) == after;
    if last && from.is_some_and(|from| t.found.gaps.contains(&from)) {
        let (y, stroke) = (rect.bottom() - 4., egui::Stroke::new(2.5, problem(ui)));
        ui.painter().line_segment([pos2(x - 5., y - 5.), pos2(x + 5., y + 5.)], stroke);
        ui.painter().line_segment([pos2(x + 5., y - 5.), pos2(x - 5., y + 5.)], stroke);
    }
}

/// The role of what is chosen, below the columns.
fn role_row(ui: &mut egui::Ui, t: &Table<'_>, text: &mut String) -> Option<Ask> {
    let mut asked = None;
    ui.horizontal(|ui| {
        ui.label(fmt("{n} chosen", &[("n", &t.chosen.len().to_string())]));
        let name = ui.label(tl!("Role"));
        ui.add(egui::TextEdit::singleline(text).id_salt("route-roles").desired_width(130.)).labelled_by(name.id);
        let usual = egui::ComboBox::from_id_salt("route-usual").selected_text("").width(18.).show_ui(ui, |ui| {
            for role in ROLES {
                ui.selectable_value(text, role.to_owned(), role);
            }
        });
        usual.response.labelled_by(name.id).on_hover_text(tl!("Usual roles"));
        if ui.add_enabled(!t.chosen.is_empty(), egui::Button::new(tl!("Set role"))).clicked() {
            asked = Some(Ask::Role(t.chosen.clone(), text.trim().to_owned()));
        }
    });
    asked
}

/// What is selected on the map, and where to put it in the route.
fn selection(ui: &mut egui::Ui, t: &Table<'_>, picked: &[ObjectId]) -> Option<Ask> {
    let mut asked = None;
    ui.horizontal(|ui| {
        ui.strong(tl!("Selection"));
        ui.weak(picked.len().to_string());
    });
    let none = picked.is_empty().then_some(tl!("Select ways or stops on the map first."));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.;
        let beside = none.or(t.chosen.is_empty().then_some(tl!("Choose members in the columns first.")));
        for (put, icon, title, hint, why) in [
            (
                Put::Start,
                "add_at_start",
                tl!("Add at the start"),
                tl!("Adds the selected ways before the first way, and the selected stops before the first stop."),
                none,
            ),
            (
                Put::Before,
                "add_before",
                tl!("Add before"),
                tl!("Adds the selected ways and stops to their own column, before the first chosen member."),
                beside,
            ),
            (
                Put::After,
                "add_after",
                tl!("Add after"),
                tl!("Adds the selected ways and stops to their own column, after the last chosen member."),
                beside,
            ),
            (
                Put::End,
                "add_at_end",
                tl!("Add at the end"),
                tl!("Adds the selected ways after the last way, and the selected stops after the last stop."),
                none,
            ),
        ] {
            if button(ui, icon, title, hint, why) {
                asked = Some(Ask::Insert(put));
            }
        }
        if button(ui, "select", tl!("Find in the route"), tl!("Chooses the members that are selected on the map."), none) {
            asked = Some(Ask::Find);
        }
    });
    let again = picked.iter().filter(|id| t.members.iter().any(|m| m.target == **id)).count();
    if again > 0 {
        ui.weak(fmt("Already in the route: {n}", &[("n", &again.to_string())]));
    }
    if picked.is_empty() {
        ui.weak(tl!("Select ways or stops on the map to add them to the route."));
    }
    egui::ScrollArea::vertical().id_salt("route-selection").auto_shrink([false, true]).show_rows(
        ui,
        t.height,
        picked.len(),
        |ui, range| {
            for id in picked.get(range).unwrap_or_default() {
                ui.add(egui::Label::new(names::short(t.data, *id)).truncate()).on_hover_text(names::detail(t.data, *id));
            }
        },
    );
    asked
}

/// Marks the chosen members on the map, wide and see-through, apart from what is selected there.
pub(super) fn paint(app: &crate::RustGisApp, ui: &egui::Ui, rect: Rect) {
    let panel = &app.osm_editor;
    let state = &panel.route_editor;
    let (Some(route), Some(editor)) = (panel.edited_route(), &panel.editor) else { return };
    let data = &editor.document().snapshot;
    let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(route)).map(|o| &o.element) else { return };
    let painter = ui.painter_at(rect);
    let color = Color32::from_rgb(214, 0, 190).gamma_multiply(0.45);
    for member in state.chosen.rows.iter().filter_map(|row| members.get(*row)) {
        match (member.target, data.get(member.target).map(|o| &o.element)) {
            (ObjectId::Node(n), _) => {
                if let Some(at) = canvas::place(app, data, rect, n) {
                    painter.circle_stroke(at, 11., egui::Stroke::new(5., color));
                }
            }
            (_, Some(Element::Way { nodes, .. })) => {
                let places: Vec<_> = nodes.iter().map(|n| canvas::place(app, data, rect, *n)).collect();
                for line in runs(&places) {
                    painter.add(egui::Shape::line(line, egui::Stroke::new(13., color)));
                }
            }
            _ => {}
        }
    }
}

/// The parts of a way between nodes that aren't loaded.
fn runs(places: &[Option<egui::Pos2>]) -> Vec<Vec<egui::Pos2>> {
    places.split(Option::is_none).filter(|run| run.len() > 1).map(|run| run.iter().flatten().copied().collect()).collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    /// Streets 1 to 5 east along one line with platforms 11 to 15 beside them, and route 9 over
    /// `members`: a number of two figures is a platform, the others are streets.
    pub(crate) fn town(members: &[i64]) -> String {
        let mut text = String::from("<osm version='0.6'>");
        for n in 1..=6 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        for n in 1..=5 {
            text += &format!(
                "<node id='1{n}' lat='0.0001' lon='0.00{n}5'><tag k='public_transport' v='platform'/><tag k='name' v='Stop {n}'/></node>"
            );
            text += &format!(
                "<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/><tag k='name' v='Street {n}'/></way>",
                n + 1
            );
        }
        text += "<relation id='9'><tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/><tag k='name' v='Bus 9'/>";
        for n in members {
            let (kind, role) = if *n > 9 { ("node", "platform") } else { ("way", "") };
            text += &format!("<member type='{kind}' ref='{n}' role='{role}'/>");
        }
        text + "</relation></osm>"
    }

    fn harness(members: &[i64], width: f32) -> Harness<'static, Panel> {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": "relation 9", "text": town(members)})).unwrap();
        p.edit_route(9);
        let mut h = Harness::builder().with_size(vec2(width, 700.)).allow_missing_glyphs().build_ui_state(
            |ui, p: &mut Panel| {
                let ctx = ui.ctx().clone();
                p.show(&ctx);
                if !p.busy() {
                    p.route_panel(ui);
                }
            },
            p,
        );
        h.run_steps(3);
        h
    }

    fn held(h: &Harness<'static, Panel>) -> String {
        let data = &h.state().editor.as_ref().unwrap().document().snapshot;
        let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(9)).map(|o| &o.element) else { return String::new() };
        members.iter().map(|m| xml::identity(m.target).1.to_string()).collect::<Vec<_>>().join(" ")
    }

    fn click(h: &mut Harness<'static, Panel>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(4);
    }

    /// Waits for what runs in the background.
    fn wait(h: &mut Harness<'static, Panel>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.state().busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            h.step();
        }
        h.run_steps(3);
    }

    #[test]
    fn a_route_gets_version_2_then_its_way_back_and_a_route_master() {
        let mut h = harness(&[1, 11, 2, 12], 1000.);
        let tags = [("public_transport:version", None), ("ref", Some("9")), ("network", Some("N"))];
        h.state_mut().commit(tags.map(|(k, v)| Edit::Tag(ObjectId::Relation(9), k.into(), v.map(String::from))).into());
        h.run_steps(3);
        let tool = |h: &mut Harness<'static, Panel>, name: &str| {
            click(h, "Route tools");
            click(h, name);
            wait(h);
        };
        tool(&mut h, "Convert to version 2");
        assert_eq!(held(&h), "11 12 1 2");
        tool(&mut h, "Create the opposite direction");
        // The new one is open. Both its stops are the only ones of their name.
        assert_eq!(h.state().route_editor.route, Some(-1));
        assert!(
            h.state().message.contains("Bus 9: Stop 2 => Stop 1") && h.state().message.contains("both directions: 2"),
            "{}",
            h.state().message
        );
        tool(&mut h, "Put the line in a route master");
        assert!(h.state().message.contains("Routes put in the route master: 2"), "{}", h.state().message);
        assert_eq!(h.state().route_editor.route, Some(-1), "the route stays open");
        click(&mut h, "Undo");
        assert!(h.state().editor.as_ref().unwrap().document().snapshot.get(ObjectId::Relation(-2)).is_none());
        // Back to the route it was made from.
        click(&mut h, "Undo");
        assert_eq!(h.state().route_editor.route, Some(9));
        click(&mut h, "Undo");
        assert_eq!(held(&h), "1 11 2 12");
    }

    /// A new route has another number after its upload. It stays open, what was said about the upload
    /// stays to be read, and the copy counts as unsaved until a file has the new numbers.
    #[test]
    fn a_new_route_stays_open_when_it_is_uploaded() {
        let mut h = harness(&[1, 11, 2, 12], 1000.);
        click(&mut h, "Route tools");
        click(&mut h, "Create the opposite direction");
        wait(&mut h);
        assert_eq!((h.state().route_editor.route, h.state().route_editor.from), (Some(-1), Some(9)));
        h.state_mut().publish.uncertain = true;
        h.state_mut().refused("Couldn't authenticate you.");
        assert!(h.state().why_not("changeset").is_none(), "it can be tried again");
        assert!(h.state().message.contains("Couldn't authenticate you.") && h.state().dirty());

        let text = String::from_utf8(xml::write(h.state().editor.as_ref().unwrap().document()).unwrap()).unwrap();
        let sent = text.replace("<relation id=\"-1\"", "<relation id=\"77\" version=\"1\"");
        assert_ne!(sent, text);
        let (old, new) = (ObjectId::Relation(-1), ObjectId::Relation(77));
        let changed = vec![(old, None), (new, xml::read(sent.as_bytes()).unwrap().snapshot.get(new).cloned())];
        let remapped = [(old, new)].into();
        h.state_mut().uploaded(rustgis_osm_editor::api::Receipt { changeset: 123, closed: true, changed, remapped });
        h.run_steps(4);
        assert_eq!(h.state().route_editor.route, Some(77));
        assert!(h.state().message.contains("123"), "{}", h.state().message);

        for saved in [|| Done::Saved, || Done::Session] {
            h.state_mut().upload_unsaved = true;
            assert!(h.state().needs_save() && !h.state().dirty());
            let ctx = h.ctx.clone();
            h.state_mut().start(&ctx, true, move |_| Ok(saved()));
            wait(&mut h);
            assert!(!h.state().needs_save());
        }
    }

    #[test]
    fn stops_along_the_route_are_added_and_chosen() {
        let mut h = harness(&[11, 13, 1, 2, 3], 1000.);
        click(&mut h, "Route tools");
        click(&mut h, "Add the stops it passes");
        wait(&mut h);
        assert_eq!(held(&h), "11 12 13 1 2 3");
        assert_eq!(h.state().route_editor.chosen.rows, BTreeSet::from([1]));
        assert!(h.state().message.starts_with("Stops added: 1."), "{}", h.state().message);
        click(&mut h, "Undo");
        assert_eq!(held(&h), "11 13 1 2 3");
    }

    #[test]
    fn what_is_selected_on_the_map_goes_to_its_column() {
        let mut h = harness(&[11, 13, 1, 3], 1000.);
        assert!(h.state().id.is_none(), "the selection is free for what to add");
        assert!(h.query_by_label("1 gaps").is_some());
        // A click on the map, which doesn't leave the route.
        h.state_mut().focus(ObjectId::Way(2));
        h.state_mut().pick(ObjectId::Node(NodeId(12)), true, false);
        h.run_steps(3);
        click(&mut h, "Street 1");
        assert_eq!(h.state().route_editor.chosen.rows, BTreeSet::from([2]));
        click(&mut h, "Add after");
        // The stop goes after the one beside the chosen way.
        assert_eq!(held(&h), "11 12 13 1 2 3");
        assert_eq!(h.state().route_editor.chosen.rows, BTreeSet::from([1, 4]));
        assert!(h.query_by_label("✔").is_some() && h.query_by_label("Already in the route: 2").is_some());
        assert_eq!(h.state().selection().len(), 2, "what was selected stays so");
        click(&mut h, "Undo");
        assert_eq!(held(&h), "11 13 1 3");
        assert_eq!(h.state().route_editor.route, Some(9));
    }

    #[test]
    fn undo_and_redo_never_choose_another_member() {
        let mut h = harness(&[11, 13, 1, 3], 1000.);
        h.state_mut().focus(ObjectId::Node(NodeId(12)));
        h.run_steps(3);
        click(&mut h, "Stop 1");
        click(&mut h, "Add after");
        assert_eq!((held(&h).as_str(), &h.state().route_editor.chosen.rows), ("11 12 13 1 3", &BTreeSet::from([1])));
        click(&mut h, "Undo");
        assert_eq!(held(&h), "11 13 1 3");
        assert!(h.state().route_editor.chosen.rows.is_empty(), "stop 13 is in the row of stop 12 now");
        // A member that keeps its row stays chosen, and one that gets another isn't.
        click(&mut h, "Stop 1");
        click(&mut h, "Redo");
        assert_eq!((held(&h).as_str(), &h.state().route_editor.chosen.rows), ("11 12 13 1 3", &BTreeSet::from([0])));
        click(&mut h, "Street 1");
        click(&mut h, "Undo");
        assert!(h.state().route_editor.chosen.rows.is_empty());
    }

    #[test]
    fn reverse_never_chooses_another_member() {
        let mut h = harness(&[11, 12, 1, 2], 1000.);
        click(&mut h, "Stop 1");
        click(&mut h, "Reverse");
        assert_eq!(held(&h), "12 11 2 1");
        assert!(h.state().route_editor.chosen.rows.is_empty(), "stop 12 is in the row of stop 11 now");
        // Chosen members that change places stay chosen.
        h.state_mut().route_editor.choose(BTreeSet::from([2, 3]));
        h.run_steps(3);
        click(&mut h, "Reverse");
        assert_eq!((held(&h).as_str(), &h.state().route_editor.chosen.rows), ("12 11 1 2", &BTreeSet::from([2, 3])));
    }

    fn press(h: &mut Harness<'static, Panel>, modifiers: egui::Modifiers, key: egui::Key) -> Vec<usize> {
        h.key_press_modifiers(modifiers, key);
        h.run_steps(4);
        h.state().route_editor.chosen.rows.iter().copied().collect()
    }

    #[test]
    fn the_keys_of_the_columns_do_what_the_buttons_do() {
        use egui::{Key, Modifiers};
        let mut h = harness(&[11, 12, 13, 1, 2, 3], 1000.);
        click(&mut h, "Street 1");
        assert_eq!(press(&mut h, Modifiers::ALT, Key::ArrowDown), [4]);
        assert_eq!(press(&mut h, Modifiers::ALT, Key::ArrowDown), [5]);
        assert_eq!(held(&h), "11 12 13 2 3 1");
        press(&mut h, Modifiers::ALT, Key::ArrowDown);
        assert_eq!(held(&h), "11 12 13 2 3 1", "at the end of its column");
        assert_eq!(press(&mut h, Modifiers::ALT, Key::ArrowUp), [4]);
        assert_eq!(held(&h), "11 12 13 2 1 3");
        press(&mut h, Modifiers::ALT, Key::End);
        assert_eq!(held(&h), "11 12 13 1 2 3");
        click(&mut h, "Stop 2");
        press(&mut h, Modifiers::ALT, Key::Delete);
        assert_eq!(held(&h), "11 13 1 2 3");
        click(&mut h, "Street 3");
        press(&mut h, Modifiers::NONE, Key::Delete);
        assert_eq!(held(&h), "11 13 1 2");
        press(&mut h, Modifiers::NONE, Key::Delete);
        assert_eq!(held(&h), "11 13 1 2", "nothing is chosen");
    }

    #[test]
    fn arrows_go_through_a_column_and_to_the_other() {
        use egui::{Key, Modifiers};
        let mut h = harness(&[11, 12, 13, 1, 2, 3], 1000.);
        click(&mut h, "Street 1");
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowUp), [3], "the stops are not above the ways");
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowDown), [4]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowRight), [1]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowRight), [1]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowDown), [1, 2]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowUp), [1]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowUp), [0, 1]);
        assert_eq!(press(&mut h, Modifiers::COMMAND, Key::A), [0, 1, 2]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::End), [2]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::Home), [0]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowLeft), [3]);
        assert_eq!(held(&h), "11 12 13 1 2 3");
    }

    #[test]
    fn the_keys_follow_the_order_in_which_the_stops_are_shown() {
        use egui::{Key, Modifiers};
        // Stop 1 is listed after stop 3, and shown above it.
        let mut h = harness(&[13, 11, 12, 1, 2, 3], 1000.);
        click(&mut h, "Stop 1");
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowDown), [2]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowDown), [0]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::ArrowDown), [0]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::Home), [1]);
        assert_eq!(press(&mut h, Modifiers::NONE, Key::End), [0]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowUp), [0, 2]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowUp), [0, 1, 2]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowDown), [0, 2]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowDown), [0]);
    }

    #[test]
    fn shift_goes_on_from_a_whole_column() {
        use egui::{Key, Modifiers};
        let mut h = harness(&[11, 1, 2, 3, 4], 1000.);
        click(&mut h, "Street 3");
        assert_eq!(press(&mut h, Modifiers::COMMAND, Key::A), [1, 2, 3, 4]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowDown), [1, 2, 3, 4]);
        assert_eq!(press(&mut h, Modifiers::SHIFT, Key::ArrowUp), [1, 2, 3]);
    }

    #[test]
    fn arrows_in_one_frame_after_another_stay_in_the_columns() {
        let mut h = harness(&[11, 12, 1, 2, 3, 4, 5], 1000.);
        click(&mut h, "Street 1");
        for _ in 0..4 {
            h.key_down(egui::Key::ArrowDown);
            h.step();
        }
        h.run_steps(2);
        assert!(h.ctx.memory(|m| m.has_focus(focus())));
        assert_eq!(h.state().route_editor.chosen.rows, BTreeSet::from([6]));
    }

    #[test]
    fn a_row_is_scrolled_to_when_the_columns_just_got_smaller() {
        let mut h = harness(&[&[11, 12][..], &[1, 2].repeat(40)].concat(), 1000.);
        h.state_mut().route_editor.view = (0., 5000.);
        h.state_mut().route_editor.reveal = Some(60);
        h.run_steps(4);
        let state = &h.state().route_editor;
        assert!(state.view.0 > 0. && state.reveal.is_none(), "{:?}", state.view);
    }

    #[test]
    fn keys_typed_in_a_role_stay_there() {
        use egui::{Key, Modifiers};
        let mut h = harness(&[11, 12, 1, 2], 1000.);
        click(&mut h, "Stop 1");
        h.get_by_label("Role of #2").click();
        h.run_steps(2);
        press(&mut h, Modifiers::NONE, Key::Delete);
        press(&mut h, Modifiers::ALT, Key::ArrowDown);
        assert_eq!(held(&h), "11 12 1 2");
    }

    #[test]
    fn a_row_is_scrolled_to_only_when_it_is_out_of_view() {
        let view = (100., 200.);
        assert_eq!(scroll_to(100., 20., view), None);
        assert_eq!(scroll_to(280., 20., view), None);
        assert_eq!(scroll_to(80., 20., view), Some(80.));
        assert_eq!(scroll_to(300., 20., view), Some(120.));
        assert_eq!(scroll_to(600., 20., view), Some(560.));
        assert_eq!(scroll_to(0., 20., (0., 0.)), Some(0.));
    }

    #[test]
    fn a_stop_is_shown_in_the_middle_where_the_list_allows_it() {
        assert_eq!(center(1000., 20., 220., 100), 900.);
        assert_eq!(center(40., 20., 220., 100), 0.);
        assert_eq!(center(1980., 20., 220., 100), 1780.);
        assert_eq!(center(40., 20., 220., 3), 0., "all of it is in view");
    }

    /// Route 9 of `town` passes street 1 and 2 many times, between a first stop 11 and the last one.
    fn long(first: &[i64], last: &[i64]) -> Harness<'static, Panel> {
        let middle = [1, 2].repeat(40);
        harness(&[first, &middle, last].concat(), 1000.)
    }

    #[test]
    fn the_first_and_the_last_stop_have_a_button() {
        let mut h = long(&[11, 13], &[3]);
        click(&mut h, "Last stop");
        let state = &h.state().route_editor;
        assert_eq!(state.chosen.rows, BTreeSet::from([1]));
        assert!(state.view.0 > 0. && h.query_by_label("Stop 3").is_some() && h.query_by_label("Stop 1").is_none());
        click(&mut h, "First stop");
        let state = &h.state().route_editor;
        assert_eq!((&state.chosen.rows, state.view.0), (&BTreeSet::from([0]), 0.));
        assert!(h.query_by_label("Stop 1").is_some());
        assert_eq!(h.state().route_editor.slot, 1, "Shift goes on from it");
    }

    #[test]
    fn it_opens_at_the_end_where_the_ways_are_wrong() {
        // Right at both ends: from the top.
        let h = long(&[11, 13], &[3]);
        assert_eq!(h.state().route_editor.view.0, 0.);
        // No way gets to the last stop: it is shown, and nothing is chosen.
        let mut h = long(&[11, 14], &[]);
        assert!(h.state().route_editor.view.0 > 0. && h.query_by_label("Stop 4").is_some());
        assert!(h.state().route_editor.chosen.rows.is_empty() && h.state().route_editor.ends_checked);
        // Only when it opens, not after each edit.
        click(&mut h, "First stop");
        h.state_mut().focus(ObjectId::Way(3));
        h.run_steps(3);
        click(&mut h, "Add at the start");
        assert!(h.state().route_editor.center.is_none() && h.state().route_editor.view.0 < 100.);
        // Wrong at both: the first.
        let h = long(&[15, 14], &[]);
        assert_eq!(h.state().route_editor.view.0, 0.);
    }

    #[test]
    fn a_role_being_typed_outlives_an_edit_elsewhere() {
        let mut h = harness(&[11, 12, 1, 2], 1000.);
        h.get_by_label("Role of #2").click();
        h.run_steps(2);
        h.get_by_label("Role of #2").type_text("_exit_only");
        h.run_steps(2);
        let typed = Some((1, "platform_exit_only".to_owned()));
        assert_eq!(h.state().route_editor.draft, typed);
        assert!(h.state_mut().commit(vec![Edit::Tag(ObjectId::Way(1), "ref".into(), Some("N1".into()))]));
        h.run_steps(3);
        assert_eq!(h.state().route_editor.draft, typed, "another object was tagged");
        assert!(h.state_mut().commit(members::remove(9, &BTreeSet::from([0]))));
        h.run_steps(3);
        assert_eq!(held(&h), "12 1 2");
        assert_eq!(h.state().route_editor.draft, None, "row 2 is a street now");
    }

    #[test]
    fn a_typed_role_is_taken_when_its_row_goes_out_of_view() {
        let mut h = long(&[11, 13], &[3]);
        let role = |h: &Harness<'static, Panel>| {
            let data = &h.state().editor.as_ref().unwrap().document().snapshot;
            let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(9)).map(|o| &o.element) else { return None };
            members.first().and_then(|m| m.role.clone())
        };
        h.get_by_label("Role of #1").click();
        h.run_steps(2);
        h.get_by_label("Role of #1").type_text("_exit_only");
        h.run_steps(2);
        assert_eq!(role(&h).as_deref(), Some("platform"));
        h.state_mut().route_editor.reveal = Some(80);
        h.run_steps(5);
        assert!(h.query_by_label("Role of #1").is_none());
        assert_eq!((role(&h).as_deref(), h.state().route_editor.draft.clone()), (Some("platform_exit_only"), None));
        assert!(h.state().route_editor.view.0 > 0., "it doesn't scroll back");
    }

    #[test]
    fn a_closed_route_editor_has_no_say_in_the_map_tools() {
        let mut h = harness(&[11, 1, 2], 1000.);
        assert_eq!(h.state().edited_route(), Some(9));
        h.state_mut().set_open(layout::Which::Route, false);
        assert_eq!((h.state().edited_route(), h.state().route_editor.route), (None, Some(9)));
    }

    #[test]
    fn a_way_is_marked_up_to_a_node_that_is_missing() {
        let at = |x: f32| Some(egui::pos2(x, 0.));
        let xs =
            |places: &[Option<egui::Pos2>]| -> Vec<Vec<f32>> { runs(places).iter().map(|run| run.iter().map(|p| p.x).collect()).collect() };
        assert_eq!(xs(&[at(1.), at(2.), at(3.)]), [vec![1., 2., 3.]]);
        assert_eq!(xs(&[at(1.), at(2.), None, at(4.), at(5.)]), [vec![1., 2.], vec![4., 5.]]);
        assert!(xs(&[at(1.), None, at(3.)]).is_empty());
    }

    #[test]
    fn members_are_sorted_moved_and_removed() {
        let mut h = harness(&[11, 15, 1, 3, 2, 5, 4], 1000.);
        click(&mut h, "Sort the ways");
        assert_eq!(held(&h), "11 15 1 2 3 4 5");
        assert!(h.query_by_label("✔").is_some());
        click(&mut h, "Street 5");
        click(&mut h, "Move up");
        assert_eq!(held(&h), "11 15 1 2 3 5 4");
        click(&mut h, "Street 2");
        click(&mut h, "Sort below");
        assert_eq!(held(&h), "11 15 1 2 3 4 5");
        click(&mut h, "Street 1");
        click(&mut h, "Remove from the route");
        assert_eq!(held(&h), "11 15 2 3 4 5");
        assert!(h.query_by_label("no way for this stop").is_some());
        click(&mut h, "Stop 1");
        click(&mut h, "Show on the map");
        assert_eq!(h.state().selection(), [ObjectId::Node(NodeId(11))]);
        assert!(h.state().extent.is_some() && h.state().route_editor.route == Some(9));
    }

    #[test]
    fn roles_and_tags_are_those_of_the_route() {
        let mut h = harness(&[11, 12, 1, 2], 1000.);
        let role = |h: &Harness<'static, Panel>, at: usize| {
            let data = &h.state().editor.as_ref().unwrap().document().snapshot;
            let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(9)).map(|o| &o.element) else { return None };
            members.get(at).and_then(|m| m.role.clone())
        };
        h.get_by_label("Role of #1").click();
        h.run_steps(2);
        h.get_by_label("Role of #1").type_text("_entry_only");
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(role(&h, 0).as_deref(), Some("platform_entry_only"));
        // The tags are the route's while a street is selected.
        h.state_mut().focus(ObjectId::Way(1));
        h.run_steps(3);
        click(&mut h, "Tags (4)");
        h.state_mut().route_editor.tags.key = "ref".into();
        h.state_mut().route_editor.tags.value = "9".into();
        h.run_steps(3);
        h.get_by_label("Apply tag").scroll_to_me();
        h.run_steps(5);
        click(&mut h, "Apply tag");
        let data = &h.state().editor.as_ref().unwrap().document().snapshot;
        let tagged = |id| data.get(id).unwrap().tags.iter().any(|(k, v)| k == "ref" && v == "9");
        assert!(tagged(ObjectId::Relation(9)) && !tagged(ObjectId::Way(1)));
        assert_eq!((h.state().id, h.state().key.as_str()), (Some(ObjectId::Way(1)), ""));
    }

    #[test]
    fn a_narrow_place_leaves_out_the_roles() {
        let mut h = harness(&[11, 12, 1, 2], 360.);
        assert!(h.query_by_label("Role of #1").is_none());
        click(&mut h, "Street 2");
        click(&mut h, "Remove from the route");
        assert_eq!(held(&h), "11 12 1");
        // Without a route, or when it is gone, it says what to do.
        h.state_mut().route_editor = State::default();
        h.run_steps(3);
        assert!(h.query_by_label("Edit this route").is_some());
    }
}
