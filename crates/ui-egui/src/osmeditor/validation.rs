//! What the working copy is checked for. The rules are MapCSS: the active sheet's own when it has
//! any, otherwise the ones that come with the editor.
use super::*;
use layout::Which;
use rustgis_osm_editor::mapcss::{CHECKS, Finding, Level, Report, Sheet};
use rustgis_transit::check::{self as transit, LeftOut};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct State {
    report: Option<Report>,
    /// The active sheet, when the rules were its own.
    sheet: Option<Arc<Sheet>>,
    /// The copy was edited since the check.
    pub stale: bool,
    /// What the public transport checks found, each test's findings together.
    routes: Option<transit::Report>,
    /// Which optional tests of routes and stops run.
    options: transit::Options,
}

/// What a click in the list of routes asks for.
enum Ask {
    /// The object, and the member by position.
    Show(ObjectId, Option<usize>),
    Fix(Vec<transit::Fix>),
}

impl State {
    /// Takes over the result for `routes` and leaves that of the others.
    pub fn routes_checked(&mut self, routes: &BTreeSet<i64>, new: transit::Report) {
        let Some(report) = &mut self.routes else { return };
        report.findings.retain(|f| !matches!(f.about, ObjectId::Relation(id) if routes.contains(&id)));
        report.findings.extend(new.findings);
        // A route that was corrected had findings, so it was checked. By now it can be left out or deleted.
        report.checked = report.checked.saturating_sub(routes.len()) + new.checked;
        report.not_compared.retain(|(route, _)| !routes.contains(route));
        report.not_compared.extend(new.not_compared);
        for left in report.left_out.values_mut() {
            left.retain(|r| !routes.contains(r));
        }
        for (why, left) in new.left_out {
            report.left_out.entry(why).or_default().extend(left);
        }
        report.left_out.retain(|_, left| !left.is_empty());
        grouped(report);
    }
}

fn grouped(report: &mut transit::Report) {
    report.findings.sort_by(|a, b| (a.level, a.test, a.text, a.about, &a.slots).cmp(&(b.level, b.test, b.text, b.about, &b.slots)));
}

impl Panel {
    pub(super) fn validated(&mut self, report: Report, sheet: Option<Arc<Sheet>>, mut routes: transit::Report) {
        grouped(&mut routes);
        let options = self.validation.options;
        self.validation = State { report: Some(report), sheet, stale: false, routes: Some(routes), options };
    }

