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
