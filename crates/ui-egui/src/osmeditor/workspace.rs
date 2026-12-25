//! Desktop OSM workspace. The map keeps its usual camera and status bar.
//! Panel visibility is independent of the working copy and its undo history.
use super::{
    Panel, Tool, bar, commands,
    layout::{self, Item, MAX_HEIGHT, MIN_HEIGHT, Place, Which},
};
use crate::RustGisApp;
use crate::widgets::flat_icon_button;
use egui::Ui;

pub(super) fn icon(ui: &mut Ui, name: &str, title: &str, hint: &str, active: bool, why: Option<&str>) -> bool {
    let enabled = why.is_none();
    let response = ui.add_enabled(enabled, egui::Button::new("").selected(active).min_size(egui::vec2(34., 34.)));
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, title));
    let ink = if enabled { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
    crate::icons::paint(ui.painter(), response.rect.shrink(7.), name, ink, ui.visuals().selection.stroke.color);
    let refused = why.map(|why| format!("{title}\n{why}")).unwrap_or_default();
    response.on_hover_text(hint).on_disabled_hover_text(refused).clicked()
}

pub(super) fn menus(p: &mut Panel, ui: &mut Ui) {
    use egui::containers::menu::{MenuButton, MenuConfig};
    let config = MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    MenuButton::new(tl!("Tools")).config(config.clone()).ui(ui, |ui| tools(p, ui, true));
    MenuButton::new(tl!("Panels")).config(config.clone()).ui(ui, |ui| panels(p, ui, true));
    MenuButton::new(tl!("Layouts")).config(config).ui(ui, |ui| layouts(p, ui));
}

/// The arrangements kept by name, and the toolbar's own switches.
fn layouts(p: &mut Panel, ui: &mut Ui) {
    let (mut show, mut delete) = (None, None);
    for (i, (name, _)) in p.layout.saved.iter().enumerate() {
        ui.horizontal(|ui| {
            let gone = crate::i18n::fmt("Delete layout {name}", &[("name", name)]);
            if flat_icon_button(ui, "delete", &gone, &gone, true).clicked() {
                delete = Some(i);
            }
            if ui.button(name).clicked() {
                show = Some(name.clone());
            }
        });
    }
    if p.layout.saved.is_empty() {
        ui.weak(tl!("Save the open panels and their places under a name."));
    }
    if let Some(name) = show {
        p.arrange(Some(&name));
        ui.close();
    }
    if let Some(i) = delete {
        p.layout.saved.remove(i);
    }
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut p.layout.name).hint_text(tl!("Layout name")).desired_width(130.));
        if ui.button(tl!("Save layout")).clicked() {
            let name = std::mem::take(&mut p.layout.name);
            if let Err(why) = p.layout.save_as(&name) {
                p.message = tl!(why).into();
            }
        }
    });
    if ui.button(tl!("Reset layout")).clicked() {
        p.arrange(None);
        ui.close();
    }
    if p.layout.foreign {
        ui.weak(tl!("This arrangement was saved by another version. Changes last until you quit, unless you reset the layout."));
    }
    ui.separator();
    ui.checkbox(&mut p.bar.shown, tl!("Show toolbar"));
    if ui.button(tl!("Customize toolbar…")).clicked() {
        p.bar.editing = true;
        ui.close();
    }
}

fn toggle(ui: &mut Ui, in_menu: bool, name: &str, title: &str, mut active: bool, why: Option<&str>) -> bool {
    if !in_menu {
        return icon(ui, name, title, title, active, why);
    }
    ui.add_enabled(why.is_none(), egui::Checkbox::new(&mut active, title)).on_disabled_hover_text(why.unwrap_or_default()).changed()
}

