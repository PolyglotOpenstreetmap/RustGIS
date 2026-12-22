//! Explicit, read-only searches. The photo window never takes over map editing gestures.
mod coverage;
use crate::{
    panorama,
    street::{Direction, Photo, Provider, Sequence, google, neighbours},
};
use rustgis_geom::Coord;
use rustgis_tiles::{address::Reach, cache, s3};

/// Map operations and interaction policy supplied by the embedding application.
pub trait MapView {
    fn center(&self) -> Option<Coord>;
    fn project(&self, rect: egui::Rect, position: Coord) -> Option<egui::Pos2>;
    fn follow(&mut self, position: Coord, time: f64);
    fn can_pick_photo(&self) -> bool;
    fn translate(text: &str) -> &str;
}
use std::{thread::JoinHandle, time::Duration};

enum Answer {
    Places(Vec<Photo>),
    Step(Sequence, Result<Box<Photo>, String>),
    Image(egui::ColorImage),
}

#[derive(Default)]
pub struct Viewer {
    pub open: bool,
    provider: Provider,
    photos: Vec<Photo>,
    index: usize,
    links: Vec<(usize, usize)>,
    pick_photos: bool,
    follow: bool,
    sequence: Sequence,
    search_count: usize,
    job: Option<JoinHandle<Result<Answer, String>>>,
    message: String,
    textures: std::collections::VecDeque<(usize, egui::TextureHandle)>,
    camera: panorama::Camera,
    spherical: bool,
    zoom: f32,
    offset: egui::Vec2,
}

