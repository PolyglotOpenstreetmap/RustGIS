//! The working copy as a view of its own beside the maps. The canvas is drawn with the active
//! map's camera, so that camera is put aside while the copy is in view and put back when it leaves.
use super::*;
use crate::RustGisApp;
use rustgis_engine::map::{Camera, Map, Projection};

/// Where the working copy stands among the views. Closing the copy keeps the map's camera that was
/// put aside, so it is still put back.
#[derive(Clone, Default)]
pub(super) struct State {
    /// The copy's tab is the one in view.
    pub(super) shown: bool,
    /// Asked to come into view by the panel, which can't reach the other views itself.
    pub(super) raise: bool,
    /// The map the copy is drawn over. Another map coming into view puts the copy out of it.
    map: u64,
    /// That map's own camera while the copy is in view, with the projection it was taken under:
    /// a camera's centre and scale are in its projection's units.
    parked: Option<(Camera, Projection)>,
    /// The copy's camera while it is out of view, good for the same map in the same projection only.
    camera: Option<(Camera, Projection)>,
}

impl State {
    /// The state left by a copy that was closed: out of view, with nothing of its own kept.
    pub(super) fn closed(&self) -> Self {
        Self { map: self.map, parked: self.parked.clone(), ..Default::default() }
    }
}

/// Gives `map` back the `camera` put aside under `projection`. Under another projection now, it is
/// carried over as the map's own switch of projection carries a camera: same centre, same ground
/// scale. The bookmarks were carried when the projection changed, and stay as they are.
fn restore(map: &mut Map, camera: Camera, projection: Projection) {
    if map.projection == projection {
        map.camera = camera;
        return;
    }
    let now = std::mem::replace(&mut map.projection, projection);
    let marks = std::mem::take(&mut map.bookmarks);
    map.camera = camera;
    map.set_projection(now);
    map.bookmarks = marks;
}

impl Panel {
    /// Whether a working copy is open, in view or not: it has a view tab then.
    pub(crate) fn open(&self) -> bool {
        self.editor.is_some()
    }

    /// Whether the working copy is the view shown: the canvas takes the map's place then.
    pub(crate) fn active(&self) -> bool {
        self.editor.is_some() && self.view.shown
    }

    /// Shows the panel and asks for the copy's view, where its prompts and results are read.
    pub(super) fn reveal(&mut self) {
        self.visible = true;
        self.view.raise = true;
    }
}

/// Exchanges the cameras when the copy came into view or left it.
fn settle(app: &mut RustGisApp) {
    let here = app.session.map().instance_id();
    let open = app.osm_editor.editor.is_some();
    let view = &mut app.osm_editor.view;
    match (view.shown, view.parked.take()) {
        (true, None) => {
            let (own, same) = (view.camera.take(), view.map == here);
            view.map = here;
            let map = app.session.map_mut();
            view.parked = Some((map.camera, map.projection.clone()));
            match own {
                Some((camera, projection)) if same && projection == map.projection => map.camera = camera,
                // A camera kept over another map, or under another projection, is in other
                // coordinates: fit the data again, to the extent its opening found.
                Some(_) => app.osm_editor.extent = app.osm_editor.home,
                // The first time, the copy starts from the map's view, or the extent it was opened with.
                None => {}
            }
        }
        (false, Some((camera, projection))) => {
            // The map it was drawn over, which may no longer be the one in view, or there at all.
            let map = view.map;
            if let Some(map) = app.session.project.maps.iter_mut().find(|m| m.instance_id() == map) {
                view.camera = open.then(|| (map.camera, map.projection.clone()));
                restore(map, camera, projection);
            }
            // A fit still waiting was for the copy's view: it must not move the map's camera.
            app.osm_editor.extent = None;
        }
        (_, parked) => view.parked = parked,
    }
}

/// Each frame, before the ribbon and the views are drawn: the copy leaves the view when another one took it (a
/// layout, Model Designer, the catalog, another map), and comes into it when the panel asked.
pub(crate) fn follow_view(app: &mut RustGisApp) {
    let layout = app.session.active_layout.is_some() && !crate::layoutview::detached(app);
    let here = app.session.map().instance_id();
    let open = app.osm_editor.open();
    let raise = std::mem::take(&mut app.osm_editor.view.raise) && open;
    let view = &mut app.osm_editor.view;
    if !raise && view.shown && (app.mb.shown() || layout || app.ws.catalog_view || view.map != here || !open) {
        view.shown = false;
    }
    // Asked for over another map than the one it was drawn over: left first, so each map keeps its own camera.
    if raise && view.parked.is_some() && view.map != here {
        view.shown = false;
        settle(app);
    }
    if raise {
        app.mb.active = false;
        if layout {
            let _ = app.run("layout.close", Value::Null);
        }
        app.ws.catalog_view = false;
        app.osm_editor.view.shown = true;
        // The copy's controls are on its ribbon tab, as a layout's are on Publish.
        app.ui.tab = crate::ribbon::OSM_TAB.into();
    }
    settle(app);
}

/// Puts the copy out of view at once, for a map's tab that was clicked: the map is drawn with its
/// own camera in the same frame.
pub(crate) fn leave(app: &mut RustGisApp) {
    app.osm_editor.view.raise = false;
    app.osm_editor.view.shown = false;
    settle(app);
}