impl Panel {
    /// Whether what `action` switches on is on: its button is drawn pressed.
    pub(super) fn shows(&self, action: &str) -> bool {
        match action {
            "select" => self.tool == Tool::Select,
            "draw" => matches!(self.tool, Tool::Draw | Tool::Extend(_)),
            "point" => self.tool == Tool::Point,
            "polygon" => self.tool == Tool::Area,
            "snap" => self.snap,
            "changes" => self.changes_open,
            "changeset" => self.publish.open,
            "stops" => self.stops.is_some(),
            _ => action.strip_prefix("panel.").and_then(Which::from_key).is_some_and(|w| self.is_open(w)),
        }
    }

    /// Whether the inspector's contents, and with them the message, are drawn. Only the dock folds
    /// a panel: elsewhere it shows its contents.
    fn inspector_read(&self) -> bool {
        let folded = self.layout.items.iter().any(|i| i.which == Which::Object && i.place == Place::Dock && i.folded);
        self.needs_inspector() || !(self.inspector_hidden || folded)
    }

    /// The object inspector holds the question or the progress the mapper has to see.
    pub(super) fn needs_inspector(&self) -> bool {
        self.occupied() || self.basic.request.is_some()
    }

    /// An edit, a review or a job under way: other panels wait for it.
    pub(super) fn occupied(&self) -> bool {
        self.busy()
            || self.confirm
            || self.publish.reviewing()
            || self.incoming.is_some()
            || self.review.is_some()
            || self.basic.pending()
            || self.operation.is_some()
            || self.proposed.is_some()
            || !self.vertices.is_empty()
    }
}

fn tools(p: &mut Panel, ui: &mut Ui, in_menu: bool) {
    for cmd in commands::tools(p.profile) {
        let checked = p.shows(cmd.action);
        let why = p.why_not(cmd.action).map(crate::i18n::t);
        let title = tl!(cmd.title);
        let clicked = if in_menu && cmd.action != "snap" {
            let row = ui.add_enabled_ui(why.is_none(), |ui| crate::widgets::choice_row(ui, checked, title)).inner;
            let picked = row.on_disabled_hover_text(why.unwrap_or_default()).clicked();
            if picked {
                ui.close();
            }
            picked
        } else {
            toggle(ui, in_menu, cmd.icon, title, checked, why)
        };
        if clicked {
            let _ = p.act(cmd.action, [0.; 4]);
            p.set_open(Which::Object, true);
        }
    }
}

fn panels(p: &mut Panel, ui: &mut Ui, in_menu: bool) {
    for which in Which::ALL {
        let lock =
            (which == Which::Object && p.needs_inspector()).then_some(tl!("Finish the current operation before hiding the inspector."));
        let open = p.is_open(which);
        if toggle(ui, in_menu, which.icon(), which.title(), open, lock) {
            p.set_open(which, !open);
        }
    }
}

fn rail(app: &mut RustGisApp, ui: &mut Ui) {
    tools(&mut app.osm_editor, ui, false);
    ui.separator();
    panels(&mut app.osm_editor, ui, false);
    ui.separator();
    let back = tl!("Return to GIS and keep the working copy open");
    if icon(ui, "back", back, back, false, None) {
        super::leave(app);
        app.ui.tab = crate::ribbon::TABS[0].into();
    }
}

/// What the mapper asked of a panel through its heading or its lower edge.
enum Ask {
    Open(bool),
    Fold,
    Place(Place),
    Step(bool),
    Height(Option<f32>),
    /// Another panel was dropped before or after this one.
    Drop(Which, bool),
}

/// The panel being dragged by its heading.
struct Dragged(Which);

