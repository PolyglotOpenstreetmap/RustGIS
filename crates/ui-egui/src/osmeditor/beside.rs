//! "Ways and Stops": the members of a route in two columns, each stop beside the way it is at.
use super::relation::paint_join;
use super::*;
use egui::Color32;
use rustgis_engine::data::osm::pt::RouteError;
use rustgis_osm_editor::edit::members::Join;
use rustgis_transit::beside::{self, Added, Beside, Problem, Row};
use std::collections::BTreeSet;

/// What a button above the columns asks for.
enum Ask {
    Go(usize),
    Reverse,
    Add,
}

impl Panel {
    /// The two ways to show the members of a public transport route, and whether it is the columns.
    /// The route is laid out here, once after each edit: it is only one, and the panel waits for it.
    pub(super) fn columns_tab(&mut self, ui: &mut egui::Ui, data: &Snapshot, route: i64) -> bool {
        if self.relation.beside.as_ref().is_none_or(|(own, _)| *own != route) {
            self.relation.beside = Some((route, beside::beside(data, route)));
        }
        if let Some((_, Err(why))) = self.relation.beside {
            if why == RouteError::TooLarge {
                ui.weak(crate::i18n::t(beside::refusal(why)));
            }
            return false;
        }
        let mut edit = false;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.beside, false, tl!("Member list"));
            ui.selectable_value(&mut self.beside, true, tl!("Ways and Stops")).on_hover_text(tl!("The stops next to the ways they are at"));
            let hint = tl!("Opens the route in an editor that stays while you select what to add to it on the map.");
            edit = ui.button(tl!("Edit route…")).on_hover_text(hint).clicked();
        });
        if edit {
            self.edit_route(route);
            return false;
        }
        self.beside
    }

    /// The columns, and the edits a button in them asks for.
    pub(super) fn columns(&mut self, ui: &mut egui::Ui, data: &Snapshot, route: i64, members: &[Member], docked: bool) -> Vec<Edit> {
        // Out of the panel, so that rows can be chosen while it is read.
        let Some((own, Ok(found))) = self.relation.beside.take() else { return vec![] };
        self.slot = self.slot.clamp(1, members.len() + 1);
        self.relation.follow(self.slot, members.len());
        let asked = buttons(ui, &found, &self.relation.rows);
        ui.columns(2, |sides| {
            if let [ways, stops] = sides {
                heading(ways, &found);
                stops.strong(tl!("Stops"));
            }
        });
        let height = ui.spacing().interact_size.y;
        let rows = if docked { 9. } else { ((ui.clip_rect().height() - 260.) / height).clamp(5., 40.).floor() };
        let mut area = egui::ScrollArea::vertical().id_salt(("osm-beside", route)).max_height(rows * height);
        if self.relation.reveal || self.relation.loaded.is_none() {
            let chosen = self.slot.checked_sub(1);
            let at = found.rows.iter().position(|r| r.way == chosen || r.stop == chosen).unwrap_or(0);
            area = area.vertical_scroll_offset(at.saturating_sub(2) as f32 * (height + ui.spacing().item_spacing.y));
            self.relation.reveal = false;
        }
        let modifiers = ui.input(|i| i.modifiers);
        area.show_rows(ui, height, found.rows.len(), |ui, range| {
            for row in found.rows.get(range).unwrap_or_default() {
                ui.columns(2, |sides| {
                    let [left, right] = sides else { return };
                    let way = way(left, data, members, &found, row, &self.relation.rows, height);
                    if let Some(slot) = way.or(stop(right, data, members, &found, row, &self.relation.rows)) {
                        self.relation.choose(slot, &mut self.slot, modifiers);
                    }
                });
            }
        });
        self.relation.beside = Some((own, Ok(found)));
        match asked {
            Some(Ask::Go(slot)) => {
                self.relation.choose(slot, &mut self.slot, egui::Modifiers::NONE);
                self.relation.reveal = true;
            }
            Some(Ask::Reverse) => match beside::reverse(data, route, &self.relation.rows).map(|fix| fix.edits(data)) {
                Some(Ok(edits)) => return edits,
                Some(Err(e)) => self.message = crate::i18n::t(&e).to_owned(),
                None => self.message = tl!("No change").into(),
            },
            Some(Ask::Add) => {
                let chosen = self.relation.rows.clone();
                self.find_ways(ui.ctx(), route, chosen);
            }
            None => {}
        }
        vec![]
    }

    /// Puts the ways in the route, selects them, and says which are uncertain.
    pub(super) fn ways_found(&mut self, added: &Added) {
        let edits = match (&added.fix, &self.editor) {
            (Some(fix), Some(editor)) => match fix.edits(&editor.document().snapshot) {
                Ok(edits) => edits,
                Err(e) => {
                    self.message = crate::i18n::t(&e).to_owned();
                    return;
                }
            },
            _ => vec![],
        };
        if !edits.is_empty() {
            if !self.commit(edits) {
                return;
            }
            let (Some(fix), Some(editor)) = (&added.fix, &self.editor) else { return };
            if let Some(Element::Relation { members, .. }) =
                editor.document().snapshot.get(ObjectId::Relation(fix.route())).map(|o| &o.element)
            {
                let new = |m: &Member| matches!(m.target, ObjectId::Way(id) if added.ways.contains(&id));
                let rows: BTreeSet<usize> = members.iter().enumerate().filter(|(_, m)| new(m)).map(|(slot, _)| slot).collect();
                let route = fix.route();
                self.ways_added(route, added, &rows);
                if self.id == Some(ObjectId::Relation(route)) {
                    self.slot = rows.first().map_or(1, |slot| slot + 1);
                    self.relation.rows = rows;
                    self.relation.among = None;
                    self.relation.reveal = true;
                }
            }
        }
        let mut text = vec![crate::i18n::fmt("Ways added: {n}", &[("n", &added.ways.len().to_string())])];
        if added.guesses > 0 {
            text.push(crate::i18n::fmt("A guess, as another way is as near: {n}", &[("n", &added.guesses.to_string())]));
        }
        if !added.without.is_empty() {
            text.push(crate::i18n::fmt("Stops without a suitable way within 30 m: {n}", &[("n", &added.without.len().to_string())]));
        }
        if added.unread > 0 {
            text.push(crate::i18n::fmt("Other routes here that are too large to look at: {n}", &[("n", &added.unread.to_string())]));
        }
        self.message = names::line(&text.iter().map(String::as_str).collect::<Vec<_>>());
    }
}

