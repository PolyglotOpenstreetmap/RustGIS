//! Read-only route visits. Only owned display data crosses the worker boundary.
use super::*;
use rustgis_engine::data::osm::pt::{self, Access, Evidence, Pairing};

use egui::Color32;
use std::collections::BTreeMap;

pub(super) struct Report {
    pub(super) route: i64,
    summary: Summary,
    pub(super) show_legs: bool,
    pub(super) colors: BTreeMap<(i64, usize), Color32>,
    departures: Vec<Result<Color32, pt::Unresolved>>,
    rows: Vec<Row>,
    issues: Vec<String>,
}

struct Row {
    name: String,
    sources: Vec<(usize, String, String)>,
    detail: String,
    /// The stop area that pairs the two, when the detail gives its name and not its ID.
    area: Option<ObjectId>,
}

impl Row {
    fn hint(&self) -> String {
        names::line(&[&self.detail, &self.area.map(label).unwrap_or_default()])
    }
}

pub(super) fn leg_color(i: usize) -> Color32 {
    egui::ecolor::Hsva::new((i as f32 * 0.618034 + 0.56).fract(), 0.86, 0.82, 1.).into()
}

#[derive(Default)]
struct Mix {
    last: Option<usize>,
    rgb: [u64; 3],
    count: u64,
}

impl Mix {
    fn add(&mut self, leg: usize, color: Color32) {
        // Legs are visited in order. A retraced edge contributes once per leg.
        if self.last == Some(leg) {
            return;
        }
        self.last = Some(leg);
        self.count += 1;
        for (sum, c) in self.rgb.iter_mut().zip(color.to_array()) {
            *sum += u64::from(c);
        }
    }

    fn color(self) -> Color32 {
        let [r, g, b] = self.rgb.map(|n| (n / self.count.max(1)) as u8);
        Color32::from_rgb(r, g, b)
    }
}

/// What the trip amounts to, worded on the UI thread, where the language is set.
struct Summary {
    shape: pt::Shape,
    resolved: usize,
    legs: usize,
    repeated: usize,
}

impl Summary {
    fn text(&self) -> String {
        let count = |text, n: usize| crate::i18n::fmt(text, &[("n", &n.to_string()), ("all", &self.legs.to_string())]);
        let mut parts = vec![match self.shape {
            pt::Shape::Empty => tl!("Fewer than two stops: nothing to travel.").to_owned(),
            pt::Shape::Open => tl!("One way, from the first stop to the last").to_owned(),
            pt::Shape::Loop => tl!("A loop: it ends where it begins").to_owned(),
        }];
        if self.legs > 0 {
            parts.push(count("{n} of {all} legs traced along the ways", self.resolved));
        }
        if self.repeated > 0 {
            parts.push(count("visited more than once: {n}", self.repeated));
        }
        parts.join(" · ")
    }
}