fn heading(ui: &mut Ui, item: &Item, locked: bool, ask: &mut Option<Ask>) {
    let name = item.which.heading();
    ui.horizontal(|ui| {
        if item.place == Place::Dock {
            let (arrow, title) = if item.folded { ("chevron_right", tl!("Expand panel")) } else { ("chevron_down", tl!("Collapse panel")) };
            if flat_icon_button(ui, arrow, title, title, true).clicked() {
                *ask = Some(Ask::Fold);
            }
        }
        if item.place != Place::Float {
            let title = ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate().sense(egui::Sense::drag()));
            title.dnd_set_drag_payload(Dragged(item.which));
            title.on_hover_cursor(egui::CursorIcon::Grab).on_hover_text(tl!("Drag to reorder"));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close = tl!("Close panel");
            if item.place != Place::Float && flat_icon_button(ui, "close", close, close, !locked).clicked() && !locked {
                *ask = Some(Ask::Open(false));
            }
            let more = flat_icon_button(ui, "dropdown", tl!("Panel options"), tl!("Panel options"), true);
            egui::Popup::menu(&more).show(|ui| {
                if item.place != Place::Float {
                    for (up, title) in [(true, tl!("Move before")), (false, tl!("Move after"))] {
                        if ui.button(title).clicked() {
                            *ask = Some(Ask::Step(up));
                            ui.close();
                        }
                    }
                    ui.separator();
                }
                for (place, title) in [
                    (Place::Dock, tl!("Dock on the right")),
                    (Place::Below, tl!("Dock below the map")),
                    (Place::Float, tl!("Float over the map")),
                ] {
                    if place != item.place && ui.button(title).clicked() {
                        *ask = Some(Ask::Place(place));
                        ui.close();
                    }
                }
            });
        });
    });
}

/// The lower edge of a docked panel: dragged to give it a height, double-clicked to share the
/// dock again.
fn edge(ui: &mut Ui, height: f32, ask: &mut Option<Ask>) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.), egui::Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Resize panel")));
    let stroke = if response.hovered() || response.dragged() {
        ui.visuals().widgets.hovered.fg_stroke
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
    if response.double_clicked() {
        *ask = Some(Ask::Height(None));
    } else if response.dragged() {
        *ask = Some(Ask::Height(Some((height + response.drag_delta().y).clamp(MIN_HEIGHT, MAX_HEIGHT))));
    }
    response.on_hover_cursor(egui::CursorIcon::ResizeVertical);
}

/// Whether `part` of the workspace was not drawn in the frame before.
fn fresh(ctx: &egui::Context, part: &str) -> bool {
    let frame = ctx.cumulative_frame_nr();
    let last = ctx.data_mut(|d| std::mem::replace(d.get_temp_mut_or(egui::Id::unique(("osm-drawn", part)), 0), frame));
    last + 1 < frame
}