fn buttons(ui: &mut egui::Ui, found: &Beside, chosen: &BTreeSet<usize>) -> Option<Ask> {
    let mut asked = None;
    ui.horizontal_wrapped(|ui| {
        for (forward, title) in [(false, tl!("Previous gap")), (true, tl!("Next gap"))] {
            let gap = found.next_gap(chosen, forward);
            if ui.add_enabled(gap.is_some(), egui::Button::new(title)).clicked() {
                asked = gap.map(Ask::Go);
            }
        }
        let hint =
            tl!("Reverses the selected members, or all if fewer than two are selected. The ways and the stops are reversed separately.");
        if ui.button(tl!("Reverse")).on_hover_text(hint).clicked() {
            asked = Some(Ask::Reverse);
        }
        let hint =
            tl!("Adds a way for the selected stops that have none, or for all of them if none is selected. Only loaded ways are used.");
        let add = ui.add_enabled(found.without_way(), egui::Button::new(tl!("Add the ways next to the stops")));
        if add.on_hover_text(hint).on_disabled_hover_text(tl!("Every stop is at a way of the route.")).clicked() {
            asked = Some(Ask::Add);
        }
    });
    asked
}

/// The number of a visit, in the color of the leg that starts there, as "Show legs" draws it.
pub(super) fn badge(ui: &mut egui::Ui, found: &Beside, slot: usize) {
    if let Some(visit) = found.visits.get(&slot) {
        // The last stop has the leg that ends there.
        let last = found.visits.values().max().copied().unwrap_or(0);
        let color = stops::leg_color((*visit).min(last.saturating_sub(1)));
        let ink = if color.intensity() > 0.5 { Color32::BLACK } else { Color32::WHITE };
        egui::Frame::new().fill(color).corner_radius(4).inner_margin(egui::Margin::symmetric(4, 0)).show(ui, |ui| {
            ui.set_min_width(14.);
            ui.label(egui::RichText::new((visit + 1).to_string()).strong().color(ink));
        });
    }
}