fn preview(url: &str) -> Result<Answer, String> {
    let reply =
        cache::download_blocking_with_origin_within(&s3::anonymous(url), 6 * 1024 * 1024, Duration::from_secs(20), &[], Reach::Public)
            .map_err(|_| "Photo unavailable. Try another location or open the provider viewer.")?;
    if google(reply.origin.url(), "", "") {
        return Err("Google imagery is disabled for OSM editing.".into());
    }
    let mut reader =
        image::ImageReader::new(std::io::Cursor::new(reply.bytes)).with_guessed_format().map_err(|_| "Unknown photo format")?;
    if !matches!(reader.format(), Some(image::ImageFormat::Jpeg | image::ImageFormat::WebP | image::ImageFormat::Png)) {
        return Err("Unsupported photo format".into());
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let photo = reader.decode().map_err(|_| "Cannot decode street photo")?.thumbnail(1600, 1200).into_rgb8();
    Ok(Answer::Image(egui::ColorImage::from_rgb([photo.width() as usize, photo.height() as usize], photo.as_raw())))
}

impl Viewer {
    fn start(&mut self, task: impl FnOnce() -> Result<Answer, String> + Send + 'static) {
        self.message.clear();
        match std::thread::Builder::new().name("osm-street".into()).spawn(task) {
            Ok(job) => self.job = Some(job),
            Err(e) => self.message = e.to_string(),
        }
    }

    fn clear_search(&mut self) {
        self.photos.clear();
        self.links.clear();
        self.textures.clear();
        self.sequence = Sequence::default();
        self.search_count = 0;
        self.index = 0;
        self.message.clear();
    }

    fn step(&mut self, direction: Direction) {
        if let Some(i) = self.sequence.loaded(&self.photos, self.index, direction) {
            self.visit(i, true);
            return;
        }
        let photo = self.photos[self.index].clone();
        let mut sequence = self.sequence.clone();
        self.start(move || {
            let result = sequence.step(&photo, direction).map(Box::new);
            Ok(Answer::Step(sequence, result))
        });
    }

    fn rebuild_links(&mut self) {
        self.links = (0..self.photos.len()).filter_map(|i| neighbours(&self.photos, i)[1].map(|j| (i, j))).collect();
    }

    fn extend(&mut self, photo: Photo) {
        if let Some(i) = self.photos.iter().position(|p| p.viewer == photo.viewer) {
            self.visit(i, true);
            return;
        }
        // Keep the search and a bounded trail. Never evict the current frame or a cached texture.
        if self.photos.len() >= self.search_count + 32
            && let Some(drop) =
                (self.search_count..self.photos.len()).find(|&n| n != self.index && !self.textures.iter().any(|(i, _)| *i == n))
        {
            self.photos.remove(drop);
            if self.index > drop {
                self.index -= 1;
            }
            for (i, _) in &mut self.textures {
                if *i > drop {
                    *i -= 1;
                }
            }
        }
        self.photos.push(photo);
        self.rebuild_links();
        self.visit(self.photos.len() - 1, true);
    }

    fn navigate(&mut self, i: usize) {
        let linked = self.links.contains(&(self.index, i)) || self.links.contains(&(i, self.index));
        self.visit(i, linked);
    }

    fn visit(&mut self, i: usize, linked: bool) {
        let bearings = self.photos[self.index].bearing.zip(self.photos[i].bearing);
        let mut camera = std::mem::take(&mut self.camera);
        let preserve = linked && self.spherical;
        self.select(i);
        if preserve
            && self.spherical
            && let Some((from, to)) = bearings
        {
            camera.reorient(from, to);
            self.camera = camera;
        }
    }

    fn select(&mut self, i: usize) {
        self.index = i;
        self.camera = panorama::Camera::default();
        self.spherical = self.photos.get(i).is_some_and(|p| p.panorama);
        self.offset = egui::Vec2::ZERO;
        self.zoom = 1.;
        self.message.clear();
        if self.textures.iter().any(|(id, _)| *id == i) {
            return;
        }
        if let Some(photo) = self.photos.get(i) {
            let url = photo.preview.clone();
            self.start(move || preview(&url));
        }
    }

    fn poll<M: MapView>(&mut self, ctx: &egui::Context) {
        if self.job.as_ref().is_some_and(|job| job.is_finished())
            && let Some(job) = self.job.take()
        {
            match job.join().unwrap_or_else(|_| Err("Street photo task stopped".into())) {
                Ok(Answer::Places(photos)) => {
                    self.search_count = photos.len();
                    self.photos = photos;
                    self.rebuild_links();
                    if self.photos.is_empty() {
                        self.message = M::translate("No photos found near this location.").into();
                    } else {
                        self.select(0);
                    }
                }
                Ok(Answer::Step(sequence, result)) => {
                    self.sequence = sequence;
                    match result {
                        Ok(photo) => self.extend(*photo),
                        Err(error) => self.message = error,
                    }
                }
                Ok(Answer::Image(image)) => {
                    self.textures.push_front((self.index, ctx.load_texture("street-preview", image, egui::TextureOptions::LINEAR)));
                    self.textures.truncate(4);
                }
                Err(e) => self.message = e,
            }
        }
        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    pub fn show<M: MapView>(&mut self, app: &mut M, ui: &mut egui::Ui, rect: egui::Rect) {
        if !self.open {
            return;
        }
        self.poll::<M>(ui.ctx());
        let Some(c) = app.center().filter(|p| p.is_finite()) else { return };
        let mut open = true;
        egui::Window::new(M::translate("Street imagery"))
            .open(&mut open)
            .default_width(420.)
            .default_pos(rect.left_top() + egui::vec2(12., 16.))
            .vscroll(true)
            .show(ui.ctx(), |ui| {
                ui.weak(M::translate("Search sends a small box around the map centre to the selected provider and loads the nearest preview."));
                ui.add_enabled_ui(self.job.is_none(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for provider in [Provider::Panoramax, Provider::Mapillary] {
                            if ui.selectable_value(&mut self.provider, provider, provider.name()).changed() {
                                self.clear_search();
                            }
                        }
                        if ui.button(M::translate("Search here")).clicked() {
                            self.clear_search();
                            let provider = self.provider;
                            self.start(move || provider.search(c.x, c.y).map(Answer::Places));
                        }
                    });
                });
                ui.hyperlink_to(M::translate("Open map centre in provider viewer"), self.provider.viewer(c.x, c.y));
                if self.job.is_some() {
                    ui.spinner();
                }
                if !self.message.is_empty() {
                    ui.label(&self.message);
                }
                if self.photos.is_empty() {
                    return;
                }
                ui.checkbox(&mut self.pick_photos,M::translate("Pick photos on map"))
                    .on_hover_text(M::translate("With Select active, click a camera or a sequence line to view the nearest capture. Lines connect loaded photos and can skip frames."));
                let mut step=None;
                let mut i = self.index;
                let [previous, next] = neighbours(&self.photos, i);
                ui.add_enabled_ui(self.job.is_none(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(i > 0, egui::Button::new(M::translate("Previous"))).clicked() {
                            i -= 1;
                        }
                        egui::ComboBox::from_id_salt("street-photo").selected_text(format!("{} / {}", i + 1, self.photos.len())).show_ui(
                            ui,
                            |ui| {
                                for (n, item) in self.photos.iter().enumerate() {
                                    ui.selectable_value(
                                        &mut i,
                                        n,
                                        format!(
                                            "#{}{} · {:.6}, {:.6} · {}",
                                            n + 1,
                                            if item.panorama { " 360°" } else { "" },
                                            item.lat,
                                            item.lon,
                                            item.date
                                        ),
                                    );
                                }
                            },
                        );
                        if ui.add_enabled(i + 1 < self.photos.len(), egui::Button::new(M::translate("Next"))).clicked() {
                            i += 1;
                        }
                        if !self.message.is_empty() && !self.textures.iter().any(|(n, _)| *n == i) && ui.button(M::translate("Retry")).clicked() {
                            self.select(i);
                        }
                    });
                    let current = &self.photos[self.index];
                    if current.can_step(Direction::Earlier) || current.can_step(Direction::Later) || self.follow {
                        ui.checkbox(&mut self.follow, M::translate("Follow sequence beyond search area"))
                            .on_hover_text(M::translate("Earlier and Later can request sequence metadata and photos outside this search."));
                    }
                    if self.follow {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(M::translate("Provider sequence"));
                            for (dir, label) in [(Direction::Earlier, M::translate("Earlier")), (Direction::Later, M::translate("Later"))] {
                                if ui.add_enabled(current.can_step(dir), egui::Button::new(label)).clicked() {
                                    step = Some(dir);
                                }
                            }
                        });
                    } else if previous.is_some() || next.is_some() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(M::translate("Loaded sequence"));
                            if let Some(n) = previous
                                && ui.button(M::translate("Earlier")).clicked()
                            {
                                i = n;
                            }
                            if let Some(n) = next
                                && ui.button(M::translate("Later")).clicked()
                            {
                                i = n;
                            }
                        });
                    }
                });
                if let Some(direction) = step {
                    self.step(direction);
                } else if i != self.index {
                    self.navigate(i);
                }
                let photo = &self.photos[self.index];
                if self.follow && ui.button(M::translate("Centre map on photo")).clicked() {
                    app.follow( Coord::new(photo.lon, photo.lat), ui.input(|input| input.time));
                    ui.ctx().request_repaint();
                }
                if let Some((_, texture)) = self.textures.iter().find(|(i, _)| *i == self.index) {
                    let size = texture.resolution_vec2();
                    if (size.x - 2. * size.y).abs() <= 2. {
                        ui.checkbox(&mut self.spherical, M::translate("360° view"));
                    } else {
                        self.spherical = false;
                    }
                    if self.spherical {
                        self.camera.show(ui, texture.id(), M::translate);
                    } else {
                        let fit = (ui.available_width() / size.x).min(380. / size.y).min(1.);
                        let (area, response) = ui.allocate_exact_size(size * fit, egui::Sense::drag());
                        let old = self.zoom;
                        ui.add(egui::Slider::new(&mut self.zoom, 1.0..=5.).text(M::translate("Zoom")));
                        self.offset += egui::Vec2::splat(0.5 / old - 0.5 / self.zoom);
                        let span = egui::Vec2::splat(1. / self.zoom);
                        if response.dragged() {
                            self.offset -= response.drag_delta() / area.size() / self.zoom;
                        }
                        self.offset = self.offset.clamp(egui::Vec2::ZERO, egui::Vec2::splat(1.) - span);
                        ui.painter().image(
                            texture.id(),
                            area,
                            egui::Rect::from_min_size(self.offset.to_pos2(), span),
                            egui::Color32::WHITE,
                        );
                    }
                }
                ui.label(&photo.credit);
                let heading = photo.bearing.map(|a| format!(" · {a:.0}°")).unwrap_or_default();
                ui.label(format!("{} · {:.6}, {:.6}{heading}", photo.date, photo.lat, photo.lon));
                ui.hyperlink_to(M::translate("Open original photo"), &photo.viewer);
            });
        self.open = open;
    }

    /// Return true only when the photo overlay owns this click.
    pub fn coverage(&mut self, app: &impl MapView, ui: &egui::Ui, rect: egui::Rect, resp: &egui::Response) -> bool {
        if !self.open || self.photos.is_empty() {
            return false;
        }
        let paint = ui.painter_at(rect);
        let points: Vec<_> = self.photos.iter().map(|p| app.project(rect, Coord::new(p.lon, p.lat)).filter(|q| q.is_finite())).collect();
        let mut clicked = false;
        if self.pick_photos {
            for &(i, j) in &self.links {
                if let (Some(a), Some(b)) = (points[i], points[j]) {
                    let active = i == self.index || j == self.index;
                    let stroke = if active {
                        egui::Stroke::new(3., egui::Color32::from_rgb(0, 220, 170))
                    } else {
                        egui::Stroke::new(2., egui::Color32::from_rgb(0, 140, 130))
                    };
                    paint.line_segment([a, b], stroke);
                    if a.distance(b) > 28. {
                        let dir = (b - a).normalized();
                        paint.arrow(a.lerp(b, 0.5) - dir * 6., dir * 12., stroke);
                    }
                }
            }
            if app.can_pick_photo()
                && ui.input(|input| input.modifiers.is_none())
                && let Some(cursor) = resp.hover_pos().filter(|p| rect.contains(*p))
                && let Some(i) = coverage::pick(&points, &self.links, rect, cursor)
            {
                ui.ctx().set_cursor_icon(if self.job.is_none() { egui::CursorIcon::PointingHand } else { egui::CursorIcon::Wait });
                if let Some(p) = points[i].filter(|p| rect.contains(*p)) {
                    paint.circle_stroke(p, 7., egui::Stroke::new(2., egui::Color32::WHITE));
                }
                clicked = resp.clicked();
                if clicked && self.job.is_none() && i != self.index {
                    self.navigate(i);
                    ui.ctx().request_repaint();
                }
            }
        }
        let panoramic = self.spherical && self.textures.iter().any(|(i, _)| *i == self.index);
        'photos: for (i, p) in self.photos.iter().enumerate() {
            if let Some(point) = points[i].filter(|p| rect.contains(*p)) {
                paint.circle_filled(point, 3., egui::Color32::from_rgb(0, 170, 135));
                if i == self.index {
                    let stroke = egui::Stroke::new(3., egui::Color32::from_rgb(0, 200, 150));
                    paint.circle_stroke(point, 11., stroke);
                    // Tilt and globe projection change angles. Project each geographic ray separately.
                    let direction_at = |a: f64| {
                        let target = Coord::new(p.lon + 0.0001 * a.sin() / p.lat.to_radians().cos().max(0.001), p.lat + 0.0001 * a.cos());
                        let delta = app.project(rect, target)? - point;
                        (delta.is_finite() && delta.length_sq() > 0.).then(|| delta.normalized())
                    };
                    if let Some(bearing) = p.bearing {
                        let heading = bearing.to_radians() + if panoramic { f64::from(self.camera.yaw) } else { 0. };
                        let Some(direction) = direction_at(heading) else { continue };
                        paint.arrow(point, direction * 27., stroke);
                        if panoramic {
                            let half = f64::from(self.camera.fov).to_radians() / 2.;
                            let mut cone = vec![point];
                            for step in -8..=8 {
                                let Some(ray) = direction_at(heading + half * f64::from(step) / 8.) else { continue 'photos };
                                cone.push(point + ray * 46.);
                            }
                            paint.add(egui::Shape::convex_polygon(
                                cone,
                                egui::Color32::from_rgba_unmultiplied(0, 200, 150, 60),
                                egui::Stroke::new(1., stroke.color),
                            ));
                        }
                    }
                }
            }
        }
        clicked
    }
}
