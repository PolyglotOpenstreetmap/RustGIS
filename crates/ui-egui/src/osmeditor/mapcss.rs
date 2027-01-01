//! MapCSS for this working copy. A draft can be repaired while the last good sheet remains active.
use super::{Done, Panel, open_guard, write_bytes};
use rustgis_osm_editor::mapcss::{CHECKS, EXAMPLE, MAX_BYTES, STANDARD, Sheet, TRANSIT};
use std::{
    io::Read,
    path::Path,
    sync::{Arc, LazyLock},
};

pub(super) struct Styles {
    pub open: bool,
    /// The sheet applied last: what is checked, and drawn with unless it only checks.
    pub sheet: Arc<Sheet>,
    draft: String,
    /// The mapper's own rules, put aside while a bundled style is in the box.
    own: Option<String>,
    status: String,
}

/// The style of a new working copy. A test reads it, so it always parses.
fn standard() -> Arc<Sheet> {
    static SHEET: LazyLock<Arc<Sheet>> = LazyLock::new(|| Arc::new(Sheet::parse(STANDARD).unwrap_or_default()));
    SHEET.clone()
}

impl Default for Styles {
    fn default() -> Self {
        Self { open: false, sheet: standard(), draft: String::new(), own: None, status: String::new() }
    }
}

fn read(path: &Path) -> Result<String, String> {
    open_guard::check(path).map_err(|e| e.to_string())?;
    if !path.is_file() {
        return Err("Choose a regular MapCSS file".into());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("MapCSS exceeds 64 KiB".into());
    }
    String::from_utf8(bytes).map_err(|_| "MapCSS must be UTF-8".into())
}

// Translate only on the UI thread, including errors returned by the reader.
fn error_text(error: &str) -> String {
    use crate::i18n;
    if let Some((line, reason)) = error.strip_prefix("MapCSS line ").and_then(|s| s.split_once(" — ")) {
        return i18n::fmt("Line {line} — {reason}", &[("line", line), ("reason", i18n::t_raw(reason))]);
    }
    match error {
        "Choose a regular MapCSS file" => tl!("Choose a regular MapCSS file").into(),
        "MapCSS exceeds 64 KiB" => tl!("MapCSS exceeds 64 KiB").into(),
        other => i18n::t(other).into(),
    }
}

impl Styles {
    /// What the map is drawn with: a sheet of validation rules alone leaves the standard style.
    pub fn drawn(&self) -> Arc<Sheet> {
        if self.sheet.draws() { self.sheet.clone() } else { standard() }
    }

    fn load(&mut self, source: &str) {
        let bundled = [STANDARD, EXAMPLE, TRANSIT, CHECKS].contains(&self.draft.as_str());
        if !bundled && !self.draft.trim().is_empty() {
            self.own = Some(std::mem::take(&mut self.draft));
        }
        self.draft = source.into();
        self.status.clear();
    }

    fn apply(&mut self) {
        match Sheet::parse(&self.draft) {
            Ok(sheet) => {
                self.sheet = Arc::new(sheet);
                self.status = tl!("Style applied to this working copy.").into();
            }
            Err(error) => self.status = error,
        }
    }

    pub fn finish(&mut self, result: Result<Option<String>, String>) {
        match result {
            Ok(Some(source)) => {
                self.draft = source;
                self.apply();
            }
            Ok(None) => self.status = tl!("MapCSS file saved.").into(),
            Err(e) => self.status = e,
        }
    }
}