pub(super) fn way_hint(data: &Snapshot, member: &Member, slot: usize, beyond: bool, twice: bool) -> String {
    let mut hint = names::line(&[&format!("#{}", slot + 1), &names::detail(data, member.target)]);
    if beyond {
        hint = format!("{hint}\n{}", tl!("Before the first stop or after the last one"));
    }
    if twice {
        hint = format!("{hint}\n{}", tl!("In the route more than once"));
    }
    hint
}

pub(super) fn stop_hint(data: &Snapshot, member: &Member, slot: usize, problem: Problem) -> String {
    let hint = names::line(&[&format!("#{}", slot + 1), &names::detail(data, member.target), member.role.as_deref().unwrap_or_default()]);
    let problem = match problem {
        Problem::None => return hint,
        Problem::NoWay => tl!("None of the ways of the route passes this stop"),
        Problem::NotLoaded => tl!("Its way isn't known, as not all members are in this copy"),
        Problem::OutOfOrder => tl!("The route passes this stop earlier or later than it is listed"),
    };
    format!("{hint}\n{problem}")
}

/// How whole the route is, above the ways.
fn heading(ui: &mut egui::Ui, found: &Beside) {
    ui.horizontal(|ui| {
        ui.strong(tl!("Ways"));
        let error = ui.visuals().error_fg_color;
        if !found.gaps.is_empty() {
            ui.colored_label(error, crate::i18n::fmt("{n} gaps", &[("n", &found.gaps.len().to_string())]));
        }
        if !found.complete {
            ui.label("?").on_hover_text(tl!("Not all members are in this copy, so there can be other gaps."));
        } else if found.whole() {
            let hint = tl!("The ways are connected from the first to the last, and all stops are at one of them.");
            ui.colored_label(Color32::from_rgb(46, 139, 87), "✔").on_hover_text(hint);
        }
    });
}

fn way(
    ui: &mut egui::Ui,
    data: &Snapshot,
    members: &[Member],
    found: &Beside,
    row: &Row,
    chosen: &BTreeSet<usize>,
    height: f32,
) -> Option<usize> {
    let Some((slot, member)) = row.way.filter(|_| row.first).and_then(|slot| Some((slot, members.get(slot)?))) else {
        if row.problem == Problem::NoWay {
            ui.colored_label(ui.visuals().error_fg_color, tl!("no way for this stop"));
        } else {
            ui.allocate_space(egui::vec2(10., height));
        }
        return None;
    };
    let before = (0..slot).rev().find(|s| !found.is_stop(*s));
    let held = |slot: usize| members.get(slot).is_some_and(|m| matches!(m.target, ObjectId::Way(_)) && data.get(m.target).is_some());
    let join = match before {
        None => Join::None,
        Some(before) if found.gaps.contains(&before) => Join::Gap,
        Some(before) if held(before) && held(slot) => Join::Connected,
        Some(_) => Join::Unknown,
    };
    ui.horizontal(|ui| {
        paint_join(ui, join, height);
        let beyond = found.beyond(slot);
        let mut text = egui::RichText::new(names::short(data, member.target));
        if beyond {
            text = text.color(ui.visuals().error_fg_color);
        }
        let mut button = egui::Button::selectable(chosen.contains(&slot), text).truncate();
        let twice = found.repeated.contains(&slot);
        if twice && !chosen.contains(&slot) {
            button = button.fill(ui.visuals().warn_fg_color.gamma_multiply(0.18));
        }
        let hint = way_hint(data, member, slot, beyond, twice);
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| ui.add(button).on_hover_text(hint).clicked()).inner
    })
    .inner
    .then_some(slot)
}

