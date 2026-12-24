//! Catalogue preferences contain only digests of public templates.
use super::catalog::{self, Entry};
use rustgis_engine::data;
use serde_json::json;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Picker {
    rows: Vec<Entry>,
    status: String,
    center: Option<(f64, f64)>,
    matches: Vec<usize>,
    favourites: BTreeSet<String>,
    recent: Vec<String>,
    query: String,
    tab: usize,
    pub expand: bool,
    pub request: Option<bool>,
    disk: BTreeSet<String>,
    initialized: bool,
}

impl Picker {
    pub fn install(&mut self, rows: Vec<Entry>, status: String) {
        self.rows = rows;
        self.status = status;
        self.center = None;
        self.matches.clear();
        self.tab = 0;
        self.query.clear();
    }

    pub fn preferences(&mut self) {
        if self.initialized {
            return;
        }
        self.initialized = true;
        if let Some(dir) = data::dirs::config_dir()
            && let Ok(file) = std::fs::File::open(dir.join("osm-imagery.json"))
            && let Ok((stars, recent, disk)) = serde_json::from_reader(std::io::Read::take(file, 256 * 1024))
        {
            (self.favourites, self.recent, self.disk) = (stars, recent, disk);
        }
    }

    pub fn permitted(&self, url: &str) -> bool {
        self.disk.contains(&catalog::key(url))
    }
    pub fn cache_control(&mut self, ui: &mut egui::Ui, url: &str) {
        let key = catalog::key(url);
        let mut disk = self.disk.contains(&key);
        if ui
            .checkbox(&mut disk, tl!("Cache public tiles on disk"))
            .on_hover_text(tl!("Enable only when provider terms permit. Applies to future requests for this layer."))
            .changed()
        {
            if disk {
                self.disk.insert(key);
            } else {
                self.disk.remove(&key);
            }
            self.save();
        }
    }

    fn save(&mut self) {
        let Some(dir) = data::dirs::config_dir() else { return };
        let bytes = json!([self.favourites, self.recent, self.disk]).to_string();
        if let Err(e) =
            std::fs::create_dir_all(&dir).and_then(|_| data::io::replace_atomic(&dir.join("osm-imagery.json"), bytes.as_bytes()))
        {
            self.status = e.to_string();
        }
    }

    pub fn used(&mut self, key: String) {
        self.recent.retain(|v| v != &key);
        self.recent.insert(0, key);
        self.recent.truncate(12);
        self.save();
    }

    /// Finds the rows covering `center`, one for each address.
    fn locate(&mut self, center: (f64, f64)) {
        if self.center != Some(center) {
            self.center = Some(center);
            let mut seen = BTreeSet::new();
            self.matches =
                self.rows.iter().enumerate().filter(|(_, r)| r.covers(center.0, center.1) && seen.insert(&r.key)).map(|(i, _)| i).collect();
        }
    }

    /// The row a kept key names. Several may share an address: the one covering the map's centre,
    /// or else the first.
    fn row(&self, key: &str) -> Option<usize> {
        let nearby = self.matches.iter().copied().find(|&i| self.rows[i].key == key);
        nearby.or_else(|| self.rows.iter().position(|r| r.key == key))
    }

    pub fn show(&mut self, ui: &mut egui::Ui, center: (f64, f64)) -> Option<(serde_json::Value, String)> {
        if !self.status.is_empty() {
            ui.weak(&self.status);
        }
        if self.rows.is_empty() {
            return None;
        }
        self.locate(center);
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.tab, 0, tl!("Nearby"));
            ui.selectable_value(&mut self.tab, 1, tl!("Favourites"));
            ui.selectable_value(&mut self.tab, 2, tl!("Recent"));
        });
        ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(tl!("Filter imagery by name")));
        let mut ids = match self.tab {
            1 => self.favourites.iter().filter_map(|k| self.row(k)).collect::<Vec<_>>(),
            2 => self.recent.iter().filter_map(|k| self.row(k)).collect(),
            _ => self.matches.clone(),
        };
        let term = self.query.trim().to_lowercase();
        ids.retain(|&i| self.rows[i].params["name"].as_str().unwrap_or_default().to_lowercase().contains(&term));
        let mut add = None;
        let mut toggle = None;
        if ids.is_empty() {
            ui.weak(tl!("No matching sources."));
        }
        egui::ScrollArea::vertical().id_salt("osm-catalogue").max_height(190.).show(ui, |ui| {
            for i in ids {
                let row = &self.rows[i];
                let key = &row.key;
                ui.push_id(i, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .small_button(if self.favourites.contains(key) { "★" } else { "☆" })
                            .on_hover_text(tl!("Toggle favourite"))
                            .clicked()
                        {
                            toggle = Some(key.clone());
                        }
                        ui.strong(row.params["name"].as_str().unwrap_or_default());
                    });
                    ui.weak(&row.detail);
                    ui.label(row.params["attribution"].as_str().unwrap_or_default());
                    ui.label(crate::i18n::fmt(
                        "OSM permission: {permission} · {terms}",
                        &[
                            ("permission", row.permission.as_deref().unwrap_or(tl!("unspecified"))),
                            ("terms", row.license.as_deref().unwrap_or(tl!("Check provider terms"))),
                        ],
                    ));
                    ui.label(row.params["url"].as_str().unwrap_or_default());
                    let nearby = self.matches.contains(&i) || row.covers(center.0, center.1);
                    if !nearby {
                        ui.weak(tl!("Outside current coverage"));
                    }
                    if ui.add_enabled(nearby, egui::Button::new(tl!("Add online layer to project"))).clicked() {
                        add = Some((row.params.clone(), key.clone()));
                    }
                    ui.separator();
                });
            }
        });
        if let Some(key) = toggle {
            if !self.favourites.remove(&key) {
                self.favourites.insert(key);
            }
            self.save();
        }
        add
    }
}

pub(super) fn download(refresh: bool, cancel: &std::sync::atomic::AtomicBool) -> Result<super::Done, String> {
    let (features, status) = rustgis_osm_editor::api::imagery::load(refresh, cancel)?;
    Ok(super::Done::Catalog(catalog::build(features, cancel)?, status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kept_source_resolves_to_the_row_covering_the_centre() -> Result<(), String> {
        let feature = |west: i32| {
            let east = west + 10;
            json!({"properties": {"type": "tms", "category": "photo", "name": format!("Part {west}"), "attribution": {"text": "Credit"},
                "url": "https://example.invalid/{z}/{x}/{y}"},
                "geometry": {"type": "Polygon", "coordinates": [[[west, 0], [east, 0], [east, 10], [west, 10], [west, 0]]]}})
        };
        let rows = catalog::build(vec![feature(0), feature(20)], &std::sync::atomic::AtomicBool::new(false))?;
        let key = rows[0].key.clone();
        assert_eq!(key, rows[1].key);
        let mut picker = Picker { rows, ..Default::default() };
        for (x, row) in [(5., 0), (25., 1), (50., 0)] {
            picker.locate((x, 5.));
            assert_eq!(picker.row(&key), Some(row), "centred on {x}");
        }
        // Outside both, the source stays listed and is not offered.
        assert!(picker.matches.is_empty() && picker.row("other").is_none());
        Ok(())
    }
}
