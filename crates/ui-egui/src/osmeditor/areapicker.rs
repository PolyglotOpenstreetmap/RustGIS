//! A small map to drag a box on: OpenStreetMap's tiles in Web Mercator, with a camera of its own.
//! The box is west, south, east and north in degrees, kept in step with a text field.
use rustgis_engine::{
    geom::{Coord, Extent, lonlat_to_merc, merc_to_lonlat},
    map::{Basemap, Camera, Map, Projection, TileKind, TileLayer},
    render::{self, View},
};

/// The map's size in points.
const SIZE: egui::Vec2 = egui::vec2(420., 300.);
/// Metres a pixel at zoom 0, with tiles of 256 pixels.
const ZOOM_0: f64 = 156_543.033_928_040_97;
/// The closest zoom the tiles are drawn for.
const MAX_ZOOM: u8 = 19;
/// The standard tile layer, as the source library lists it.
const NAME: &str = "OpenStreetMap";
const URL: &str = "https://tile.openstreetmap.org/{z}/{x}/{y}.png";
const CREDIT: &str = "© OpenStreetMap contributors";

/// Metres a pixel at `zoom`.
fn resolution(zoom: f64) -> f64 {
    ZOOM_0 / 2f64.powf(zoom)
}

/// The tile layer drawn: the source library's entry, with its credit.
fn tiles() -> TileLayer {
    let listed = rustgis_engine::sources::library().iter().map(|(_, s)| s).find(|s| s.kind == "tiles" && s.name == NAME);
    let mut layer = TileLayer::new(NAME, TileKind::Raster, listed.map_or(URL, |s| s.address.as_str()));
    layer.attribution = listed.and_then(|s| s.extra["attribution"].as_str()).unwrap_or(CREDIT).into();
    layer.max_zoom = listed.and_then(|s| s.extra["maxZoom"].as_str()).and_then(|z| z.parse().ok()).unwrap_or(MAX_ZOOM).min(MAX_ZOOM);
    layer
}

/// Whether west, south, east and north are a box on the Earth.
fn valid([west, south, east, north]: [f64; 4]) -> bool {
    [west, south, east, north].iter().all(|n| n.is_finite())
        && -180. <= west
        && west < east
        && east <= 180.
        && -90. <= south
        && south < north
        && north <= 90.
}

/// The box's size in square degrees.
pub(super) fn size([west, south, east, north]: [f64; 4]) -> f64 {
    (east - west) * (north - south)
}

#[derive(PartialEq)]
struct Key {
    camera: Camera,
    size: [f32; 3],
    /// The tile cache's generation: a tile that arrives redraws an unmoved view.
    tiles: u64,
}

pub(super) struct Picker {
    camera: Camera,
    /// The box chosen: west, south, east and north in degrees.
    area: Option<[f64; 4]>,
    /// The box as the field shows it. Text that is no box leaves none chosen.
    text: String,
    /// An extent drawn beside the box, to choose within: a file's.
    pub(super) outline: Option<[f64; 4]>,
    /// The main map's view when the picker was opened.
    main: [f64; 4],
    /// Where the drag drawing a box began.
    anchor: Option<Coord>,
    key: Option<Key>,
    image: Option<egui::TextureHandle>,
    credit: String,
}

impl Picker {
    /// A picker showing the main map's view (`main`: west, south, east and north in degrees; the
    /// world when that is no box), with no box chosen.
    pub(super) fn new(main: [f64; 4]) -> Self {
        let main = main.map(|n| if n.is_finite() { n } else { 0. });
        let main = [main[0].max(-180.), main[1].max(-90.), main[2].min(180.), main[3].min(90.)];
        let main = if valid(main) { main } else { [-180., -85., 180., 85.] };
        let mut picker = Self {
            camera: Camera::new(Coord::new(0., 0.), ZOOM_0),
            area: None,
            text: String::new(),
            outline: None,
            main,
            anchor: None,
            key: None,
            image: None,
            credit: String::new(),
        };
        picker.fit(main);
        picker
    }

    /// The box chosen, when there is one.
    pub(super) fn area(&self) -> Option<[f64; 4]> {
        self.area
    }

    /// The main map's view the picker was opened with.
    pub(super) fn main(&self) -> [f64; 4] {
        self.main
    }

