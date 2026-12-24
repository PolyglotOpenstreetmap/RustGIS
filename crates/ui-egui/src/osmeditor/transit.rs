//! Public transport read from the working copy: the selected route's trip and the lines its route
//! masters make. Nothing here is stored or sent; corrections are ordinary OSM edits.
use super::*;
use rustgis_engine::data::osm::pt::{self, LineIssue, RouteError};

#[derive(Default)]
pub(super) struct State {
    lines: Option<Vec<Row>>,
    filter: String,
    /// The copy was edited since the lines were read.
    pub stale: bool,
}

/// A row of the line list. Only owned text crosses from the worker.
pub(super) enum Row {
    Line {
        id: i64,
        name: String,
        count: usize,
    },
    Variant {
        target: ObjectId,
        name: String,
        issues: Vec<LineIssue>,
        error: Option<RouteError>,
    },
    /// The heading of the routes in no route master.
    Unassigned(usize),
    Route {
        id: i64,
        name: String,
    },
}

fn title(data: &Snapshot, id: ObjectId) -> String {
    let tag = |key: &str| data.get(id)?.tags.iter().find(|(k, v)| k == key && !v.trim().is_empty()).map(|(_, v)| v.trim());
    let text = match (tag("ref"), tag("name")) {
        (Some(number), Some(name)) if !name.contains(number) => format!("{number} · {name}"),
        (_, Some(name)) => name.to_owned(),
        (Some(number), None) => number.to_owned(),
        (None, None) => String::new(),
    };
    if text.is_empty() { label(id) } else { text.chars().take(120).collect() }
}

fn read(data: &Snapshot, cancel: &AtomicBool) -> Result<Vec<Row>, String> {
    let found = pt::lines(data, &|| !cancel.load(Ordering::Relaxed)).ok_or("Cancelled")?;
    let mut rows = Vec::new();
    for line in found.lines {
        rows.push(Row::Line { id: line.master, name: title(data, ObjectId::Relation(line.master)), count: line.variants.len() });
        rows.extend(line.variants.into_iter().map(|v| {
            let target = v.source.member.target;
            Row::Variant { target, name: title(data, target), issues: v.issues, error: v.route.err() }
        }));
    }
    if !found.unassigned.is_empty() {
        rows.push(Row::Unassigned(found.unassigned.len()));
        rows.extend(found.unassigned.into_iter().map(|id| Row::Route { id, name: title(data, ObjectId::Relation(id)) }));
    }
    Ok(rows)
}

fn issue(issue: LineIssue) -> &'static str {
    match issue {
        LineIssue::Repeated => tl!("listed more than once"),
        LineIssue::SharedRoute => tl!("also in another route master"),
        LineIssue::ModeDiffers => tl!("route differs from route_master"),
        LineIssue::RefDiffers => tl!("ref differs from the line"),
    }
}

fn refusal(error: RouteError) -> &'static str {
    match error {
        RouteError::Missing => tl!("not in this copy"),
        RouteError::Deleted => tl!("deleted"),
        RouteError::NotRoute | RouteError::DuplicateType => tl!("not a route relation"),
        RouteError::TooLarge => tl!("too large to trace"),
    }
}

impl Row {
    fn holds(&self, text: &str) -> bool {
        match self {
            Self::Line { name, .. } | Self::Variant { name, .. } | Self::Route { name, .. } => name.to_lowercase().contains(text),
            Self::Unassigned(_) => true,
        }
    }
}

impl Panel {
    pub(super) fn lines_read(&mut self, rows: Vec<Row>) {
        self.transit.lines = Some(rows);
        self.transit.stale = false;
    }

