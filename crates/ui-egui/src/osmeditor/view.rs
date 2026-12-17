//! The working copy as a view of its own beside the maps. The canvas is drawn with the active
//! map's camera, so that camera is put aside while the copy is in view and put back when it leaves.
use super::*;
use crate::RustGisApp;
use rustgis_engine::map::Camera;

/// Where the working copy stands among the views. Closing the copy keeps the map's camera that was
/// put aside, so it is still put back.
#[derive(Clone, Copy, Default)]
pub(super) struct State {
    /// The copy's tab is the one in view.
    pub(super) shown: bool,
    /// Asked to come into view by the panel, which can't reach the other views itself.
    pub(super) raise: bool,
    /// The map the copy is drawn over. Another map coming into view puts the copy out of it.
    map: u64,
    /// That map's own camera while the copy is in view.
    parked: Option<Camera>,
    /// The copy's camera while it is out of view, good for the same map only.
    camera: Option<Camera>,
}

impl State {
    /// The state left by a copy that was closed: out of view, with nothing of its own kept.
    pub(super) fn closed(self) -> Self {
        Self { map: self.map, parked: self.parked, ..Default::default() }
    }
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
    match (view.shown, view.parked) {
        (true, None) => {
            let (own, same) = (view.camera.take(), view.map == here);
            view.map = here;
            let map = app.session.map_mut();
            view.parked = Some(map.camera);
            match own {
                Some(camera) if same => map.camera = camera,
                // A camera kept over another map is in that map's coordinates: fit the data again.
                Some(_) => app.osm_editor.extent = app.osm_editor.editor.as_deref().and_then(files::bounds),
                // The first time, the copy starts from the map's view, or the extent it was opened with.
                None => {}
            }
        }
        (false, Some(parked)) => {
            view.parked = None;
            // The map it was drawn over, which may no longer be the one in view, or there at all.
            let map = view.map;
            if let Some(map) = app.session.project.maps.iter_mut().find(|m| m.instance_id() == map) {
                view.camera = open.then_some(map.camera);
                map.camera = parked;
            }
        }
        _ => {}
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
    app.osm_editor.view.shown = false;
    settle(app);
}

/// The name on the working copy's view tab, when a copy is open.
pub(crate) fn tab_name(app: &RustGisApp) -> Option<&'static str> {
    app.osm_editor.open().then(|| tl!("OSM working copy"))
}