    /// Chooses the box, to the seven decimals the field shows, or none.
    pub(super) fn set(&mut self, area: Option<[f64; 4]>) {
        self.area = area.map(|b| b.map(|n| (n * 1e7).round() / 1e7)).filter(|b| valid(*b));
        self.text = self.area.map(|b| b.map(|n| format!("{n:.7}")).join(", ")).unwrap_or_default();
    }

    /// Shows all of the box (west, south, east and north in degrees) with a margin.
    pub(super) fn fit(&mut self, [west, south, east, north]: [f64; 4]) {
        self.camera.fit_lonlat(&Extent::new(west, south, east, north), f64::from(SIZE.x), f64::from(SIZE.y));
        self.camera.res = self.camera.res.clamp(resolution(f64::from(MAX_ZOOM)), ZOOM_0);
    }

    /// Centres the map on a place at `zoom`.
    pub(super) fn centre(&mut self, lon: f64, lat: f64, zoom: f64) {
        self.camera.center = lonlat_to_merc(Coord::new(lon, lat));
        self.camera.res = resolution(zoom.clamp(0., f64::from(MAX_ZOOM)));
        self.camera.clamp();
    }

    /// The place under a point of the map, which is `(x, y)` from its top left corner.
    fn lonlat(&self, (x, y): (f64, f64)) -> Coord {
        let c = merc_to_lonlat(self.camera.to_map(x, y, f64::from(SIZE.x), f64::from(SIZE.y)));
        Coord::new(c.x.clamp(-180., 180.), c.y.clamp(-90., 90.))
    }

    /// Where a place is drawn, from the map's top left corner.
    pub(super) fn screen(&self, lon: f64, lat: f64) -> egui::Vec2 {
        let (x, y) = self.camera.to_screen(lonlat_to_merc(Coord::new(lon, lat)), f64::from(SIZE.x), f64::from(SIZE.y));
        egui::vec2(x as f32, y as f32)
    }

    /// The box as drawn in a map whose top left corner is `origin`.
    fn drawn(&self, origin: egui::Pos2, [west, south, east, north]: [f64; 4]) -> egui::Rect {
        egui::Rect::from_two_pos(origin + self.screen(west, north), origin + self.screen(east, south))
    }

    /// Zooms by `factor` (above 1 closer) about a point of the map, within the zooms tiles are drawn for.
    fn zoom(&mut self, factor: f64, (x, y): (f64, f64)) {
        let res = (self.camera.res / factor).clamp(resolution(f64::from(MAX_ZOOM)), ZOOM_0);
        self.camera.zoom_at(self.camera.res / res, x, y, f64::from(SIZE.x), f64::from(SIZE.y));
    }

