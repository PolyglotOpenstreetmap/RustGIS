//! Read-only route visits. Only owned display data crosses the worker boundary.
use super::*;
use rustgis_engine::data::osm::pt::{self, Access, Evidence, Pairing};

pub(super) struct Report {
    rows: Vec<Row>,
    issues: Vec<String>,
}

struct Row {
    name: String,
    sources: Vec<(usize, String, String)>,
    detail: String,
}

fn inspect(data: &Snapshot, route: i64) -> Result<Report, String> {
    let stops = pt::route_stops(data, route).map_err(|e| format!("Cannot inspect route {route} ({e:?})"))?;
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
        let mut detail = match visit.pairing {
            Some(Pairing::StopArea(id)) => format!("{} {id}", tl!("Stop area")),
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
        rows.push(Row { name: name.unwrap_or("—").to_owned(), sources, detail });
    }
    Ok(Report { rows, issues })
}

impl Panel {
    pub(super) fn stop_inspector(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: ObjectId) -> bool {
        let ObjectId::Relation(route) = id else { return false };
        let Some(editor) = &self.editor else { return false };
        let Some(report) = &self.stops else {
            if self.review.is_none()
                && editor.document().snapshot.get(id).is_some_and(|o| o.tags.iter().any(|(k, v)| k == "type" && v == "route"))
                && ui.button(tl!("Inspect stops")).clicked()
            {
                let editor = Arc::clone(editor);
                self.start(ctx, false, move |_| inspect(&editor.document().snapshot, route).map(Done::Stops));
                return true;
            }
            return false;
        };
        if ui.button(tl!("Back to members")).clicked() {
            self.stops = None;
            return false;
        }
        ui.heading(format!("{} · {}", tl!("Stop visits"), report.rows.len()));
        ui.weak(tl!("Select a source member to highlight it on the map."));
        let height = ui.spacing().interact_size.y + ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical().id_salt(("stop-visits", route)).max_height(380.).show_rows(
            ui,
            height,
            report.rows.len(),
            |ui, range| {
                for i in range {
                    let row = &report.rows[i];
                    ui.add(egui::Label::new(format!("{}. {}", i + 1, row.name)).truncate()).on_hover_text(&row.name);
                    ui.horizontal(|ui| {
                        for (slot, title, hint) in &row.sources {
                            if ui.selectable_label(self.slot == *slot, title).on_hover_text(hint).clicked() {
                                self.slot = *slot;
                                self.relation.loaded = None;
                                self.relation.reveal = true;
                            }
                        }
                        ui.add(egui::Label::new(egui::RichText::new(&row.detail).weak()).truncate()).on_hover_text(&row.detail);
                    });
                }
            },
        );
        if !report.issues.is_empty() {
            ui.collapsing(format!("{} · {}", tl!("Member issues"), report.issues.len()), |ui| {
                for issue in &report.issues {
                    ui.label(issue);
                }
            });
        }
        true
    }
}
