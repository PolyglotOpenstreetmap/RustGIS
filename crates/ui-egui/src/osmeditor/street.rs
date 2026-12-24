//! Connect the street imagery viewer to the desktop map and editing tools.
use crate::{RustGisApp, mapview};
use rustgis_engine::geom::Coord;
use rustgis_horizontal_imagery::viewer::MapView;
pub(super) use rustgis_horizontal_imagery::viewer::Viewer;

impl super::Panel {
    pub(crate) fn open_street(&mut self) {
        self.imagery.street.open = true;
    }
}

pub(crate) fn show_street(app: &mut RustGisApp, ui: &mut egui::Ui, rect: egui::Rect, resp: &egui::Response) -> bool {
    if !app.osm_editor.imagery.street.open {
        return false;
    }
    let mut viewer = std::mem::take(&mut app.osm_editor.imagery.street);
    if !app.osm_editor.active() {
        viewer.show(app, ui, rect);
    }
    let clicked = viewer.coverage(app, ui, rect, resp);
    app.osm_editor.imagery.street = viewer;
    clicked
}

impl MapView for RustGisApp {
    fn center(&self) -> Option<Coord> {
        let map = self.session.map();
        map.to_lonlat(map.camera.center)
    }

    fn project(&self, rect: egui::Rect, position: Coord) -> Option<egui::Pos2> {
        mapview::lonlat_to_screen(self, rect, position)
    }

    fn follow(&mut self, position: Coord, time: f64) {
        mapview::follow(self, position, time);
    }

    fn supports_photo_picking(&self) -> bool {
        self.osm_editor.active()
    }

    fn can_pick_photo(&self) -> bool {
        let panel = &self.osm_editor;
        panel.tool == super::Tool::Select && !panel.basic.pending() && panel.proposed.is_none() && panel.operation.is_none()
    }

    fn translate(text: &str) -> &str {
        crate::i18n::t(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::{Value, json};

    #[test]
    fn street_command_brings_the_viewer_into_view() {
        let mut app = RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        app.run("layout.new", json!({"name":"Street test"})).unwrap();
        let layouts = app.session.project.layouts.len();
        let mut h = Harness::builder().with_size(egui::vec2(1280., 800.)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let mut open_from = |view: &str, switch: fn(&mut RustGisApp)| {
            h.state_mut().osm_editor.imagery.street.open = false;
            switch(h.state_mut());
            h.run_steps(3);
            assert!(h.query_by_label("View nearby photos").is_none());
            h.state_mut().run("ui.streetImagery", Value::Null).unwrap();
            h.run_steps(5);
            assert!(h.query_by_label("View nearby photos").is_some(), "{view}");
        };
        open_from("layout", |app| assert!(app.session.active_layout.is_some()));
        open_from("catalog", |app| app.ws.catalog_view = true);
        open_from("model", |app| {
            app.mb.open = true;
            app.mb.active = true;
        });
        assert!(h.state().mb.open);
        assert_eq!(h.state().session.project.layouts.len(), layouts);
    }

    #[test]
    fn street_command_leaves_detached_layout_open() {
        let mut app = RustGisApp::with_sample();
        app.run("layout.new", json!({"name":"Detached"})).unwrap();
        crate::detach::restore(&mut app, Some(r#"{"layout":{"out":true,"x":40,"y":60,"w":800,"h":600}}"#));
        assert!(crate::layoutview::detached(&app));
        app.run("ui.streetImagery", Value::Null).unwrap();
        assert!(app.session.active_layout.is_some() && crate::layoutview::detached(&app));
        assert!(app.osm_editor.imagery.street.open);
    }
}