fn section(ui: &mut Ui, item: &Item, room: f32, locked: bool, new_dock: bool, body: impl FnOnce(&mut Ui)) -> Option<Ask> {
    let mut ask = None;
    let whole = ui.push_id(("osm-panel", item.which.key()), |ui| {
        // Scroll the stack to a panel opened in it, leaving each panel's own scroll position intact.
        if fresh(ui.ctx(), item.which.key()) && item.place == Place::Dock && !new_dock {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        heading(ui, item, locked, &mut ask);
        if item.folded && item.place == Place::Dock {
            ui.separator();
            return;
        }
        let height = item.height.filter(|_| item.place == Place::Dock);
        // What is scrolled is drawn a little past its edges, which must not lie on what is there.
        ui.add_space(4.);
        // A height the mapper chose is kept; the others shrink to what they hold.
        let shown = egui::ScrollArea::both()
            .auto_shrink([false, item.place == Place::Dock && height.is_none()])
            .max_height(height.unwrap_or(room))
            // Its share even below the visible part of the dock, where egui would give it less.
            .min_scrolled_height(height.unwrap_or(room))
            .show(ui, body);
        if item.place == Place::Dock {
            ui.data_mut(|d| d.insert_temp(content_id(item.which), shown.content_size.y));
            ui.add_space(4.);
            edge(ui, shown.inner_rect.height(), &mut ask);
        }
    });
    let response = whole.response;
    if let Some(dragged) = response.dnd_hover_payload::<Dragged>()
        && dragged.0 != item.which
    {
        let sideways = item.place == Place::Below;
        let at = ui.input(|i| i.pointer.hover_pos()).unwrap_or(response.rect.min);
        let after = if sideways { at.x > response.rect.center().x } else { at.y > response.rect.center().y };
        let stroke = egui::Stroke::new(3., ui.visuals().selection.stroke.color);
        let r = response.rect;
        if sideways {
            ui.painter().vline(if after { r.right() } else { r.left() }, r.y_range(), stroke);
        } else {
            ui.painter().hline(r.x_range(), if after { r.bottom() } else { r.top() }, stroke);
        }
        if let Some(dropped) = response.dnd_release_payload::<Dragged>() {
            ask = Some(Ask::Drop(dropped.0, after));
        }
    }
    ask
}

fn answer(p: &mut Panel, which: Which, ask: Ask) {
    match ask {
        Ask::Open(open) => p.set_open(which, open),
        Ask::Step(up) => p.layout.step(which, up),
        Ask::Drop(dragged, after) => {
            let place = p.layout.item(which).map(|i| i.place);
            if let (Some(item), Some(place)) = (p.layout.item(dragged), place) {
                item.place = place;
            }
            if let Some(at) = p.layout.items.iter().position(|i| i.which == which) {
                p.layout.reorder(dragged, at + usize::from(after));
            }
        }
        Ask::Fold | Ask::Place(_) | Ask::Height(_) => {
            let Some(item) = p.layout.item(which) else { return };
            match ask {
                Ask::Fold => item.folded = !item.folded,
                Ask::Place(place) => item.place = place,
                Ask::Height(height) => item.height = height,
                _ => {}
            }
        }
    }
}

fn content(app: &mut RustGisApp, ui: &mut Ui, which: Which) {
    let ctx = ui.ctx().clone();
    let p = &mut app.osm_editor;
    let Some(id) = p.id else { return };
    let waits = matches!(which, Which::Tags | Which::Relation | Which::Transit | Which::Validation | Which::Changes);
    if waits && p.occupied() {
        ui.weak(tl!("Finish the current operation first."));
        return;
    }
    match which {
        Which::Object => p.inspector(ui, &ctx, id),
        Which::Tags => p.tags_panel(ui, id),
        Which::Relation => p.relation_panel(ui, id),
        Which::Transit => p.transit_panel(ui, &ctx, id),
        Which::Validation => p.validation_panel(ui, &ctx),
        Which::Changes => p.changes_panel(ui),
        Which::Styles => p.style_controls(&ctx, ui),
        Which::Background | Which::Photos => {
            let mut background = std::mem::take(&mut p.imagery);
            if which == Which::Background {
                background.controls(app, ui);
            } else {
                background.street.controls(app, ui);
            }
            app.osm_editor.imagery = background;
        }
    }
}

/// Where the height of a panel's contents is kept from one frame to the next.
fn content_id(which: Which) -> egui::Id {
    egui::Id::unique(("osm-panel-content", which.key()))
}

/// Shares `height` among contents that ask for `wanted`: those that need less than an even share
/// leave the rest to the others. When that would leave one less than `least`, each gets what it
/// asks for and the dock alone scrolls, not a panel inside it.
fn shares(height: f32, wanted: &[f32], least: f32) -> Vec<f32> {
    let mut order: Vec<usize> = (0..wanted.len()).collect();
    order.sort_by(|a, b| wanted[*a].total_cmp(&wanted[*b]));
    let mut given = wanted.to_vec();
    let mut left = height;
    for (done, i) in order.into_iter().enumerate() {
        let share = left / (wanted.len() - done) as f32;
        if wanted[i] > share && share < least {
            return wanted.to_vec();
        }
        given[i] = wanted[i].min(share);
        left -= given[i];
    }
    given
}

fn dock(app: &mut RustGisApp, ui: &mut Ui, items: &[Item], height: f32) {
    // A heading, the edge and the space around them.
    const FRAME: f32 = 54.;
    let open = |i: &&Item| !i.folded;
    let wanted: Vec<f32> = items
        .iter()
        .filter(open)
        .map(|i| i.height.or_else(|| ui.data(|d| d.get_temp(content_id(i.which)))).unwrap_or(MAX_HEIGHT))
        .collect();
    // Come into view whole, the dock starts at its first panel.
    let new_dock = fresh(ui.ctx(), "dock");
    let mut rooms = shares(height - FRAME * items.len() as f32, &wanted, 100.).into_iter();
    for item in items {
        // Discarding the copy in one panel leaves nothing for the next.
        if !app.osm_editor.active() {
            return;
        }
        let locked = item.which == Which::Object && app.osm_editor.needs_inspector();
        let room = if item.folded { 0. } else { rooms.next().unwrap_or(MAX_HEIGHT) };
        if let Some(ask) = section(ui, item, room, locked, new_dock, |ui| content(app, ui, item.which)) {
            answer(&mut app.osm_editor, item.which, ask);
        }
    }
}

fn float(app: &mut RustGisApp, ctx: &egui::Context, item: &Item) {
    let locked = item.which == Which::Object && app.osm_editor.needs_inspector();
    let (mut open, mut ask) = (true, None);
    let window = egui::Window::new(item.which.heading())
        .id(egui::Id::unique(("osm-float", item.which.key())))
        .default_pos(ctx.content_rect().center() - egui::vec2(180., 180.))
        .default_size(egui::vec2(380., 360.))
        .scroll([true, true]);
    // The question the inspector asks can't be closed away.
    let window = if locked { window } else { window.open(&mut open) };
    window.show(ctx, |ui| {
        heading(ui, item, locked, &mut ask);
        content(app, ui, item.which);
    });
    if !open {
        ask = Some(Ask::Open(false));
    }
    if let Some(ask) = ask {
        answer(&mut app.osm_editor, item.which, ask);
    }
}

pub(crate) fn show(app: &mut RustGisApp, ui: &mut Ui) {
    bar::show(app, ui);
    if !app.osm_editor.active() {
        return;
    }
    egui::Panel::left("osm_tools").exact_size(48.).resizable(false).show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| rail(app, ui));
    });
    let p = &mut app.osm_editor;
    if !p.active() {
        return;
    }
    p.follow_layout();
    // A question is seen even with the inspector closed, which stays closed after it.
    let asks = p.needs_inspector();
    let held = |i: &Item| asks && i.which == Which::Object;
    let open: Vec<Item> =
        p.layout.items.iter().filter(|i| i.open || held(i)).map(|i| Item { folded: i.folded && !held(i), ..i.clone() }).collect();
    let at = |place| open.iter().filter(|i| i.place == place).cloned().collect::<Vec<_>>();
    let (docked, below) = (at(Place::Dock), at(Place::Below));
    if !docked.is_empty() {
        let max = (ui.available_width() * 0.55).clamp(170., 720.);
        egui::Panel::right("osm_dock").default_size(390_f32.min(max)).size_range(260_f32.min(max)..=max).resizable(true).show(ui, |ui| {
            let height = ui.available_height();
            egui::ScrollArea::vertical().show(ui, |ui| dock(app, ui, &docked, height));
        });
    }
    // What an action answered is read in the inspector. With that closed or folded, it still has to be seen.
    if app.osm_editor.active() && !app.osm_editor.message.is_empty() && !app.osm_editor.inspector_read() {
        egui::Panel::bottom("osm_message").resizable(false).show(ui, |ui| {
            ui.horizontal(|ui| {
                if flat_icon_button(ui, "close", tl!("Dismiss"), tl!("Dismiss"), true).clicked() {
                    app.osm_editor.message.clear();
                }
                ui.add(egui::Label::new(&app.osm_editor.message).truncate()).on_hover_text(&app.osm_editor.message);
            });
        });
    }
    if app.osm_editor.active() && !below.is_empty() {
        let max = (ui.available_height() * 0.6).clamp(120., 700.);
        egui::Panel::bottom("osm_below").default_size(230_f32.min(max)).size_range(110_f32.min(max)..=max).resizable(true).show(ui, |ui| {
            let room = (ui.available_height() - 34.).max(60.);
            ui.columns(below.len(), |columns| {
                for (ui, item) in columns.iter_mut().zip(&below) {
                    if !app.osm_editor.active() {
                        return;
                    }
                    let locked = item.which == Which::Object && app.osm_editor.needs_inspector();
                    if let Some(ask) = section(ui, item, room, locked, false, |ui| content(app, ui, item.which)) {
                        answer(&mut app.osm_editor, item.which, ask);
                    }
                }
            });
        });
    }
    let ctx = ui.ctx().clone();
    for item in open.iter().filter(|i| i.place == Place::Float) {
        if app.osm_editor.active() {
            float(app, &ctx, item);
        }
    }
    // Not at every step of a drag.
    if app.osm_editor.active() && !ctx.input(|i| i.pointer.any_down()) {
        if let Some(text) = app.osm_editor.layout.changed() {
            app.save_pref(layout::PREF, &text);
        }
        if let Some(text) = app.osm_editor.bar.changed() {
            app.save_pref(bar::PREF, &text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn changing_drawing_tools_discards_only_unconsumed_geometry_requests() -> Result<(), String> {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object":"way -2","text":include_str!("../../../data/src/osm/walk.osm")}))?;
        p.act("id", [0.; 4])?;
        for action in ["draw", "point", "polygon"] {
            p.basic.request = Some("Reverse");
            p.act("snap", [0.; 4])?;
            assert_eq!(p.basic.request, Some("Reverse"));
            p.act(action, [0.; 4])?;
            assert!(!p.needs_inspector());
            p.act("select", [0.; 4])?;
            assert_eq!(p.basic.request, None);
        }
        Ok(())
    }

    #[test]
    fn panels_stays_open_for_multiple_visibility_changes() {
        let mut h = Harness::builder().with_size(egui::vec2(600., 400.)).build_ui_state(|ui, p| menus(p, ui), Panel::default());
        h.run_steps(3);
        h.get_by_label("Panels").click();
        h.run_steps(4);
        for title in ["Object inspector", "MapCSS styles"] {
            h.get_by_label(title).click();
            h.run_steps(4);
            assert!(h.query_by_label(title).is_some());
        }
        assert!(h.state().inspector_hidden && h.state().styles.open);
    }

    fn app(object: &str) -> Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let text = include_str!("../../../data/src/osm/walk.osm");
        h.state_mut().run("ui.osmTags", serde_json::json!({"object": object, "text": text})).unwrap();
        h.run_steps(5);
        h
    }

    /// Each panel is drawn in each place, and its own options move it there.
    #[test]
    fn a_panel_moves_between_the_dock_the_map_and_a_window() {
        let mut h = app("relation -1");
        for which in Which::ALL {
            for other in Which::ALL {
                h.state_mut().osm_editor.set_open(other, other == which);
            }
            for place in [Place::Below, Place::Float, Place::Dock] {
                answer(&mut h.state_mut().osm_editor, which, Ask::Place(place));
                h.run_steps(4);
                assert!(h.query_all_by_label(which.heading()).next().is_some(), "{which:?} {place:?}");
                assert!(h.state().osm_editor.is_open(which), "{which:?} stays open {place:?}");
            }
        }
        for which in Which::ALL {
            h.state_mut().osm_editor.set_open(which, which == Which::Tags);
        }
        h.run_steps(3);
        h.get_by_label("Panel options").click();
        h.run_steps(3);
        h.get_by_label("Float over the map").click();
        h.run_steps(3);
        assert_eq!(h.state_mut().osm_editor.layout.item(Which::Tags).map(|i| i.place), Some(Place::Float));
    }

    #[test]
    fn the_dock_is_shared_by_need() {
        assert_eq!(shares(600., &[100., 900., 900.], 100.), [100., 250., 250.]);
        assert_eq!(shares(600., &[200., 150., 100.], 100.), [200., 150., 100.]);
        assert_eq!(shares(150., &[900., 50.], 110.), [900., 50.]);
        assert!(shares(100., &[], 100.).is_empty());
    }

    #[test]
    fn a_message_is_seen_with_the_inspector_closed() {
        let mut h = app("way -2");
        for folded in [false, true] {
            h.state_mut().osm_editor.set_open(Which::Object, folded);
            if let Some(item) = h.state_mut().osm_editor.layout.item(Which::Object) {
                item.folded = folded;
            }
            h.state_mut().osm_editor.message = "Something to read".into();
            h.run_steps(3);
            assert!(h.query_by_label("Something to read").is_some(), "folded: {folded}");
            h.get_by_label("Dismiss").click();
            h.run_steps(3);
            assert!(h.query_by_label("Something to read").is_none());
        }
        // Still folded, but moved to where its contents show: the message is there, once.
        for place in [Place::Below, Place::Float] {
            answer(&mut h.state_mut().osm_editor, Which::Object, Ask::Place(place));
            h.state_mut().osm_editor.message = "Something to read".into();
            h.run_steps(3);
            assert_eq!(h.query_all_by_label("Something to read").count(), 1, "{place:?}");
        }
        // The transit panel doesn't repeat what is shown below the map.
        h.state_mut().osm_editor.set_open(Which::Object, false);
        h.state_mut().osm_editor.set_open(Which::Transit, true);
        h.run_steps(3);
        assert_eq!(h.query_all_by_label("Something to read").count(), 1);
    }

    /// Toolbar buttons run what the menus run, and say why they can't.
    #[test]
    fn toolbar_actions_edit_the_selection() {
        let mut h = app("way -2");
        let run = |h: &mut Harness<'static, RustGisApp>, action: &str| {
            let done = h.state_mut().run("ui.osmAction", serde_json::json!({"action": action})).map(|_| ());
            h.run_steps(4);
            done.map_err(|e| e.to_string())
        };
        assert!(run(&mut h, "preset.Bus stop").is_err(), "a way is no bus stop");
        assert!(run(&mut h, "preset.Steps").is_err(), "the way already is a footway");
        assert!(run(&mut h, "geo.Nothing").is_err() && run(&mut h, "panel.nothing").is_err() && run(&mut h, "preset.nothing").is_err());
        run(&mut h, "panel.transit").unwrap();
        assert!(h.state().osm_editor.is_open(Which::Transit));
        run(&mut h, "geo.Reverse").unwrap();
        assert!(h.state().osm_editor.review.is_some());
        // The review holds the inspector and the other edits back, not the other panels.
        assert!(run(&mut h, "panel.object").is_err() && run(&mut h, "geo.Split").is_err());
        run(&mut h, "panel.transit").unwrap();
        assert!(!h.state().osm_editor.is_open(Which::Transit));
    }

    /// The arrangement is written once it changes, and read by the next start.
    #[test]
    fn the_arrangement_reaches_the_preferences() {
        use std::sync::{Arc, Mutex};
        let saved = Arc::new(Mutex::new(std::collections::BTreeMap::<String, String>::new()));
        let mut h = app("way -2");
        let sink = saved.clone();
        h.state_mut().services.save_pref =
            Some(Box::new(move |key: &str, value: &str| drop(sink.lock().map(|mut s| s.insert(key.into(), value.into())))));
        h.run_steps(3);
        assert!(saved.lock().unwrap().is_empty(), "nothing changed yet");
        h.state_mut().osm_editor.set_open(Which::Transit, true);
        h.state_mut().osm_editor.bar.shown = false;
        h.run_steps(3);
        let prefs = saved.lock().unwrap().clone();
        let mut next = Panel::default();
        next.load_workspace(|key| prefs.get(key).cloned());
        next.follow_layout();
        assert!(next.is_open(Which::Transit) && !next.bar.shown);
    }
}
