//! Session-local styling for the OSM working copy. A rejected draft leaves the active style intact.
mod rules;
use super::{Action, ObjectId, Snapshot, open_guard};
pub(super) use rules::Shape;
use rules::{Kind, Sheet};
use std::{io::Read, thread::JoinHandle};
const TRANSIT: &str = include_str!("mapcss/transit.mapcss");

#[derive(Default)]
pub(super) struct Styles {
    pub open: bool,
    draft: String,
    active: Option<Sheet>,
    error: String,
    loading: Option<JoinHandle<Result<String, String>>>,
}

fn read(path: &str) -> Result<String, String> {
    let path = std::path::Path::new(path);
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular MapCSS file".into());
    }
    let mut source = String::new();
    std::fs::File::open(path).and_then(|f| f.take(rules::LIMIT as u64 + 1).read_to_string(&mut source)).map_err(|e| e.to_string())?;
    if source.len() > rules::LIMIT {
        return Err("MapCSS exceeds 64 KiB".into());
    }
    Ok(source)
}

// Translate only on the UI thread, including errors returned by the reader.
fn error_text(error: &str) -> String {
    use crate::i18n;
    if let Some((line, reason)) = error.strip_prefix("Line ").and_then(|s| s.split_once(" — ")) {
        return i18n::fmt("Line {line} — {reason}", &[("line", line), ("reason", i18n::t_raw(reason))]);
    }
    match error {
        "Style reader stopped" => tl!("Style reader stopped").into(),
        "Choose a regular MapCSS file" => tl!("Choose a regular MapCSS file").into(),
        "MapCSS exceeds 64 KiB" => tl!("MapCSS exceeds 64 KiB").into(),
        other => i18n::t(other).into(),
    }
}

impl Styles {
    pub fn paint<'a>(&self, data: &Snapshot, object: &'a rustgis_engine::data::osm::model::Object, zoom: u8) -> rules::Paint<'a> {
        let Some(sheet) = &self.active else { return Default::default() };
        let id = object.id();
        let kind = match id {
            ObjectId::Node(_) => Kind::Node,
            ObjectId::Way(_) => Kind::Way,
            _ => return Default::default(),
        };
        sheet.paint(kind, zoom, &object.tags, || {
            data.parents(id).filter_map(|edge| {
                if !matches!(edge.parent, ObjectId::Relation(_)) {
                    return None;
                }
                let parent = data.get(edge.parent)?;
                (parent.metadata.visible != Some(false) && parent.metadata.action != Some(Action::Delete)).then_some(parent.tags.as_slice())
            })
        })
    }

    fn apply(&mut self) {
        match Sheet::parse(&self.draft) {
            Ok(sheet) => {
                self.active = Some(sheet);
                self.error.clear();
            }
            Err(error) => self.error = error,
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        let mut open = true;
        egui::Window::new(tl!("MapCSS styles")).open(&mut open).default_width(510.).vscroll(true).show(ctx, |ui| self.controls(ctx, ui));
        self.open = open;
    }

    pub(super) fn controls(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if self.loading.as_ref().is_some_and(|job| job.is_finished())
            && let Some(job) = self.loading.take()
        {
            match job.join().unwrap_or_else(|_| Err("Style reader stopped".into())) {
                Ok(source) => {
                    self.draft = source;
                    self.error.clear();
                }
                Err(e) => self.error = e,
            }
        }

        ui.label(tl!("Style the OSM working copy. Changes apply to this session only."));
        if self.loading.is_some() {
            ui.spinner();
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(tl!("Open MapCSS…")).clicked()
                && let Some(path) = crate::dialogs::pick_open(&["mapcss"], "MapCSS")
            {
                match std::thread::Builder::new().name("osm-mapcss".into()).spawn(move || read(&path)) {
                    Ok(job) => self.loading = Some(job),
                    Err(e) => self.error = e.to_string(),
                }
            }
            if ui.button(tl!("Public transport example")).clicked() {
                self.draft = TRANSIT.into();
                self.error.clear();
            }
            if ui.button(tl!("Copy")).clicked() {
                ctx.copy_text(self.draft.clone());
            }
        });
        ui.add(
            egui::TextEdit::multiline(&mut self.draft)
                .code_editor()
                .desired_rows(13)
                .desired_width(f32::INFINITY)
                .char_limit(rules::LIMIT + 1),
        );
        ui.horizontal_wrapped(|ui| {
            if ui.button(tl!("Apply")).clicked() {
                self.apply();
            }
            if ui.button(tl!("Use default style")).clicked() {
                self.active = None;
                self.error.clear();
            }
            ui.label(if self.active.is_some() { tl!("MapCSS active") } else { tl!("Default style active") });
        });
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, error_text(&self.error));
        }
        ui.weak(tl!("Use node, way or relation > member rules with tag and zoom filters. Maximum 64 KiB."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_draft_keeps_the_last_applied_style() {
        let mut styles = Styles { draft: TRANSIT.into(), ..Default::default() };
        styles.apply();
        assert!(styles.active.is_some());
        styles.draft = "node { symbol-size: -1; }".into();
        styles.apply();
        assert!(styles.active.is_some());
        assert!(styles.error.starts_with("Line 1"));
    }

    #[test]
    fn reset_keeps_the_style_and_unapplied_draft() {
        let mut panel = super::super::Panel::default();
        panel.styles.draft = TRANSIT.into();
        panel.styles.apply();
        panel.styles.draft = "unfinished".into();
        let fresh = panel.fresh();
        assert_eq!(fresh.styles.draft, "unfinished");
        assert!(fresh.styles.active.is_some());
    }
}