    pub(super) fn validation_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(editor) = self.editor.clone() else { return };
        let own = self.styles.sheet.checks();
        ui.horizontal_wrapped(|ui| {
            let title = if self.validation.report.is_some() { tl!("Check again") } else { tl!("Check copy") };
            if ui.button(title).clicked() {
                let (sheet, copy, options) = (self.styles.sheet.clone(), editor.clone(), self.validation.options);
                self.start(ctx, false, move |cancel| {
                    let rules = if own { sheet.clone() } else { Arc::new(Sheet::parse(CHECKS)?) };
                    let report = rules.validate(&copy.document().snapshot, &|| !cancel.load(Ordering::Relaxed)).ok_or("Cancelled")?;
                    let go = || !cancel.load(Ordering::Relaxed);
                    let routes = transit::check(&copy.document().snapshot, None, options, &go).ok_or("Cancelled")?;
                    Ok(Done::Validated(report, own.then_some(sheet), routes))
                });
            }
            if ui.button(tl!("Edit rules")).on_hover_text(tl!("The rules are MapCSS, in the style panel.")).clicked() {
                self.set_open(Which::Styles, true);
            }
        });
        ui.weak(if own { tl!("Checks with the rules of the active MapCSS.") } else { tl!("Checks with the standard rules.") });
        // Above what comes and goes, so that they stay under the pointer.
        let hint = tl!("Routes should start and end at a stop position at the end of a way. Not every mapper adds stop positions.");
        let areas = tl!(
            "Stop areas without a stop position or a platform, stops in no stop area, and stop positions and platforms of one stop area in different routes."
        );
        let leisure = tl!("Bicycle, foot and horse routes whose ways don't all join.");
        let options = &mut self.validation.options;
        for (on, name, hint) in [
            (&mut options.ends, tl!("Check the ends of routes (6, 7)"), hint),
            (&mut options.stop_areas, tl!("Check stop areas (14 to 17)"), areas),
            (&mut options.leisure, tl!("Check bicycle, foot and horse routes for gaps (30)"), leisure),
        ] {
            self.validation.stale |= ui.checkbox(on, name).on_hover_text(hint).changed();
        }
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
        if report.findings.is_empty() && self.validation.routes.as_ref().is_none_or(|r| r.findings.is_empty()) {
            ui.label(tl!("Nothing found in the loaded objects."));
        }
        let data = &editor.document().snapshot;
        let mut open = None;
        // The findings are sorted, so each rule's are together.
        for group in report.findings.chunk_by(|a, b| (a.level, &a.message) == (b.level, &b.message)) {
            open = rows(ui, data, group, self.id, self.validation.sheet.is_some()).or(open);
        }
        let [errors, warnings, others] = report.more.map(|n| n.to_string());
        for (n, text) in report.more.into_iter().zip([
            crate::i18n::fmt("and {n} more errors", &[("n", &errors)]),
            crate::i18n::fmt("and {n} more warnings", &[("n", &warnings)]),
            crate::i18n::fmt("and {n} more notes", &[("n", &others)]),
        ]) {
            if n > 0 {
                ui.label(text);
            }
        }
        let asked = self.validation.routes.as_ref().and_then(|routes| route_rows(ui, data, routes, self.id));
        match asked {
            Some(Ask::Show(id, slot)) if matches!(id, ObjectId::Relation(_)) => {
                open = None;
                self.focus(id);
                self.slot = slot.unwrap_or_default() + 1;
                self.relation.reveal = true;
            }
            Some(Ask::Show(id, _)) => open = Some(id),
            Some(Ask::Fix(fixes)) => {
                drop(editor);
                self.fix_routes(ctx, &fixes);
                return;
            }
            None => {}
        }
        if let Some(id) = open {
            if data.live(id).is_some() {
                self.focus(id);
            } else {
                self.message = crate::i18n::fmt("Missing {object}", &[("object", &label(id))]);
            }
        }
    }
}

impl Panel {
    /// Applies the corrections as one undo step and checks their routes again. A route that changed
    /// since the check is left as it is, and said so.
    fn fix_routes(&mut self, ctx: &egui::Context, fixes: &[transit::Fix]) {
        let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else { return };
        let mut refused = vec![];
        let result = editor.together(|editor| {
            for fix in fixes {
                match fix.edits(&editor.document().snapshot).and_then(|edits| editor.apply(edits)) {
                    Ok(_) => {}
                    Err(e) => refused.push(e),
                }
            }
            Ok(())
        });
        let done = fixes.len() - refused.len();
        if done > 0 {
            self.touched();
        }
        self.message = match (result, refused.first()) {
            (Err(e), _) => e,
            (Ok(()), None) => crate::i18n::fmt("Corrected: {n}", &[("n", &done.to_string())]),
            (Ok(()), Some(e)) => crate::i18n::fmt(
                "Corrected: {n}. Not corrected: {left}. {reason}",
                &[("n", &done.to_string()), ("left", &refused.len().to_string()), ("reason", crate::i18n::t(e))],
            ),
        };
        let (Some(copy), options) = (self.editor.clone(), self.validation.options) else { return };
        let routes: BTreeSet<i64> = fixes.iter().map(transit::Fix::route).collect();
        self.start(ctx, false, move |cancel| {
            let go = || !cancel.load(Ordering::Relaxed);
            let report = transit::check(&copy.document().snapshot, Some(&routes), options, &go).ok_or("Cancelled")?;
            Ok(Done::Routes(routes, report))
        });
    }
}

/// A title that goes on below, as a longer one than the dock is wide would push the buttons out of it.
fn header(title: egui::RichText) -> egui::CollapsingHeader<'static> {
    egui::CollapsingHeader::new(title).wrap_mode(egui::TextWrapMode::Wrap)
}