impl Panel {
    pub(super) fn style_window(&mut self, ctx: &egui::Context) {
        let mut open = true;
        egui::Window::new(tl!("MapCSS style")).open(&mut open).default_width(430.).vscroll(true).show(ctx, |ui| {
            self.style_controls(ctx, ui);
        });
        self.styles.open = open;
    }
    pub(super) fn style_controls(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        ui.label(tl!("Style the current working copy. Save a separate .mapcss file to reuse the style."));
        ui.add_enabled_ui(!self.busy(), |ui| {
            // Nothing chosen yet: the copy is drawn with the standard style.
            let fresh = self.styles.draft.is_empty() && !self.styles.sheet.checks();
            // One click shows a style on the map. Its rules are then in the box to change.
            ui.horizontal_wrapped(|ui| {
                for (title, source) in
                    [(tl!("Standard"), STANDARD), (tl!("Streets example"), EXAMPLE), (tl!("Public transport example"), TRANSIT)]
                {
                    if ui.selectable_label(self.styles.draft == source || (fresh && source == STANDARD), title).clicked() {
                        self.styles.load(source);
                        self.styles.apply();
                    }
                }
                if self.styles.own.is_some()
                    && ui.selectable_label(false, tl!("My rules")).clicked()
                    && let Some(own) = self.styles.own.take()
                {
                    self.styles.load(&own);
                    self.styles.apply();
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button(tl!("Open MapCSS…")).clicked()
                    && let Some(path) = crate::dialogs::pick_open(&["mapcss"], "MapCSS")
                {
                    self.start(ctx, false, move |_| Ok(Done::Style(read(Path::new(&path)).map(Some))));
                }
                if ui.button(tl!("Validation example")).clicked() {
                    self.styles.load(CHECKS);
                }
                if ui.button(tl!("Copy")).clicked() {
                    ctx.copy_text(self.styles.draft.clone());
                }
                if ui.add_enabled(self.styles.draft.len() <= MAX_BYTES, egui::Button::new(tl!("Save copy…"))).clicked()
                    && let Some(path) = crate::dialogs::pick_save("style.mapcss", &["mapcss"], "MapCSS")
                {
                    let text = self.styles.draft.clone();
                    self.start(ctx, true, move |cancel| {
                        let path = Path::new(&path);
                        let result = if path.extension().is_some_and(|s| s.eq_ignore_ascii_case("mapcss")) {
                            write_bytes(path, text.as_bytes(), cancel).map(|()| None)
                        } else {
                            Err("Choose a new .mapcss file".into())
                        };
                        Ok(Done::Style(result))
                    });
                }
            });
            if ui
                .add(
                    egui::TextEdit::multiline(&mut self.styles.draft)
                        .code_editor()
                        .desired_rows(14)
                        .desired_width(f32::INFINITY)
                        // Keep an extra character so an oversized paste cannot silently apply a truncated sheet.
                        .char_limit(MAX_BYTES + 1)
                        .hint_text("way[highway] { color: #e87934; width: 4; }"),
                )
                .changed()
            {
                self.styles.status.clear();
            }
            if self.styles.draft.len() > MAX_BYTES {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    tl!("Draft exceeds 64 KiB. Check for truncated text before applying or saving."),
                );
            }
            ui.horizontal(|ui| {
                if ui.add_enabled(self.styles.draft.len() <= MAX_BYTES, egui::Button::new(tl!("Apply"))).clicked() {
                    self.styles.apply();
                }
            });
        });
        if !self.styles.status.is_empty() {
            ui.label(error_text(&self.styles.status));
        }
        ui.weak(tl!("Supports nodes, ways, lines, areas and relation membership. Unsupported rules leave the active style unchanged."));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::data::osm::{model::ObjectId, xml};

    #[test]
    fn reset_keeps_the_style_and_unapplied_draft() -> Result<(), String> {
        let mut panel = Panel::default();
        panel.styles.draft = EXAMPLE.into();
        panel.styles.apply();
        panel.styles.draft = "unfinished".into();
        let fresh = panel.fresh();
        assert_eq!(fresh.styles.draft, "unfinished");
        let doc = xml::read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?;
        let way = doc.snapshot.get(ObjectId::Way(-2)).ok_or("Missing path")?;
        assert_eq!(fresh.styles.sheet.style(way, 15, false).width, Some(2.));
        Ok(())
    }

    #[test]
    fn own_rules_come_back_and_checks_alone_keep_the_drawing() {
        assert!(Sheet::parse(STANDARD).is_ok_and(|sheet| sheet.draws()));
        let mut styles = Styles::default();
        styles.load(EXAMPLE);
        assert_eq!(styles.own, None, "a bundled style is not the mapper's");
        styles.draft = "way { width: 9; }".into();
        styles.load(CHECKS);
        assert_eq!(styles.own.as_deref(), Some("way { width: 9; }"));
        styles.apply();
        assert!(styles.sheet.checks() && !styles.sheet.draws() && styles.drawn().draws());
    }

    #[test]
    fn mapcss_keeps_active_sheet_on_error() -> Result<(), String> {
        let doc = xml::read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?;
        let way = doc.snapshot.get(ObjectId::Way(-2)).ok_or("Missing path")?;
        let mut state = Styles::default();
        state.finish(Ok(Some(EXAMPLE.into())));
        assert_eq!(state.sheet.style(way, 15, false).width, Some(2.));
        state.finish(Ok(Some("way { width:broken; }".into())));
        assert!(state.status.contains("line 1"));
        assert_eq!(state.sheet.style(way, 15, false).width, Some(2.));
        Ok(())
    }
}
