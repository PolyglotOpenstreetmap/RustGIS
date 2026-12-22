//! A separate render target keeps imported OSM features and project edits out of the tracing view.
use crate::RustGisApp;
use rustgis_engine::{
    map::{Basemap, Camera, Map, Projection, TileKind},
    render::{self, View},
};
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Tile(usize),
    Raster(usize),
}

fn identity(value: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

#[derive(PartialEq)]
struct Key {
    source: u64,
    revision: u64,
    map: u64,
    camera: Camera,
    projection: Projection,
    size: [f32; 3],
    tone: [f32; 2],
    /// The tile cache's generation: a tile that arrives or is retried redraws an unmoved view.
    tiles: u64,
}

#[derive(Default)]
pub(super) struct Background {
    pub(super) street: super::street::Viewer,
    pub(super) picker: super::picker::Picker,
    pub(super) pending: bool,
    selected: Option<u64>,
    hidden: bool,
    tone: [f32; 2],
    fade: f32,
    offsets: HashMap<(u64, i32, i32), [f64; 2]>,
    key: Option<Key>,
    image: Option<egui::TextureHandle>,
    credit: String,
    notice: String,
}

fn adjust(bytes: &mut [u8], [brightness, contrast]: [f32; 2]) {
    if brightness == 0. && contrast == 0. {
        return;
    }
    let lookup: [u8; 256] =
        std::array::from_fn(|i| ((i as f32 - 127.5) * (1. + contrast) + 127.5 + 255. * brightness).round().clamp(0., 255.) as u8);
    for pixel in bytes.as_chunks_mut::<4>().0 {
        let alpha = pixel[3];
        for channel in &mut pixel[..3] {
            *channel = lookup[*channel as usize].min(alpha);
        }
    }
}

impl Background {
    pub(super) fn paint(&mut self, app: &mut RustGisApp, ui: &mut egui::Ui, rect: egui::Rect) {
        self.pending = false;
        self.picker.preferences();
        let map = app.session.map();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0., ui.visuals().extreme_bg_color);
        use rustgis_engine::data::osm::api::street::google;
        let mut excluded = false;
        let mut sources = vec![];
        for (i, t) in map.tiles.iter().enumerate() {
            if t.visible && matches!(t.kind, TileKind::Raster | TileKind::Cog | TileKind::MbTiles | TileKind::PmTiles) {
                if google(&t.url, &t.name, &t.attribution) {
                    excluded = true;
                    continue;
                }
                sources.push((Source::Tile(i), identity(("tile", &t.url, &t.name)), t.name.as_str()));
            }
        }
        for (i, l) in map.layers.iter().enumerate() {
            if l.visible
                && let Some(r) = &l.raster
            {
                if google(r.path.as_deref().unwrap_or_default(), &l.name, "") {
                    excluded = true;
                    continue;
                }
                sources.push((Source::Raster(i), identity(("raster", &r.path, &l.name)), l.name.as_str()));
            }
        }
        let center = map.to_lonlat(map.camera.center);
        let area = |id| center.map(|p| (id, (p.x * 10.).floor() as i32, (p.y * 10.).floor() as i32));
        let current = |id: Option<u64>| sources.iter().find(|(_, key, _)| Some(*key) == id).or_else(|| sources.first()).copied();
        let mut load = false;
        let mut add = None;
        let window = egui::Id::unique("osm-imagery-picker");
        if std::mem::take(&mut self.picker.expand) {
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), window.with("collapsing"), false);
            state.set_open(true);
            state.store(ui.ctx());
        }
        egui::Window::new(tl!("OSM imagery"))
            .id(window)
            .vscroll(true)
            .max_height((rect.height() - 56.).max(120.))
            .default_open(false)
            .default_pos(egui::pos2((rect.right() - 315.).max(rect.left()), rect.top() + 8.))
            .default_width(290.)
            .resizable(false)
            .show(ui.ctx(), |ui| {
                ui.weak(tl!("Verify tracing permission and attribution for each source."));
                ui.add_enabled_ui(app.osm_editor.job.is_none(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(tl!("Find imagery"))
                            .on_hover_text(tl!("Load JOSM and Editor Layer Index. Recheck after seven days."))
                            .clicked()
                        {
                            self.picker.request = Some(false);
                        }
                        if ui.button(tl!("Refresh")).on_hover_text(tl!("Check both catalogues for updates now.")).clicked() {
                            self.picker.request = Some(true);
                        }
                        load = ui.button(tl!("Local GeoJSON…")).clicked();
                    });
                });
                if let Some(p) = center {
                    add = self.picker.show(ui, (p.x, p.y));
                }
                if excluded {
                    ui.label(tl!("Google imagery is disabled for OSM editing."));
                }
                if sources.is_empty() {
                    ui.label(tl!("Add a raster or tile layer from Home → Basemap or Add Data."));
                    return;
                }
                ui.checkbox(&mut self.hidden, tl!("Hide imagery"));
                if let Some((_, key, name)) = current(self.selected) {
                    egui::ComboBox::from_id_salt("osm-background").selected_text(name).show_ui(ui, |ui| {
                        for (_, id, title) in &sources {
                            ui.selectable_value(&mut self.selected, Some(*id), *title);
                        }
                    });
                    if let Some((Source::Tile(i), _, _)) = current(self.selected)
                        && map.tiles[i].anonymous
                        && map.tiles[i].kind == TileKind::Raster
                    {
                        self.picker.cache_control(ui, &map.tiles[i].url);
                    }
                    let mut opacity = 1. - self.fade;
                    ui.add(egui::Slider::new(&mut opacity, 0.0..=1.0).text(tl!("Opacity")));
                    self.fade = 1. - opacity;
                    ui.add(egui::Slider::new(&mut self.tone[0], -0.5..=0.5).text(tl!("Brightness")));
                    ui.add(egui::Slider::new(&mut self.tone[1], -1.0..=1.0).text(tl!("Contrast")));
                    if map.projection == Projection::WebMercator
                        && let Some(cell) = area(key)
                    {
                        let mut delta = self.offsets.get(&cell).copied().unwrap_or_default();
                        ui.label(tl!("Shift image in metres · local to this area"));
                        ui.horizontal(|ui| {
                            ui.label(tl!("East"));
                            ui.add(egui::DragValue::new(&mut delta[0]).range(-500.0..=500.).speed(0.1));
                            ui.label(tl!("North"));
                            ui.add(egui::DragValue::new(&mut delta[1]).range(-500.0..=500.).speed(0.1));
                            if ui.button(tl!("Reset")).clicked() {
                                delta = [0.; 2];
                            }
                        });
                        if delta == [0.; 2] {
                            self.offsets.remove(&cell);
                        } else {
                            self.offsets.insert(cell, delta);
                        }
                    } else {
                        ui.label(tl!("Use Web Mercator for image offsets."));
                    }
                }
            });
        if app.osm_editor.job.is_none()
            && let Some(refresh) = self.picker.request.take()
        {
            app.osm_editor.start(ui.ctx(), false, move |cancel| super::picker::download(refresh, cancel));
            return;
        }
        if load && let Some(path) = crate::dialogs::pick_open(&["geojson", "json"], "Editor Layer Index") {
            app.osm_editor.start(ui.ctx(), false, move |cancel| {
                use std::io::Read;
                let path = std::path::Path::new(&path);
                super::open_guard::check(path).map_err(|e| e.to_string())?;
                if !path.is_file() {
                    return Err("Choose a local GeoJSON file".into());
                }
                let mut bytes = Vec::new();
                const MAX: u64 = 16 * 1024 * 1024;
                std::fs::File::open(path).and_then(|f| f.take(MAX + 1).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
                if bytes.len() as u64 > MAX {
                    return Err("Index exceeds 16 MiB".into());
                }
                super::catalog::local(&bytes, cancel).map(|rows| super::Done::Catalog(rows, "Local GeoJSON".into()))
            });
            return;
        }
        if let Some((params, key)) = add {
            if let Some(t) = map.tiles.iter().find(|t| t.anonymous && t.visible && t.kind == TileKind::Raster && params["url"] == t.url) {
                self.selected = Some(identity(("tile", &t.url, &t.name)));
                self.hidden = false;
                self.picker.used(key);
                return;
            }
            match app.run("map.addTiles", params) {
                Ok(added) => {
                    // The layer as stored: its name may have been tidied, and its place is the command's to say.
                    let stored = added["index"].as_u64().and_then(|i| app.session.map().tiles.get(i as usize));
                    self.selected = stored.map(|t| identity(("tile", &t.url, &t.name)));
                    self.hidden = false;
                    self.picker.used(key);
                }
                Err(e) => app.osm_editor.message = e.to_string(),
            }
            return;
        }
        let Some((source, id, name)) = current(self.selected) else { return };
        if self.hidden || map.projection.is_globe() {
            return;
        }
        let mut camera = map.camera;
        if map.projection == Projection::WebMercator
            && let Some(cell) = area(id)
            && let Some([east, north]) = self.offsets.get(&cell)
            && let Some(p) = center
        {
            let scale = p.y.to_radians().cos().max(0.01);
            camera.center.x -= east / scale;
            camera.center.y -= north / scale;
        }
        let ppp = ui.ctx().pixels_per_point();
        let key = Key {
            source: id,
            revision: app.session.revision,
            map: map.instance_id(),
            camera,
            projection: map.projection.clone(),
            size: [rect.width(), rect.height(), ppp],
            tone: self.tone,
            tiles: render::rustgis_tiles::cache::generation(),
        };
        if self.key.as_ref() != Some(&key) {
            let mut bg = Map::new("OSM imagery");
            bg.basemap = Basemap::Blank;
            bg.graticule = false;
            bg.camera = camera;
            bg.projection = map.projection.clone();
            match source {
                Source::Tile(i) => {
                    let mut t = map.tiles[i].clone();
                    t.over = None;
                    bg.tiles.push(t);
                }
                Source::Raster(i) => bg.layers.push(map.layers[i].clone()),
            }
            let view = View { camera, width: rect.width() as f64, height: rect.height() as f64, pixels_per_point: ppp as f64, sky: false };
            let disk = bg.tiles.first().is_some_and(|t| t.anonymous && t.kind == TileKind::Raster && self.picker.permitted(&t.url));
            let Some(mut frame) = render::rustgis_tiles::cache::with_imagery_cache(disk, || {
                render::rustgis_tiles::template::with_display_scale(ppp, || render::render(&mut bg, &view))
            }) else {
                return;
            };
            let size = [frame.pixmap.width() as usize, frame.pixmap.height() as usize];
            adjust(frame.pixmap.data_mut(), self.tone);
            let image = egui::ColorImage::from_rgba_premultiplied(size, frame.pixmap.data());
            if let Some(texture) = &mut self.image {
                texture.set(image, egui::TextureOptions::LINEAR);
            } else {
                self.image = Some(ui.ctx().load_texture("osm-background", image, egui::TextureOptions::LINEAR));
            }
            self.credit = frame.attribution.join(" | ");
            self.notice = if frame.tile_errors.is_empty() { String::new() } else { tl!(" · imagery incomplete").into() };
            if frame.tiles_pending || frame.data_pending {
                self.pending = true;
                self.key = None;
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
            } else {
                self.key = Some(key);
            }
        }
        if let Some(texture) = &self.image {
            painter.image(
                texture.id(),
                rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                egui::Color32::WHITE.gamma_multiply(1. - self.fade),
            );
        }
        let text =
            if self.credit.is_empty() { format!("{name}{}", self.notice) } else { format!("{name} · {}{}", self.credit, self.notice) };
        let galley = painter.layout(text, egui::FontId::proportional(12.), egui::Color32::WHITE, rect.width() * 0.7);
        let pos = rect.right_bottom() - galley.size() - egui::vec2(6., 6.);
        painter.rect_filled(egui::Rect::from_min_size(pos, galley.size()).expand(3.), 2., egui::Color32::from_black_alpha(190));
        painter.galley(pos, galley, egui::Color32::WHITE);
    }
}