    pub(super) fn transit_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: ObjectId) {
        self.stops_button(ui, id);
        self.stop_visits(ui);
        ui.separator();
        self.lines(ui, ctx, id);
        if !self.message.is_empty() && self.inspector_hidden {
            ui.label(&self.message);
        }
    }

    fn lines(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: ObjectId) {
        ui.horizontal(|ui| {
            ui.strong(tl!("Lines"));
            let read_again = if self.transit.lines.is_some() { tl!("Read again") } else { tl!("Find lines") };
            if ui.button(read_again).clicked()
                && let Some(editor) = self.editor.clone()
            {
                self.start(ctx, false, move |cancel| read(&editor.document().snapshot, cancel).map(Done::Lines));
            }
        });
        let Some(rows) = &self.transit.lines else {
            ui.weak(tl!("Lists the route masters of this copy with their variants, and the routes in none."));
            return;
        };
        if self.transit.stale {
            ui.weak(tl!("Edited since. Read again to update the list."));
        }
        if rows.is_empty() {
            ui.weak(tl!("No route in this copy."));
            return;
        }
        ui.add(egui::TextEdit::singleline(&mut self.transit.filter).hint_text(tl!("Filter lines and routes")).desired_width(f32::INFINITY));
        let text = self.transit.filter.trim().to_lowercase();
        let shown: Vec<&Row> = rows.iter().filter(|r| r.holds(&text)).collect();
        let mut open = None;
        let height = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().id_salt("osm-lines").max_height(12. * height).auto_shrink([false, true]).show_rows(
            ui,
            height,
            shown.len(),
            |ui, range| {
                for row in shown.get(range).unwrap_or_default() {
                    ui.horizontal(|ui| {
                        let mut choose = |ui: &mut egui::Ui, target: ObjectId, text: String| {
                            let row = egui::Button::selectable(id == target, text).truncate();
                            if ui.add(row).on_hover_text(label(target)).clicked() {
                                open = Some(target);
                            }
                        };
                        match row {
                            Row::Line { id, name, count } => choose(ui, ObjectId::Relation(*id), format!("{name} ({count})")),
                            Row::Unassigned(n) => {
                                ui.strong(crate::i18n::fmt("In no route master ({n})", &[("n", &n.to_string())]));
                            }
                            Row::Route { id, name } => {
                                ui.add_space(16.);
                                choose(ui, ObjectId::Relation(*id), name.clone());
                            }
                            Row::Variant { target, name, issues, error } => {
                                ui.add_space(16.);
                                let notes = error.map(refusal).into_iter().chain(issues.iter().map(|i| issue(*i))).collect::<Vec<_>>();
                                if !notes.is_empty() {
                                    ui.colored_label(ui.visuals().warn_fg_color, "⚠").on_hover_text(notes.join("\n"));
                                }
                                choose(ui, *target, name.clone());
                            }
                        }
                    });
                }
            },
        );
        if let Some(target) = open {
            if self.editor.as_ref().is_some_and(|e| e.document().snapshot.get(target).is_some()) {
                self.focus(target);
            } else {
                self.message = crate::i18n::fmt("Missing {object}", &[("object", &label(target))]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_list_their_variants_and_the_routes_left_over() -> Result<(), String> {
        let doc = xml::read(
            br#"<osm version="0.6">
            <relation id="1"><tag k="type" v="route"/><tag k="ref" v="12"/><tag k="name" v="Bus 12: A - B"/></relation>
            <relation id="2"><tag k="type" v="route"/><tag k="ref" v="7"/><tag k="name" v="Harbour"/></relation>
            <relation id="9"><member type="relation" ref="1" role=""/><member type="relation" ref="5" role=""/>
            <tag k="type" v="route_master"/><tag k="ref" v="13"/></relation></osm>"#,
        )
        .map_err(|e| e.to_string())?;
        let rows = read(&doc.snapshot, &AtomicBool::new(false))?;
        assert!(matches!(&rows[0], Row::Line { id: 9, name, count: 2 } if name == "13"));
        assert!(
            matches!(&rows[1], Row::Variant { name, issues, error: None, .. } if name == "Bus 12: A - B" && issues == &[LineIssue::RefDiffers])
        );
        assert!(matches!(&rows[2], Row::Variant { error: Some(RouteError::Missing), name, .. } if name == "relation 5"));
        assert!(matches!(rows[3], Row::Unassigned(1)));
        assert!(matches!(&rows[4], Row::Route { id: 2, name } if name == "7 · Harbour"));
        assert!(rows[4].holds("harb") && !rows[1].holds("harb"));
        assert!(read(&doc.snapshot, &AtomicBool::new(true)).is_err());
        Ok(())
    }
}