/// The map the copy is drawn over and that map's own camera, while the copy's camera stands in
/// for it: what a saved or recovered project holds for that map.
pub(crate) fn map_camera(app: &RustGisApp) -> Option<(u64, Camera, Projection)> {
    let view = &app.osm_editor.view;
    view.parked.clone().map(|(camera, projection)| (view.map, camera, projection))
}

/// A copy of the project, as saved, with the map under the working copy at its own camera.
pub(crate) fn with_map_camera(app: &RustGisApp, project: &mut rustgis_engine::Project) {
    if let Some((id, camera, projection)) = map_camera(app)
        && let Some(map) = project.maps.iter_mut().find(|m| m.instance_id() == id)
    {
        restore(map, camera, projection);
    }
}

/// The fit the copy's view waits for, taken by the map view when it draws the copy.
pub(crate) fn take_fit(app: &mut RustGisApp) -> Option<[f64; 4]> {
    if app.osm_editor.active() { app.osm_editor.extent.take() } else { None }
}

/// Whether a fit waits for a view that is shown or about to be: another frame draws it.
pub(crate) fn fit_pending(app: &RustGisApp) -> bool {
    app.osm_editor.extent.is_some() && (app.osm_editor.view.shown || app.osm_editor.view.raise)
}

/// The name on the working copy's view tab, when a copy is open.
pub(crate) fn tab_name(app: &RustGisApp) -> Option<&'static str> {
    app.osm_editor.open().then(|| tl!("OSM working copy"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::geom::Coord;

    #[test]
    fn explicit_gis_requests_park_the_copy_and_reveal_even_an_already_selected_pane() {
        use crate::RightPane;
        use serde_json::json;
        let mut app = RustGisApp::with_sample();
        app.start(&Default::default()).unwrap();
        app.run("ui.osmTags", json!({"object":"node 1","text":r#"<osm version="0.6"><node id="1" lat="50" lon="4"/></osm>"#})).unwrap();
        follow_view(&mut app);
        app.osm_editor.edit_for_test();
        let selection = app.osm_editor.id;
        for (command, pane) in [("ui.pane.geoprocessing", RightPane::Geoprocessing), ("ui.pane.diagnosticLog", RightPane::DiagnosticLog)] {
            app.ui.open_right(pane);
            app.osm_editor.reveal();
            app.run(command, Value::Null).unwrap();
            follow_view(&mut app);
            assert!(!app.osm_editor.active());
            assert_eq!(app.ui.right, Some(pane));
            app.run(command, Value::Null).unwrap();
            assert_ne!(app.ui.right, Some(pane));
            app.osm_editor.reveal();
            follow_view(&mut app);
        }
        app.run("ui.pane.diagnosticLog", json!({"close":true})).unwrap();
        assert!(app.run("table.open", json!({"layer":"missing layer"})).is_err());
        assert!(app.osm_editor.active());
        app.run("table.open", json!({"layer":"Cities"})).unwrap();
        assert!(app.session.table_layer.is_some() && !app.osm_editor.active());
        app.osm_editor.reveal();
        follow_view(&mut app);
        assert!(app.osm_editor.active() && app.osm_editor.needs_save());
        assert_eq!(app.osm_editor.id, selection);
    }

    /// A map's camera put aside under one projection comes back as that place under another,
    /// and work only asked for already keeps other work and sources out.
    #[test]
    fn a_parked_camera_follows_the_projection_and_queued_work_is_work() {
        let mut map = Map::new("m");
        map.camera.center = Coord::new(500_000.0, 6_000_000.0);
        map.camera.res = 100.0;
        let (parked, under) = (map.camera, map.projection.clone());
        // The projection changes while the copy's camera stands in, somewhere else.
        map.set_projection(Projection::Custom("robinson".into()));
        let carried = map.camera;
        map.camera.center = Coord::new(0.0, 0.0);
        map.camera.res = 5.0;
        let marks = map.bookmarks.len();
        restore(&mut map, parked, under);
        assert_eq!(map.projection, Projection::Custom("robinson".into()));
        assert!((map.camera.center.x - carried.center.x).abs() < 1e-6 && (map.camera.center.y - carried.center.y).abs() < 1e-6);
        assert!((map.camera.res - carried.res).abs() < 1e-9 && map.bookmarks.len() == marks);
        // Under the same projection it is put back as it was.
        restore(&mut map, carried, Projection::Custom("robinson".into()));
        assert_eq!(map.camera.center, carried.center);

        let mut panel = Panel { queued: Some(Queued::Save("out.osm".into())), ..Default::default() };
        assert!(panel.busy() && panel.holds_close());
        for action in ["open", "area", "session", "download", "close", "save"] {
            assert_eq!(panel.why_not(action), Some("An OSM operation is running."), "{action}");
        }
        // Asked for directly, a source leaves what is queued alone.
        assert!(panel.open_area([0.0; 4]) && panel.open_file(Some("other.osm".into()), [0.0; 4]) && panel.resume_dialog([0.0; 4]));
        assert!(matches!(&panel.queued, Some(Queued::Save(path)) if path == "out.osm"));
    }
}