    /// The map, the box as text, its size and the buttons that choose a box outright. A box of
    /// more than `limit` square degrees is said to be too large.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, limit: Option<f64>) {
        use egui::PointerButton::{Middle, Primary, Secondary};
        let (rect, response) = ui.allocate_exact_size(SIZE, egui::Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Area map")));
        let local = |p: egui::Pos2| (f64::from(p.x - rect.min.x), f64::from(p.y - rect.min.y));
        // The primary button draws the box, from where it was pressed to where it is.
        if response.drag_started_by(Primary) {
            self.anchor = ui.input(|i| i.pointer.press_origin()).map(|p| self.lonlat(local(p)));
        }
        if !response.dragged_by(Primary) {
            self.anchor = None;
        }
        if let (Some(a), Some(p)) = (self.anchor, response.interact_pointer_pos()) {
            let b = self.lonlat(local(rect.clamp(p)));
            let area = [a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y)];
            if area[0] < area[2] && area[1] < area[3] {
                self.set(Some(area));
            }
        }
        // The other buttons move the map under the box.
        if response.dragged_by(Secondary) || response.dragged_by(Middle) {
            let by = response.drag_delta();
            self.camera.pan_px(f64::from(by.x), f64::from(by.y));
        }
        if let Some(p) = response.hover_pos() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y + i.zoom_delta().ln() * 300.);
            if scroll.abs() > 0.1 {
                self.zoom((f64::from(scroll) * 0.0028).exp(), local(p));
            }
        }
        if response.double_clicked()
            && let Some(p) = response.interact_pointer_pos()
        {
            self.zoom(2., local(p));
        }
        self.paint(ui, rect);
        // Over the map, and out of the layout: the row below starts under the map.
        let corner = egui::Rect::from_min_size(rect.min + egui::vec2(6., 6.), egui::vec2(60., 24.));
        let mut over = ui.new_child(egui::UiBuilder::new().max_rect(corner).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let centre = (f64::from(SIZE.x) / 2., f64::from(SIZE.y) / 2.);
        if over.button("+").on_hover_text(tl!("Zoom in")).clicked() {
            self.zoom(2., centre);
        }
        if over.button("−").on_hover_text(tl!("Zoom out")).clicked() {
            self.zoom(0.5, centre);
        }

        let label = ui.label(tl!("West, south, east, north in degrees"));
        if ui.add(egui::TextEdit::singleline(&mut self.text).desired_width(SIZE.x - 8.)).labelled_by(label.id).changed() {
            // The text stays as typed. A box out of sight is brought into it.
            self.area = crate::parse_extent(&self.text);
            if let Some(area) = self.area
                && !rect.contains_rect(self.drawn(rect.min, area))
            {
                self.fit(area);
            }
        }
        match self.area {
            Some(area) => {
                let size = size(area);
                let digits = if size < 0.01 { 6 } else { 3 };
                let text = crate::i18n::fmt("{size} square degrees", &[("size", &format!("{size:.digits$}"))]);
                match limit.filter(|limit| size > *limit) {
                    Some(limit) => ui.colored_label(
                        ui.visuals().warn_fg_color,
                        crate::i18n::fmt("{size} · more than the {limit} allowed", &[("size", &text), ("limit", &limit.to_string())]),
                    ),
                    None => ui.label(text),
                }
            }
            None => ui.weak(tl!("Drag a box on the map, or enter its sides.")),
        };
        ui.horizontal(|ui| {
            if ui.button(tl!("Use main map view")).on_hover_text(tl!("Choose what the main map shows.")).clicked() {
                self.set(Some(self.main));
                self.fit(self.main);
            }
            if let Some(outline) = self.outline
                && ui.button(tl!("Whole extent")).on_hover_text(tl!("Choose the whole extent outlined on the map.")).clicked()
            {
                self.set(Some(outline));
                self.fit(outline);
            }
        });
    }

    /// Draws the tiles, the outline, the box and the tiles' credit. The tiles are drawn again
    /// only when the view changed or a tile arrived.
    fn paint(&mut self, ui: &egui::Ui, rect: egui::Rect) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0., ui.visuals().extreme_bg_color);
        let ppp = ui.ctx().pixels_per_point();
        let key = Key { camera: self.camera, size: [rect.width(), rect.height(), ppp], tiles: render::rustgis_tiles::cache::generation() };
        if self.key.as_ref() != Some(&key) {
            let mut map = Map::new("OSM area");
            map.basemap = Basemap::Blank;
            map.graticule = false;
            map.projection = Projection::WebMercator;
            map.camera = self.camera;
            map.tiles.push(tiles());
            let view = View {
                camera: self.camera,
                width: f64::from(rect.width()),
                height: f64::from(rect.height()),
                pixels_per_point: f64::from(ppp),
                sky: false,
            };
            if let Some(frame) = render::rustgis_tiles::template::with_display_scale(ppp, || render::render(&mut map, &view)) {
                let size = [frame.pixmap.width() as usize, frame.pixmap.height() as usize];
                let image = egui::ColorImage::from_rgba_premultiplied(size, frame.pixmap.data());
                match &mut self.image {
                    Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                    None => self.image = Some(ui.ctx().load_texture("osm-area-picker", image, egui::TextureOptions::LINEAR)),
                }
                self.credit = frame.attribution.join(" | ");
                if frame.tiles_pending {
                    self.key = None;
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
                } else {
                    self.key = Some(key);
                }
            }
        }
        if let Some(texture) = &self.image {
            painter.image(texture.id(), rect, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)), egui::Color32::WHITE);
        }
        if let Some(outline) = self.outline {
            let r = self.drawn(rect.min, outline);
            let ring = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
            let stroke = egui::Stroke::new(2., egui::Color32::from_rgb(20, 90, 200));
            painter.extend(egui::Shape::dashed_line(&ring, stroke, 7., 5.));
        }
        if let Some(area) = self.area {
            let r = self.drawn(rect.min, area);
            let colour = egui::Color32::from_rgb(225, 60, 20);
            painter.rect_filled(r, 0., colour.gamma_multiply(0.18));
            painter.rect_stroke(r, 0., egui::Stroke::new(2., colour), egui::StrokeKind::Middle);
        }
        // The tiles' credit is always shown, as their provider asks.
        let credit = if self.credit.is_empty() { CREDIT } else { self.credit.as_str() };
        let galley = painter.layout(credit.to_owned(), egui::FontId::proportional(11.), egui::Color32::WHITE, rect.width() * 0.8);
        let pos = rect.right_bottom() - galley.size() - egui::vec2(5., 5.);
        painter.rect_filled(egui::Rect::from_min_size(pos, galley.size()).expand(3.), 2., egui::Color32::from_black_alpha(190));
        painter.galley(pos, galley, egui::Color32::WHITE);
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};

    /// Answers every tile with a white one, so no test asks tile.openstreetmap.org. Held for the
    /// test: tiles are fetched as usual again when it is dropped.
    pub(in crate::osmeditor) fn offline() -> crate::fetching::Turn {
        let turn = crate::fetching::turn();
        let mut tile = render::Pixmap::new(256, 256).unwrap();
        tile.data_mut().fill(255);
        let png = tile.encode_png().unwrap();
        render::rustgis_tiles::cache::set_fetcher(move |_, done| done(Ok(png.clone())));
        turn
    }

    /// Presses `button` at `from`, moves to `to` and lets go, a frame for each.
    pub(in crate::osmeditor) fn drag<S>(h: &mut Harness<'_, S>, button: egui::PointerButton, from: egui::Pos2, to: egui::Pos2) {
        let press = |pos, pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE };
        let middle = from + (to - from) / 2.;
        for event in [egui::Event::PointerMoved(from), press(from, true), egui::Event::PointerMoved(middle), egui::Event::PointerMoved(to)]
        {
            h.event(event);
            h.step();
        }
        h.event(press(to, false));
        h.step();
        h.step();
    }

    /// The picker alone, over Brussels at 0.0005° a point.
    fn harness() -> Harness<'static, Picker> {
        let mut picker = Picker::new([4.3, 50.8, 4.4, 50.9]);
        picker.centre(4.35, 50.85, 12.);
        let mut h = Harness::builder()
            .with_size(egui::vec2(480., 460.))
            .build_ui_state(|ui, picker: &mut Picker| picker.show(ui, Some(0.25)), picker);
        h.step();
        h
    }

    fn map(h: &Harness<'_, Picker>) -> egui::Rect {
        h.get_by_label("Area map").rect()
    }

    #[test]
    fn a_box_is_dragged_typed_and_kept_while_the_map_moves() {
        let _offline = offline();
        let mut h = harness();
        let rect = map(&h);
        assert_eq!(rect.size(), SIZE);
        assert!(h.state().area().is_none() && h.query_by_label_contains("Drag a box on the map").is_some());

        // The primary button draws the box between where it went down and where it came up.
        let (from, to) = (rect.min + egui::vec2(100., 80.), rect.min + egui::vec2(260., 210.));
        let place = |h: &Harness<'_, Picker>, p: egui::Pos2| h.state().lonlat((f64::from(p.x - rect.min.x), f64::from(p.y - rect.min.y)));
        let (a, b) = (place(&h, from), place(&h, to));
        drag(&mut h, egui::PointerButton::Primary, from, to);
        let area = h.state().area().expect("a box");
        // A pixel of the map, in degrees of longitude and (less) of latitude.
        let pixel = (place(&h, from + egui::vec2(1., 0.)).x - a.x).abs();
        for (got, want) in area.iter().zip([a.x, b.y, b.x, a.y]) {
            assert!((got - want).abs() <= pixel, "{area:?} is not the box dragged, {a:?} to {b:?}");
        }
        assert!(area[0] < area[2] && area[1] < area[3] && (4.3..4.4).contains(&area[0]) && (50.8..50.9).contains(&area[3]));
        assert_eq!(h.state().text, area.map(|n| format!("{n:.7}")).join(", "));
        assert!(h.query_by_label_contains("square degrees").is_some());
        // Drawn where it was dragged.
        let drawn = h.state().drawn(rect.min, area);
        assert!((drawn.min - from).length() <= 1. && (drawn.max - to).length() <= 1., "{drawn:?}");

        // The secondary button moves the map, and the wheel zooms it; the box stays what it was.
        let camera = h.state().camera;
        drag(&mut h, egui::PointerButton::Secondary, rect.center(), rect.center() + egui::vec2(-60., 25.));
        let panned = h.state().camera;
        assert!(panned.center.x > camera.center.x && panned.center.y > camera.center.y && panned.res == camera.res);
        assert_eq!(h.state().area(), Some(area));
        h.event(egui::Event::PointerMoved(rect.center()));
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., 120.),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(8);
        let zoomed = h.state().camera;
        assert!(zoomed.res < panned.res, "the wheel zooms in");
        assert_eq!(h.state().area(), Some(area));
        // The buttons zoom too, and no closer than the tiles go.
        h.get_by_role_and_label(Role::Button, "−").click();
        h.run_steps(3);
        assert!((h.state().camera.res / zoomed.res - 2.).abs() < 1e-9);
        for _ in 0..24 {
            h.get_by_role_and_label(Role::Button, "+").click();
            h.run_steps(2);
        }
        assert!((h.state().camera.res - resolution(19.)).abs() < 1e-9);
        assert_eq!(h.state().area(), Some(area));

        // A new drag replaces the box.
        let (from, to) = (rect.min + egui::vec2(300., 250.), rect.min + egui::vec2(350., 200.));
        drag(&mut h, egui::PointerButton::Primary, from, to);
        let again = h.state().area().expect("a box");
        assert!(again != area && size(again) < size(area));

        // Typing a box moves it, and the map to it when it was out of sight; what is no box chooses none.
        let field = "West, south, east, north in degrees";
        h.get_by_role_and_label(Role::TextInput, field).focus();
        h.step();
        h.state_mut().text.clear();
        h.get_by_role_and_label(Role::TextInput, field).type_text("10, 20, 10.5, 20.25");
        h.run_steps(3);
        assert_eq!(h.state().area(), Some([10., 20., 10.5, 20.25]));
        let shown = h.state().drawn(rect.min, [10., 20., 10.5, 20.25]);
        assert!(rect.contains_rect(shown) && shown.width() > 200., "{shown:?}");
        // Its size, to the form that asked with a limit.
        assert!(h.query_by_label_contains("0.125 square degrees").is_some() && h.query_by_label_contains("more than").is_none());
        h.get_by_role_and_label(Role::TextInput, field).type_text("9");
        h.run_steps(3);
        assert_eq!(h.state().area(), Some([10., 20., 10.5, 20.259]));
        h.get_by_role_and_label(Role::TextInput, field).type_text(", 3");
        h.run_steps(3);
        assert!(h.state().area().is_none() && h.query_by_label_contains("Drag a box on the map").is_some());

        // The main map's view, as the picker was opened with it.
        h.get_by_role_and_label(Role::Button, "Use main map view").click();
        h.run_steps(3);
        assert_eq!(h.state().area(), Some([4.3, 50.8, 4.4, 50.9]));
        assert!(rect.contains_rect(h.state().drawn(rect.min, [4.3, 50.8, 4.4, 50.9])));
        assert!(h.query_by_label("Whole extent").is_none(), "no extent to choose without an outline");
    }

    #[test]
    fn a_box_over_the_limit_says_so_and_an_outline_can_be_chosen_whole() {
        let _offline = offline();
        let mut picker = Picker::new([f64::NAN, 0., 0., 0.]);
        assert_eq!(picker.main(), [-180., -85., 180., 85.]);
        picker.outline = Some([4., 50., 5., 51.]);
        picker.fit([4., 50., 5., 51.]);
        let mut h = Harness::builder()
            .with_size(egui::vec2(480., 460.))
            .build_ui_state(|ui, picker: &mut Picker| picker.show(ui, Some(0.25)), picker);
        h.step();
        h.get_by_role_and_label(Role::Button, "Whole extent").click();
        h.run_steps(3);
        assert_eq!(h.state().area(), Some([4., 50., 5., 51.]));
        assert!(h.query_by_label_contains("1.000 square degrees · more than the 0.25 allowed").is_some());
        // A box that is none is not chosen.
        h.state_mut().set(Some([5., 50., 4., 51.]));
        assert!(h.state().area().is_none() && h.state().text.is_empty());
    }
}
