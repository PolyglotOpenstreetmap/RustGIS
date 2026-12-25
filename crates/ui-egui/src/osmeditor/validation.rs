//! What the working copy is checked for. The rules are MapCSS: the active sheet's own when it has
//! any, otherwise the ones that come with the editor.
use super::*;
use layout::Which;
use rustgis_osm_editor::mapcss::{CHECKS, Finding, Level, Report, Sheet};

#[derive(Default)]
pub(super) struct State {
    report: Option<Report>,
    /// The active sheet, when the rules were its own.
    sheet: Option<Arc<Sheet>>,
    /// The copy was edited since the check.
    pub stale: bool,
}

impl Panel {
    pub(super) fn validated(&mut self, report: Report, sheet: Option<Arc<Sheet>>) {
        self.validation = State { report: Some(report), sheet, stale: false };
    }

    pub(super) fn validation_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(editor) = self.editor.clone() else { return };
        let own = self.styles.sheet.checks();
        ui.horizontal_wrapped(|ui| {
            let title = if self.validation.report.is_some() { tl!("Check again") } else { tl!("Check copy") };
            if ui.button(title).clicked() {
                let (sheet, copy) = (self.styles.sheet.clone(), editor.clone());
                self.start(ctx, false, move |cancel| {
                    let rules = if own { sheet.clone() } else { Arc::new(Sheet::parse(CHECKS)?) };
                    let report = rules.validate(&copy.document().snapshot, &|| !cancel.load(Ordering::Relaxed)).ok_or("Cancelled")?;
                    Ok(Done::Validated(report, own.then_some(sheet)))
                });
            }
            if ui.button(tl!("Edit rules")).on_hover_text(tl!("The rules are MapCSS, in the style panel.")).clicked() {
                self.set_open(Which::Styles, true);
            }
        });
        ui.weak(if own { tl!("Checks with the rules of the active MapCSS.") } else { tl!("Checks with the standard rules.") });
        let Some(report) = &self.validation.report else { return };
        if self.validation.stale {
            ui.weak(tl!("Edited since. Check again to update the list."));
        }
        let same = match &self.validation.sheet {
            Some(sheet) => Arc::ptr_eq(sheet, &self.styles.sheet),
            None => !own,
        };
        if !same {
            ui.weak(tl!("The rules changed since."));
        }
        if report.findings.is_empty() {
            ui.label(tl!("Nothing found in the loaded objects."));
        }
        let data = &editor.document().snapshot;
        let mut open = None;
        // The findings are sorted, so each rule's are together.
        for group in report.findings.chunk_by(|a, b| (a.level, &a.message) == (b.level, &b.message)) {
            open = rows(ui, data, group, self.id, self.validation.sheet.is_some()).or(open);
        }
        if report.more > 0 {
            ui.label(crate::i18n::fmt("and {n} more", &[("n", &report.more.to_string())]));
        }
        if let Some(id) = open {
            if data.get(id).is_some_and(|o| o.metadata.action != Some(Action::Delete)) {
                self.focus(id);
            } else {
                self.message = crate::i18n::fmt("Missing {object}", &[("object", &label(id))]);
            }
        }
    }
}

fn rows(ui: &mut egui::Ui, data: &Snapshot, group: &[Finding], selected: Option<ObjectId>, own: bool) -> Option<ObjectId> {
    let first = group.first()?;
    let (level, color) = match first.level {
        Level::Error => (tl!("Error"), ui.visuals().error_fg_color),
        Level::Warning => (tl!("Warning"), ui.visuals().warn_fg_color),
        Level::Other => (tl!("Note"), ui.visuals().text_color()),
    };
    // A rule's own text, which is data: only the bundled rules have a translation.
    let message = if own { first.message.as_str() } else { crate::i18n::t(&first.message) };
    let title = format!("{level} · {message} ({})", group.len());
    let mut open = None;
    egui::CollapsingHeader::new(egui::RichText::new(title).color(color))
        .id_salt((&first.message, first.level as u8))
        .default_open(first.level == Level::Error)
        .show(ui, |ui| {
            let height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical().max_height(8. * height).auto_shrink([false, true]).show_rows(
                ui,
                height,
                group.len(),
                |ui, range| {
                    for finding in group.get(range).unwrap_or_default() {
                        let text = names::line(&[&names::short(data, finding.id)]);
                        let row = ui.add(egui::Button::selectable(selected == Some(finding.id), text).truncate());
                        if row.on_hover_text(names::detail(data, finding.id)).clicked() {
                            open = Some(finding.id);
                        }
                    }
                },
            );
        });
    open
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn a_finding_selects_its_object_and_an_edit_marks_the_list_old() {
        let mut p = Panel::default();
        let text = r#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50" lon="4"/><relation id="7"/></osm>"#;
        p.select(&serde_json::json!({"object": "node 1", "text": text})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(420., 600.)).build_ui_state(
            |ui, p: &mut Panel| {
                let ctx = ui.ctx().clone();
                p.show(&ctx);
                if !p.busy() {
                    p.validation_panel(ui, &ctx);
                }
            },
            p,
        );
        h.step();
        h.get_by_label("Check copy").click();
        h.step();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while h.state().busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            h.step();
        }
        h.run_steps(3);
        assert!(h.query_by_label("Error · Relation without a type (1)").is_some());
        h.get_by_label("relation 7").click();
        h.run_steps(3);
        assert_eq!(h.state().id, Some(ObjectId::Relation(7)));
        assert!(!h.state().validation.stale);
        h.state_mut().commit(vec![Edit::Tag(ObjectId::Relation(7), "type".into(), Some("route".into()))]);
        assert!(h.state().validation.stale);

        // A sheet's own rules: another sheet with rules makes the list old, and their text stays as written.
        let check = |h: &mut Harness<'static, Panel>, rules: &str| {
            h.state_mut().styles.finish(Ok(Some(rules.into())));
            h.run_steps(2);
        };
        check(&mut h, r#"node {throwWarning: "Name";}"#);
        assert!(h.query_by_label("The rules changed since.").is_some());
        h.get_by_label("Check again").click();
        h.step();
        while h.state().busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            h.step();
        }
        crate::i18n::set_current(crate::i18n::Lang::from_code("fr").unwrap());
        h.run_steps(3);
        let kept = h.query_by_label_contains("Name (2)").is_some();
        crate::i18n::set_current(crate::i18n::Lang::EN);
        h.run_steps(2);
        assert!(kept && h.query_by_label("The rules changed since.").is_none());
        check(&mut h, r#"way {throwWarning: "Other";}"#);
        assert!(h.query_by_label("The rules changed since.").is_some());
    }
}