fn stop(ui: &mut egui::Ui, data: &Snapshot, members: &[Member], found: &Beside, row: &Row, chosen: &BTreeSet<usize>) -> Option<usize> {
    let slot = row.stop?;
    let member = members.get(slot)?;
    ui.horizontal(|ui| {
        badge(ui, found, slot);
        let mut text = egui::RichText::new(names::short(data, member.target));
        if matches!(row.problem, Problem::NoWay | Problem::OutOfOrder) {
            text = text.color(ui.visuals().error_fg_color);
        }
        let hint = stop_hint(data, member, slot, row.problem);
        let button = egui::Button::selectable(chosen.contains(&slot), text).truncate();
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| ui.add(button).on_hover_text(hint).clicked()).inner
    })
    .inner
    .then_some(slot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    fn panel(ways: &[i64]) -> Harness<'static, Panel> {
        let mut text = String::from("<osm version='0.6'>");
        for n in 1..=5 {
            text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>");
        }
        for n in 1..=4 {
            text += &format!(
                "<node id='1{n}' lat='0.0001' lon='0.00{n}5'><tag k='public_transport' v='platform'/><tag k='name' v='Stop {n}'/></node>"
            );
            text += &format!(
                "<way id='{n}'><nd ref='{n}'/><nd ref='{}'/><tag k='highway' v='primary'/><tag k='name' v='Street {n}'/></way>",
                n + 1
            );
        }
        let stops: String = (1..=4).map(|n| format!("<member type='node' ref='1{n}' role='platform'/>")).collect();
        let ways: String = ways.iter().map(|n| format!("<member type='way' ref='{n}' role=''/>")).collect();
        text += &format!(
            "<relation id='9'>{stops}{ways}<tag k='type' v='route'/><tag k='route' v='bus'/><tag k='public_transport:version' v='2'/></relation></osm>"
        );
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": "relation 9", "text": text})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(420., 800.)).allow_missing_glyphs().build_ui_state(
            |ui, p: &mut Panel| {
                let ctx = ui.ctx().clone();
                p.show(&ctx);
                if let Some(id) = p.id
                    && !p.busy()
                {
                    p.relation_panel(ui, id);
                }
            },
            p,
        );
        h.run_steps(3);
        h.get_by_label("Ways and Stops").click();
        h.run_steps(3);
        h
    }

    fn members(h: &Harness<'static, Panel>) -> String {
        match &h.state().editor.as_ref().unwrap().document().snapshot.get(ObjectId::Relation(9)).unwrap().element {
            Element::Relation { members, .. } => {
                members.iter().map(|m| xml::identity(m.target).1.to_string()).collect::<Vec<_>>().join(" ")
            }
            _ => String::new(),
        }
    }

    #[test]
    fn the_ways_next_to_the_stops_are_added_and_undone() {
        let mut h = panel(&[1, 4]);
        assert!(h.query_by_label("1 gaps").is_some());
        assert_eq!(h.get_all_by_label("no way for this stop").count(), 2);
        // Beside its way, in the same row.
        let (way, stop) = (h.get_by_label("Street 4").rect(), h.get_by_label("Stop 4").rect());
        assert!((way.center().y - stop.center().y).abs() < 1. && way.max.x <= stop.min.x, "{way:?} {stop:?}");
        h.get_by_label("Add the ways next to the stops").click();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.step();
        while h.state().busy() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::yield_now();
            h.step();
        }
        h.run_steps(3);
        assert_eq!(members(&h), "11 12 13 14 1 2 3 4");
        assert_eq!(h.state().relation.rows, BTreeSet::from([5, 6]));
        assert_eq!(h.state().message, "Ways added: 2");
        assert!(h.query_by_label("✔").is_some() && h.query_by_label("no way for this stop").is_none());
        h.state_mut().history(true);
        h.run_steps(3);
        assert_eq!(members(&h), "11 12 13 14 1 4");
        assert!(h.query_by_label("1 gaps").is_some());
    }

    #[test]
    fn members_are_chosen_moved_and_reversed_within_their_column() {
        let mut h = panel(&[1, 2, 3, 4]);
        h.get_by_label("Street 1").click();
        h.run_steps(3);
        assert_eq!(h.state().slot, 5);
        // Up is where the stops are.
        h.get_by_label("Move up").click();
        h.run_steps(3);
        assert_eq!(members(&h), "11 12 13 14 1 2 3 4");
        h.get_by_label("Move down").click();
        h.run_steps(3);
        assert_eq!(members(&h), "11 12 13 14 2 1 3 4");
        h.get_by_label("Next gap").click();
        h.run_steps(3);
        assert!(h.state().slot > 4, "{}", h.state().slot);
        h.get_by_label("Reverse").click();
        h.run_steps(3);
        assert_eq!(members(&h), "14 13 12 11 4 3 1 2");
        // It stays for the next route, and an object that isn't one has no columns.
        assert!(h.state().beside);
        h.get_by_label("Member list").click();
        h.run_steps(3);
        assert!(h.query_by_label("Next gap").is_none());
    }
}
