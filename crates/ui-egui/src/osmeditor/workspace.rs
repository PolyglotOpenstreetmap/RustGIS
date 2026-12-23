//! Desktop OSM workspace. The map keeps its usual camera and status bar.
//! Dock visibility is independent of the working copy and its undo history.
use super::{Panel, Tool, commands};
use crate::RustGisApp;
use egui::Ui;

fn icon(ui: &mut Ui, name: &str, title: &str, active: bool, why: Option<&str>) -> bool {
    let enabled = why.is_none();
    let response = ui.add_enabled(enabled, egui::Button::new("").selected(active).min_size(egui::vec2(34., 34.)));
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, title));
    let ink = if enabled { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
    crate::icons::paint(ui.painter(), response.rect.shrink(7.), name, ink, ui.visuals().selection.stroke.color);
    response.on_hover_text(title).on_disabled_hover_text(why.unwrap_or_default()).clicked()
}

fn control(ui: &mut Ui, in_menu: bool, name: &str, title: &str, active: bool, why: Option<&str>) -> bool {
    if !in_menu {
        return icon(ui, name, title, active, why);
    }
    let clicked =
        ui.add_enabled(why.is_none(), egui::Button::new(title).selected(active)).on_disabled_hover_text(why.unwrap_or_default()).clicked();
    if clicked {
        ui.close();
    }
    clicked
}

pub(super) fn tools(p: &mut Panel, ui: &mut Ui, in_menu: bool) {
    for cmd in commands::tools(p.profile) {
        let checked = match cmd.action {
            "select" => p.tool == Tool::Select,
            "draw" => matches!(p.tool, Tool::Draw | Tool::Extend(_)),
            "point" => p.tool == Tool::Point,
            "polygon" => p.tool == Tool::Area,
            _ => p.snap,
        };
        if control(ui, in_menu, cmd.icon, tl!(cmd.title), checked, p.why_not(cmd.action).map(crate::i18n::t)) {
            let _ = p.act(cmd.action, [0.; 4]);
            p.inspector_hidden = false;
        }
    }
}

pub(super) fn panels(p: &mut Panel, ui: &mut Ui, in_menu: bool) {
    let lock = p.needs_inspector().then_some(tl!("Finish the current operation before hiding the inspector."));
    if control(ui, in_menu, "table", tl!("Object inspector"), !p.inspector_hidden, lock) {
        p.inspector_hidden = !p.inspector_hidden;
    }
    for (name, title, open) in [
        ("history", tl!("Working copy changes"), &mut p.changes_open),
        ("basemap", tl!("Background and offsets"), &mut p.imagery.picker.expand),
        ("picture", tl!("Street imagery"), &mut p.imagery.street.open),
        ("symbology", tl!("MapCSS styles"), &mut p.styles.open),
    ] {
        if control(ui, in_menu, name, title, *open, None) {
            *open = !*open;
        }
    }
}

fn rail(app: &mut RustGisApp, ui: &mut Ui) {
    tools(&mut app.osm_editor, ui, false);
    ui.separator();
    panels(&mut app.osm_editor, ui, false);
    ui.separator();
    if icon(ui, "back", tl!("Return to GIS and keep the working copy open"), false, None) {
        super::leave(app);
        app.ui.tab = crate::ribbon::TABS[0].into();
    }
}

fn section(ui: &mut Ui, key: &str, title: &str, height: f32, closable: bool, body: impl FnOnce(&mut Ui)) -> bool {
    ui.push_id(key, |ui| {
        // Scroll the stack to a newly opened panel, leaving each panel's own scroll position intact.
        let frame = ui.ctx().cumulative_frame_nr();
        let seen = ui.scope_id().with("last_frame");
        let previous = ui.data_mut(|d| {
            let last = d.get_temp::<u64>(seen);
            d.insert_temp(seen, frame);
            last
        });
        if previous.is_none_or(|last| last + 1 < frame) {
            ui.scroll_to_cursor(Some(egui::Align::Min));
        }
        let mut close = false;
        ui.horizontal(|ui| {
            ui.strong(title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if closable {
                    close = crate::widgets::flat_icon_button(ui, "close", tl!("Close panel"), tl!("Close panel"), true).clicked();
                }
            });
        });
        egui::ScrollArea::both().auto_shrink([false, true]).max_height(height).show(ui, body);
        ui.separator();
        close
    })
    .inner
}

impl Panel {
    fn needs_inspector(&self) -> bool {
        self.busy()
            || self.stops.is_some()
            || self.confirm
            || self.publish.reviewing()
            || self.incoming.is_some()
            || self.review.is_some()
            || self.basic.request.is_some()
            || self.basic.pending()
            || self.operation.is_some()
            || self.proposed.is_some()
            || !self.vertices.is_empty()
    }
}

fn dock(app: &mut RustGisApp, ui: &mut Ui, height: f32) {
    let ctx = ui.ctx().clone();
    let p = &mut app.osm_editor;
    let count = [!p.inspector_hidden, p.changes_open, p.styles.open, p.imagery.picker.expand, p.imagery.street.open]
        .into_iter()
        .filter(|v| *v)
        .count();
    // Two panels can share a page. More panels scroll as a stack.
    let room = (height / count.clamp(1, 2) as f32 - 40.).max(150.);
    if !p.inspector_hidden
        && let Some(id) = p.id
    {
        let close = section(ui, "object", tl!("OSM object"), room, !p.needs_inspector(), |ui| p.inspector(ui, &ctx, id));
        if close && !p.needs_inspector() {
            p.inspector_hidden = true;
        }
    }
    if !p.active() {
        return;
    }
    if p.changes_open
        && section(ui, "changes", tl!("Working copy changes"), room, true, |ui| {
            if p.busy() || p.incoming.is_some() || p.publish.reviewing() {
                ui.weak(tl!("Finish the current operation first."));
            } else {
                p.changes_panel(ui);
            }
        })
    {
        p.changes_open = false;
    }
    let mut background = std::mem::take(&mut p.imagery);
    if background.picker.expand && section(ui, "background", tl!("OSM imagery"), room, true, |ui| background.controls(app, ui)) {
        background.picker.expand = false;
    }
    if background.street.open && section(ui, "photos", tl!("Street imagery"), room, true, |ui| background.street.show(app, ui)) {
        background.street.open = false;
    }
    app.osm_editor.imagery = background;
    let styles = &mut app.osm_editor.styles;
    if styles.open && section(ui, "styles", tl!("MapCSS styles"), room, true, |ui| styles.controls(&ctx, ui)) {
        styles.open = false;
    }
}

pub(crate) fn show(app: &mut RustGisApp, ui: &mut Ui) {
    egui::Panel::left("osm_tools").exact_size(48.).resizable(false).show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| rail(app, ui));
    });
    let p = &mut app.osm_editor;
    if !p.active() {
        return;
    }
    if p.needs_inspector() {
        p.inspector_hidden = false;
    }
    if p.inspector_hidden && !p.changes_open && !p.imagery.picker.expand && !p.imagery.street.open && !p.styles.open {
        return;
    }
    let max = (ui.available_width() * 0.55).clamp(170., 720.);
    egui::Panel::right("osm_dock").default_size(390_f32.min(max)).size_range(260_f32.min(max)..=max).resizable(true).show(ui, |ui| {
        let height = ui.available_height();
        egui::ScrollArea::vertical().show(ui, |ui| dock(app, ui, height));
    });
}