/// The findings about public transport routes, by test, and the routes that weren't checked.
fn route_rows(ui: &mut egui::Ui, data: &Snapshot, report: &transit::Report, selected: Option<ObjectId>) -> Option<Ask> {
    let mut asked = None;
    let nothing = report.left_out.is_empty() && report.incomplete_areas.is_empty() && report.findings.is_empty();
    if report.checked + report.leisure + report.areas == 0 && nothing {
        return None;
    }
    ui.separator();
    ui.label(crate::i18n::fmt("Public transport routes checked: {n}", &[("n", &report.checked.to_string())]));
    if report.leisure > 0 {
        ui.label(crate::i18n::fmt("Bicycle, foot and horse routes checked: {n}", &[("n", &report.leisure.to_string())]));
    }
    if report.areas > 0 {
        ui.label(crate::i18n::fmt("Stop areas checked: {n}", &[("n", &report.areas.to_string())]));
    }
    let height = ui.spacing().interact_size.y;
    let area = |salt: &str| egui::ScrollArea::vertical().id_salt(salt.to_owned()).max_height(8. * height).auto_shrink([false, true]);
    for group in report.findings.chunk_by(|a, b| (a.test, a.text) == (b.test, b.text)) {
        let Some(first) = group.first() else { continue };
        let color = match first.level {
            transit::Level::Error => ui.visuals().error_fg_color,
            transit::Level::Warning => ui.visuals().warn_fg_color,
            transit::Level::Other => ui.visuals().text_color(),
        };
        let title = format!("{} · {} ({})", first.test, crate::i18n::t(first.text), group.len());
        header(egui::RichText::new(title).color(color)).id_salt(("osm-route-test", first.test, first.text)).show(ui, |ui| {
            let fixes: Vec<&transit::Fix> = group.iter().filter_map(|f| f.fix.as_ref()).collect();
            if fixes.len() > 1
                && ui
                    .button(crate::i18n::fmt("Fix all {n}", &[("n", &fixes.len().to_string())]))
                    .on_hover_text(crate::i18n::t(fixes.first().map(|f| f.what).unwrap_or_default()))
                    .clicked()
            {
                asked = Some(Ask::Fix(fixes.into_iter().cloned().collect()));
            }
            area(first.text).show_rows(ui, height, group.len(), |ui, range| {
                for finding in group.get(range).unwrap_or_default() {
                    ui.horizontal(|ui| {
                        if let Some(fix) = &finding.fix
                            && ui.button(tl!("Fix")).on_hover_text(crate::i18n::t(fix.what)).clicked()
                        {
                            asked = Some(Ask::Fix(vec![fix.clone()]));
                        }
                        if !finding.choices.is_empty() {
                            ui.menu_button(tl!("Fixes"), |ui| {
                                for (i, (name, fix)) in finding.choices.iter().enumerate() {
                                    // Only other routes give more than one.
                                    let name = crate::i18n::fmt("{n} · as route {refs}", &[("n", &(i + 1).to_string()), ("refs", name)]);
                                    if ui.button(name).on_hover_text(crate::i18n::t(fix.what)).clicked() {
                                        asked = Some(Ask::Fix(vec![fix.clone()]));
                                    }
                                }
                            });
                        }
                        let id = finding.about;
                        let member = finding.slots.first().and_then(|s| match data.get(id).map(|o| &o.element) {
                            Some(Element::Relation { members, .. }) => members.get(*s).map(|m| names::short(data, m.target)),
                            _ => None,
                        });
                        let more = finding.slots.len().saturating_sub(1);
                        let more = if more > 0 { format!("+{more}") } else { String::new() };
                        let text = names::line(&[&names::short(data, id), member.as_deref().unwrap_or_default(), &more, &finding.detail]);
                        let row = ui.add(egui::Button::selectable(selected == Some(id), text).truncate());
                        if row.on_hover_text(names::detail(data, id)).clicked() {
                            asked = Some(Ask::Show(id, finding.slots.first().copied()));
                        }
                    });
                }
            });
        });
    }
    // Left out isn't the same as good.
    let unread = report.unread();
    let routes = report.left_out.iter().map(|(why, routes)| {
        let text = match why {
            LeftOut::Incomplete => tl!("Not checked, as not all of the route is loaded"),
            LeftOut::OtherVersion => tl!("Not checked, as it isn't tagged public_transport:version=2"),
            LeftOut::OnDemand => tl!("Not checked, as it runs on demand"),
            LeftOut::Unsupported => tl!("Not checked, as there are no checks for this kind of route"),
            LeftOut::TooLarge => tl!("Not checked, as it has its stops and ways too many times"),
        };
        (text, routes)
    });
    let others = [
        (tl!("Not looked at to close a gap in another route, as it can't be read"), &unread),
        (tl!("Not checked, as not all of the stop area is loaded"), &report.incomplete_areas),
    ];
    for (text, routes) in routes.chain(others).filter(|(_, routes)| !routes.is_empty()) {
        header(egui::RichText::new(format!("{text} ({})", routes.len()))).id_salt(text).show(ui, |ui| {
            area(text).show_rows(ui, height, routes.len(), |ui, range| {
                for route in routes.get(range).unwrap_or_default() {
                    let id = ObjectId::Relation(*route);
                    if ui.add(egui::Button::selectable(selected == Some(id), names::short(data, id)).truncate()).clicked() {
                        asked = Some(Ask::Show(id, None));
                    }
                }
            });
        });
    }
    asked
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
    header(egui::RichText::new(title).color(color))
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
    use std::collections::BTreeMap;

    fn wait(h: &mut Harness<'static, Panel>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.step();
        while h.state().busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            h.step();
        }
        h.run_steps(3);
    }

    #[test]
    fn a_route_left_out_after_a_correction_is_no_longer_counted() {
        let report = |checked, too_large: Vec<i64>| {
            let left_out = if too_large.is_empty() { BTreeMap::new() } else { BTreeMap::from([(LeftOut::TooLarge, too_large)]) };
            transit::Report { checked, left_out, ..Default::default() }
        };
        let mut state = State { routes: Some(report(3, vec![])), ..Default::default() };
        let routes = BTreeSet::from([7]);
        state.routes_checked(&routes, report(1, vec![]));
        assert_eq!(state.routes, Some(report(3, vec![])));
        state.routes_checked(&routes, report(0, vec![7]));
        assert_eq!(state.routes, Some(report(2, vec![7])));
        // Deleted since: it is in no list.
        state.routes_checked(&BTreeSet::from([8]), report(0, vec![]));
        assert_eq!(state.routes, Some(report(1, vec![7])));
    }

    #[test]
    fn a_route_is_named_as_not_compared_while_a_gap_needs_it() {
        let report = |not_compared| transit::Report { not_compared, ..Default::default() };
        let mut state = State { routes: Some(report(vec![(7, 10), (8, 10)])), ..Default::default() };
        let unread = |state: &State| state.routes.as_ref().unwrap().unread();
        state.routes_checked(&BTreeSet::from([7]), report(vec![]));
        assert_eq!(unread(&state), [10], "8 still has its gap");
        state.routes_checked(&BTreeSet::from([8]), report(vec![(8, 11)]));
        assert_eq!(unread(&state), [11]);
        state.routes_checked(&BTreeSet::from([8]), report(vec![]));
        assert!(unread(&state).is_empty());
    }

    /// The correction itself closes the gap, and the list is that of a check of all routes.
    #[test]
    fn after_a_correction_the_routes_not_compared_are_those_of_a_new_check() {
        let mut text = String::from("<osm version='0.6'>");
        for n in 1..=6 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        for n in 1..=5 {
            text += &format!("<node id='1{n}' lat='0.0001' lon='0.00{n}5'><tag k='public_transport' v='platform'/></node>");
            text += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/></way>", n + 1);
        }
        let platform = |n: i64| format!("<member type='node' ref='{n}' role='platform'/>");
        let way = |n: i64| format!("<member type='way' ref='{n}' role=''/>");
        let gap = [platform(11), platform(15), way(1), way(4), way(5)].concat();
        // It has the ways the others lack, and its stop and way too many times to be read.
        let large = [&platform(11), &platform(15), &(1..=5).map(way).collect::<String>(), &platform(11).repeat(150), &way(1).repeat(150)];
        for (id, members) in [(7, gap.as_str()), (8, &gap), (10, &large.map(String::as_str).concat())] {
            text += &format!(
                "<relation id='{id}'>{members}<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/></relation>"
            );
        }
        text += "</osm>";
        let mut h = checked(&text);
        for left in [vec![(7, 10), (8, 10)], vec![(8, 10)], vec![]] {
            let panel = h.state();
            let snapshot = &panel.editor.as_ref().unwrap().document().snapshot;
            let fresh = transit::check(snapshot, None, panel.validation.options, &|| true).unwrap();
            let shown = &panel.validation.routes.as_ref().unwrap().not_compared;
            assert_eq!((shown, &fresh.not_compared), (&left, &left));
            if left.is_empty() {
                break;
            }
            let title = format!("11 · Problem between two stops, with one automatic fix ({})", left.len());
            if h.query_by_label("Fix").is_none() {
                h.get_by_label(&title).click();
                h.run_steps(20);
            }
            h.get_all_by_label("Fix").next().unwrap().click();
            wait(&mut h);
        }
    }

    /// The panel after "Check copy".
    fn checked(text: &str) -> Harness<'static, Panel> {
        checked_at(text, 700.)
    }

    fn checked_at(text: &str, width: f32) -> Harness<'static, Panel> {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": "node 1", "text": text})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(width, 700.)).allow_missing_glyphs().build_ui_state(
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
        wait(&mut h);
        h
    }

    fn members(h: &Harness<'static, Panel>, id: i64) -> String {
        match &h.state().editor.as_ref().unwrap().document().snapshot.get(ObjectId::Relation(id)).unwrap().element {
            Element::Relation { members, .. } => members.iter().map(|m| label(m.target)).collect::<Vec<_>>().join(" "),
            _ => String::new(),
        }
    }

    #[test]
    fn a_gap_is_filled_with_the_variant_chosen_from_the_menu() {
        let mut text = String::from("<osm version='0.6'>");
        for n in 1..=6 {
            let stop = if [1, 5].contains(&n) {
                format!("<tag k='public_transport' v='stop_position'/><tag k='bus' v='yes'/><tag k='name' v='Stop {n}'/>")
            } else {
                String::new()
            };
            text += &format!("<node id='{n}' lat='{}' lon='0.00{n}'>{stop}</node>", if n == 6 { 0.001 } else { 0. });
        }
        for (id, nodes) in [(1, [1, 2].as_slice()), (2, &[2, 3]), (3, &[3, 4]), (4, &[4, 5]), (5, &[2, 6]), (6, &[6, 4])] {
            let nodes: String = nodes.iter().map(|n| format!("<nd ref='{n}'/>")).collect();
            text += &format!("<way id='{id}'>{nodes}<tag k='highway' v='primary'/></way>");
        }
        for (id, ways) in [(7, [1, 4].as_slice()), (8, &[1, 2, 3, 4]), (9, &[1, 5, 6, 4])] {
            let ways: String = ways.iter().map(|w| format!("<member type='way' ref='{w}' role=''/>")).collect();
            text += &format!(
                "<relation id='{id}'><member type='node' ref='1' role='stop'/><member type='node' ref='5' role='stop'/>{ways}<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='ref' v='L{id}'/><tag k='public_transport:version' v='2'/></relation>"
            );
        }
        text += "</osm>";
        let mut h = checked(&text);
        assert!(h.query_by_label("Nothing found in the loaded objects.").is_none(), "a route has a gap");
        let title = "12 · Problem between two stops, with several fixes to choose from (1)";
        h.get_by_label(title).click();
        h.run_steps(20);
        h.get_by_label("Fixes").click();
        h.run_steps(3);
        assert!(h.query_by_label("1 · as route L8").is_some(), "both variants are offered");
        h.get_by_label("2 · as route L9").click();
        wait(&mut h);
        assert_eq!(members(&h, 7), "node 1 node 5 way 1 way 5 way 6 way 4");
        assert!(h.query_by_label(title).is_none());
    }

    #[test]
    fn stop_areas_and_leisure_routes_are_checked_when_ticked() {
        let text = "<osm version='0.6'><node id='1' lat='0' lon='0'><tag k='public_transport' v='platform'/><tag k='name' v='Kerk'/></node><node id='2' lat='0' lon='0.001'><tag k='public_transport' v='platform'/><tag k='name' v='Markt'/></node><node id='3' lat='0' lon='0.002'/><node id='4' lat='0' lon='0.003'/><node id='5' lat='0' lon='0.004'/><node id='6' lat='0' lon='0.005'/><way id='1'><nd ref='3'/><nd ref='4'/><tag k='highway' v='path'/></way><way id='2'><nd ref='5'/><nd ref='6'/><tag k='highway' v='path'/></way><relation id='7'><member type='node' ref='1' role='platform'/><tag k='type' v='public_transport'/><tag k='public_transport' v='stop_area'/></relation><relation id='8'><member type='way' ref='1' role=''/><member type='way' ref='2' role=''/><tag k='type' v='route'/><tag k='route' v='foot'/></relation></osm>";
        let mut h = checked(text);
        let (area, stop) = ("14 · Stop area has no stop position (1)", "16 · Stop position or platform is in no stop area (1)");
        let gap = "30 · There is a gap in the bicycle, foot or horse route (1)";
        assert!([area, stop, gap].iter().all(|t| h.query_by_label(t).is_none()), "not without being asked");
        h.get_by_label("Check stop areas (14 to 17)").click();
        h.get_by_label("Check bicycle, foot and horse routes for gaps (30)").click();
        h.run_steps(3);
        assert!(h.state().validation.stale);
        h.get_by_label("Check again").click();
        wait(&mut h);
        for told in [area, gap, "Stop areas checked: 1", "Bicycle, foot and horse routes checked: 1"] {
            assert!(h.query_by_label(told).is_some(), "{told}: {:?}", h.state().validation.routes);
        }
        // A stop isn't a relation: it is selected itself.
        h.get_by_label(stop).click();
        h.run_steps(20);
        h.get_by_label_contains("Markt").click();
        h.run_steps(3);
        assert_eq!(h.state().id, Some(ObjectId::Node(rustgis_data::osm::model::NodeId(2))));
    }

    #[test]
    fn long_titles_stay_within_the_dock() {
        let text = "<osm version='0.6'><relation id='9'><member type='way' ref='99' role=''/><tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/></relation></osm>";
        let h = checked_at(text, 220.);
        let title = h.get_by_label("Not checked, as not all of the route is loaded (1)").rect();
        assert!(title.min.x >= 0. && title.max.x <= 220., "{title:?}");
    }

    #[test]
    fn a_route_is_corrected_from_the_list_and_left_out_ones_are_named() {
        let mut text = String::from("<osm version='0.6'>");
        for n in 1..=5 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        for n in 1..=4 {
            text += &format!("<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/></way>", n + 1);
        }
        for (id, ways) in [(7, [1, 3, 2, 4]), (8, [1, 2, 4, 3]), (9, [1, 2, 3, 99])] {
            let ways: String = ways.iter().map(|w| format!("<member type='way' ref='{w}' role=''/>")).collect();
            text += &format!(
                "<relation id='{id}'>{ways}<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/></relation>"
            );
        }
        text += "</osm>";
        let mut h = checked(&text);
        let title = |n: u8| format!("4 · Route contains a gap that can be fixed by sorting ({n})");
        assert!(h.query_by_label("Not checked, as not all of the route is loaded (1)").is_some());
        h.get_by_label(&title(2)).click();
        h.run_steps(20);
        h.get_all_by_label("Fix").next().unwrap().click();
        wait(&mut h);
        assert!(h.query_by_label(&title(1)).is_some(), "only the other is left");
        assert_eq!(members(&h, 7), "way 1 way 2 way 3 way 4");
        h.get_by_label("Bus route · Primary road").click();
        h.run_steps(3);
        assert_eq!((h.state().id, h.state().slot), (Some(ObjectId::Relation(8)), 3));
        h.get_by_label("Fix").click();
        wait(&mut h);
        assert_eq!(members(&h, 8), "way 1 way 2 way 3 way 4");
        assert!(h.query_by_label(&title(1)).is_none());
    }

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