fn inspect(data: &Snapshot, route: i64) -> Result<Report, String> {
    let name = names::own(data, ObjectId::Relation(route)).unwrap_or_else(|| label(ObjectId::Relation(route)));
    let trip = pt::trip(data, route).map_err(|e| match e {
        pt::RouteError::TooLarge => {
            format!("{name} passes too many way segments to trace in the memory left. Open a smaller area or close other data.")
        }
        e => format!("Cannot inspect {name} ({e:?})"),
    })?;
    let summary = Summary { shape: trip.shape, resolved: trip.resolved(), legs: trip.legs.paths.len(), repeated: trip.repeated().len() };
    let pt::Trip { stops, legs, .. } = trip;
    let issues = stops.issues.iter().map(|(slot, issue)| format!("#{}  {issue:?}", slot.position + 1)).collect();
    let mut rows = Vec::new();
    for visit in stops.visits {
        let mut name = None;
        let mut sources = Vec::new();
        let mut add = |kind: &str, s: pt::Source<'_>| {
            let id = s.member.target;
            let slot = s.occurrence.position + 1;
            name = name.or_else(|| data.get(id)?.tags.iter().find(|(k, v)| k == "name" && !v.trim().is_empty()).map(|(_, v)| v.as_str()));
            let hint = format!("{} · {:?} · {}", label(id), s.state, s.member.role.as_deref().unwrap_or_default());
            sources.push((slot, format!("{kind} #{slot}"), hint));
        };
        match visit.evidence {
            Evidence::Stop(s) => add(tl!("Stop"), s),
            Evidence::Platform(s) => add(tl!("Platform"), s),
            Evidence::Pair { stop, platform } => {
                add(tl!("Stop"), stop);
                add(tl!("Platform"), platform);
            }
        }
        let mut area = None;
        let mut detail = match visit.pairing {
            Some(Pairing::StopArea(id)) => {
                let name = names::own(data, ObjectId::Relation(id));
                area = name.is_some().then_some(ObjectId::Relation(id));
                format!("{} {}", tl!("Stop area"), name.unwrap_or_else(|| id.to_string()))
            }
            Some(Pairing::Name) => tl!("Same name").to_string(),
            Some(Pairing::Nearby) => tl!("Within 30 m").to_string(),
            Some(Pairing::Provisional) => tl!("Provisional").to_string(),
            None => String::new(),
        };
        let access = match visit.access {
            Access::EntryOnly => tl!("Entry only"),
            Access::ExitOnly => tl!("Exit only"),
            Access::Mixed => tl!("Mixed access"),
            Access::Both => "",
        };
        if !access.is_empty() {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(access);
        }
        rows.push(Row { name: name.unwrap_or("—").to_owned(), sources, detail, area });
    }
    let mut mixes = BTreeMap::<_, Mix>::new();
    let mut departures = Vec::new();
    let mut end = 0;
    for (i, path) in legs.paths.into_iter().enumerate() {
        departures.push(path.and_then(|range| {
            if range.start < end {
                return Err(pt::Unresolved::OutOfOrder);
            }
            end = range.end;
            let color = leg_color(i);
            for edge in &legs.edges[range] {
                mixes.entry((edge.way, edge.index)).or_default().add(i, color);
            }
            Ok(color)
        }));
    }
    let colors = mixes.into_iter().map(|(key, mix)| (key, mix.color())).collect();
    Ok(Report { route, summary, rows, issues, show_legs: false, colors, departures })
}

impl Panel {
    /// The selected relation, when it is a route.
    pub(super) fn route(&self) -> Option<i64> {
        let Some(ObjectId::Relation(route)) = self.id else { return None };
        let object = self.editor.as_ref()?.document().snapshot.get(ObjectId::Relation(route))?;
        object.tags.iter().any(|(k, v)| k == "type" && v == "route").then_some(route)
    }

    pub(super) fn inspect_stops(&mut self, ctx: &egui::Context) {
        let (Some(route), Some(editor)) = (self.route(), self.editor.clone()) else { return };
        self.start(ctx, false, move |_| inspect(&editor.document().snapshot, route).map(Done::Stops));
    }

    /// Offered for a route whose stops aren't shown.
    pub(super) fn stops_button(&mut self, ui: &mut egui::Ui, id: ObjectId) {
        let shown = self.stops.as_ref().is_some_and(|r| ObjectId::Relation(r.route) == id);
        if !shown && self.route().is_some() && ui.button(tl!("Inspect stops")).clicked() {
            self.queued = Some(Queued::Stops);
        }
    }

    /// The visits of the route last inspected. They stay while its members are looked at, until an
    /// edit makes them out of date.
    pub(super) fn stop_visits(&mut self, ui: &mut egui::Ui) {
        let Some(report) = &mut self.stops else {
            ui.weak(tl!("Select a route relation to read its stops and the legs between them."));
            return;
        };
        let route = report.route;
        let mut slot_chosen = None;
        let (mut open, mut close) = (false, false);
        ui.horizontal_wrapped(|ui| {
            let id = ObjectId::Relation(route);
            // Named here, where the language is set.
            let (name, detail) = self.editor.as_ref().map_or_else(
                || (label(id), label(id)),
                |e| (names::short(&e.document().snapshot, id), names::detail(&e.document().snapshot, id)),
            );
            open = ui.link(names::line(&[&name])).on_hover_text(detail).clicked();
            close = ui.button(tl!("Back to members")).clicked();
        });
        ui.horizontal_wrapped(|ui| {
            let title = ui.strong(format!("{} · {}", tl!("Stop visits"), report.rows.len()));
            title.on_hover_text(tl!("Select a source member to highlight it on the map."));
            if !report.departures.is_empty() {
                let legs = ui.checkbox(&mut report.show_legs, tl!("Legs between the stops"));
                legs.on_hover_text(tl!("Each colour leads to the next visit. Shared edges blend colours."));
            }
        });
        let height = ui.spacing().interact_size.y + ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical().id_salt(("stop-visits", route)).max_height(380.).show_rows(
            ui,
            height,
            report.rows.len(),
            |ui, range| {
                for i in range {
                    let row = &report.rows[i];
                    ui.horizontal(|ui| {
                        if report.show_legs
                            && let Some(result) = report.departures.get(i)
                        {
                            match result {
                                Ok(c) => {
                                    ui.colored_label(*c, "━━").on_hover_text(format!("{} → {}", i + 1, i + 2));
                                }
                                Err(reason) => {
                                    ui.weak("— ?").on_hover_text(format!("{reason:?}"));
                                }
                            }
                        }
                        ui.add(egui::Label::new(format!("{}. {}", i + 1, row.name)).truncate()).on_hover_text(&row.name);
                    });
                    ui.horizontal(|ui| {
                        for (slot, title, hint) in &row.sources {
                            let chosen = self.id == Some(ObjectId::Relation(route)) && self.slot == *slot;
                            if ui.selectable_label(chosen, title).on_hover_text(hint).clicked() {
                                slot_chosen = Some(*slot);
                            }
                        }
                        ui.add(egui::Label::new(egui::RichText::new(&row.detail).weak()).truncate()).on_hover_text(row.hint());
                    });
                }
            },
        );
        ui.weak(report.summary.text());
        if !report.issues.is_empty() {
            ui.collapsing(format!("{} · {}", tl!("Member issues"), report.issues.len()), |ui| {
                for issue in &report.issues {
                    ui.label(issue);
                }
            });
        }
        if close {
            self.stops = None;
            self.set_open(layout::Which::Relation, true);
        }
        if (open || close || slot_chosen.is_some()) && self.id != Some(ObjectId::Relation(route)) {
            self.focus(ObjectId::Relation(route));
        }
        if let Some(slot) = slot_chosen {
            self.slot = slot;
            self.relation.reveal = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two stop areas of one name are told apart in the hint.
    #[test]
    fn a_named_stop_area_keeps_its_id_in_the_hint() -> Result<(), String> {
        for (tag, detail, hint) in [
            (r#"<tag k="name" v="Central"/>"#, "Stop area Central", "Stop area Central · relation 42"),
            ("", "Stop area 42", "Stop area 42"),
        ] {
            let text = format!(
                r#"<osm version="0.6"><node id="1" lat="50" lon="4"><tag k="public_transport" v="stop_position"/></node>
                <node id="2" lat="50.0001" lon="4"><tag k="public_transport" v="platform"/></node>
                <relation id="7"><member type="node" ref="1" role="stop"/><member type="node" ref="2" role="platform"/>
                <tag k="type" v="route"/><tag k="route" v="bus"/></relation>
                <relation id="42"><member type="node" ref="1" role="stop"/><member type="node" ref="2" role="platform"/>
                <tag k="type" v="public_transport"/><tag k="public_transport" v="stop_area"/>{tag}</relation></osm>"#
            );
            let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
            let report = inspect(&doc.snapshot, 7)?;
            let rows: Vec<_> = report.rows.iter().map(|r| (r.detail.as_str(), r.hint())).collect();
            assert_eq!(rows, [(detail, hint.to_owned())]);
        }
        Ok(())
    }
}
