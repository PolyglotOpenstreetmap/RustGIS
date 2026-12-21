//! Shared selection and edit previews. Gestures are translated here before editing the snapshot.
use super::*;
use interaction::Profile;
use rustgis_engine::data::osm::edit::{Transform, transform};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct State {
    pub extra: Vec<ObjectId>,
    pub moves: BTreeMap<NodeId, Position>,
    pub moving: bool,
    pub anchor: Option<Position>,
    pub request: Option<&'static str>,
    pub outline: Vec<egui::Pos2>,
    pub drag_way: bool,
    pub spin: bool,
    pub resize: bool,
    pub pixels: f32,
    pub context: Option<Position>,
    pub drag_node: Option<NodeId>,
    pub edge: Option<(i64, usize)>,
    pub drop_point: Option<Position>,
    distance: f64,
    north: f64,
    angle: Option<f64>,
    scale: f64,
    warning: String,
}
impl State {
    pub fn pending(&self) -> bool {
        self.drag_node.is_some()
            || self.moving
            || !self.moves.is_empty()
            || self.drag_way
            || self.edge.is_some()
            || !self.outline.is_empty()
    }
    pub fn cancel(&mut self) {
        self.moves.clear();
        self.moving = false;
        self.anchor = None;
        self.request = None;
        self.outline.clear();
        self.drag_way = false;
        self.spin = false;
        self.resize = false;
        self.drag_node = None;
        self.edge = None;
        self.drop_point = None;
    }
}

impl Panel {
    pub(crate) fn selection_count(&self) -> usize {
        self.basic.extra.len() + usize::from(self.id.is_some())
    }
    pub(crate) fn load_style(&mut self, s: &str) {
        self.profile = if s == "josm" { Profile::Josm } else { Profile::Id };
    }
    pub(crate) fn style_menu(&self, ui: &mut egui::Ui) -> Option<&'static str> {
        let mut picked = None;
        let label = match (ui.ctx().content_rect().width() < 700., self.profile) {
            (true, Profile::Id) => "iD ▴",
            (true, Profile::Josm) => "JOSM ▴",
            (false, Profile::Id) => "OSM · iD",
            (false, Profile::Josm) => "OSM · JOSM",
        };
        let why = self.why_not("josm");
        let response = ui
            .add_enabled_ui(why.is_none(), |ui| {
                ui.menu_button(label, |ui| {
                    for (name, key, profile) in [("JOSM", "josm", Profile::Josm), ("iD", "id", Profile::Id)] {
                        if ui.selectable_label(profile == self.profile, name).clicked() {
                            picked = Some(key);
                            ui.close();
                        }
                    }
                })
                .response
            })
            .inner;
        if let Some(reason) = why {
            response.on_disabled_hover_text(reason);
        } else {
            response.on_hover_text(tl!("OSM interaction style"));
        }
        picked
    }
    pub(crate) fn pan(&self, ui: &egui::Ui, r: &egui::Response) -> bool {
        r.dragged_by(egui::PointerButton::Middle)
            || r.dragged_by(egui::PointerButton::Secondary)
            || (self.profile == Profile::Id && !ui.input(|i| i.modifiers.shift) && !self.basic.pending())
    }
    pub(super) fn pick(&mut self, target: ObjectId, add: bool, toggle: bool) {
        if !add && !toggle {
            self.focus(target);
            return;
        }
        let Some(id) = self.id else { return };
        if target == id {
            if toggle && !self.basic.extra.is_empty() {
                let n = self.basic.extra.remove(0);
                let rest = std::mem::take(&mut self.basic.extra);
                self.focus(n);
                self.basic.extra = rest;
            }
        } else if let Some(i) = self.basic.extra.iter().position(|v| *v == target) {
            if toggle {
                self.basic.extra.remove(i);
            }
        } else {
            if self.basic.extra.len() < 1999 {
                self.basic.extra.push(target);
            } else {
                self.message = tl!("Select at most 2000 objects.").into();
            }
        }
    }
    pub(super) fn basic_shortcut(&mut self, ctx: &egui::Context) -> bool {
        use egui::{Key::*, Modifiers};
        let josm = self.profile == Profile::Josm;
        if josm && ctx.input_mut(|i| i.consume_key(Modifiers::ALT, J)) {
            self.basic.request = Some("Remove vertex");
            return true;
        }
        if josm && ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, B)) {
            self.basic.request = Some("Distribute");
            return true;
        }
        for (key, name) in [
            (Q, "Square"),
            (O, "Circle"),
            (Delete, "Delete"),
            (C, "Combine"),
            (if josm { P } else { X }, "Split"),
            (if josm { L } else { S }, "Straighten"),
            (if josm { R } else { V }, "Reverse"),
            (if josm { G } else { D }, "Disconnect"),
            (M, if josm { "Merge" } else { "Move" }),
            (if josm { J } else { A }, if josm { "Join node" } else { "Continue" }),
        ] {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key)) {
                self.basic.request = Some(name);
                return true;
            }
        }
        if !josm && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, R)) {
            self.basic.request = Some("Rotate");
            return true;
        }
        false
    }
    fn selection(&self) -> Vec<ObjectId> {
        self.id.into_iter().chain(self.basic.extra.iter().copied()).collect()
    }
    pub(super) fn plan(&mut self, op: Transform) -> Result<(), String> {
        self.basic.moves.clear();
        let data = &self.editor.as_ref().ok_or("Open a copy")?.document().snapshot;
        let ids = self.selection();
        let moves = transform(data, &ids, op)?;
        let mut parents = BTreeSet::new();
        let mut tagged = 0;
        let mut max: f64 = 0.;
        for (&n, &p) in &moves {
            let id = ObjectId::Node(n);
            if let Some(o) = data.get(id)
                && !o.tags.is_empty()
            {
                tagged += 1;
            }
            parents.extend(data.parents(id).map(|p| p.parent).filter(|id| !ids.contains(id)));
            if let Some(q) = node_position(data, n) {
                let (x, y) = offset(q, p);
                max = max.max(x.hypot(y));
            }
        }
        self.basic.warning = format!(
            "{} nodes · {:.2} m maximum displacement\n{} tagged nodes · {} other loaded parents affected",
            moves.len(),
            max,
            tagged,
            parents.len()
        );
        self.basic.moves = moves;
        self.message.clear();
        Ok(())
    }
    pub(super) fn action(&mut self, id: ObjectId, name: &str) -> Result<(), String> {
        let ids = self.selection();
        let b = &self.basic;
        let op = match name {
            "Move" => {
                self.basic.moving = true;
                return Ok(());
            }
            "Translate" => Transform::Translate(b.distance, b.north),
            "Rotate" => Transform::Rotate(b.angle.unwrap_or(90.)),
            "Scale" => Transform::Scale(b.scale),
            "Reflect" => Transform::Reflect,
            "Straighten" => Transform::Align,
            "Distribute" => Transform::Distribute,
            "Square" => Transform::Square,
            "Circle" => Transform::Circle,
            _ => {
                let editor = self.editor.as_ref().ok_or("Open a copy")?;
                let data = &editor.document().snapshot;
                let mut ways = ids.iter().filter_map(|v| if let ObjectId::Way(w) = v { Some(*w) } else { None }).collect::<Vec<_>>();
                let nodes = ids.iter().filter_map(|v| if let ObjectId::Node(n) = v { Some(*n) } else { None }).collect::<Vec<_>>();
                if matches!(name, "Merge" | "Combine")
                    && let [keep, source] = nodes.as_slice()
                    && ways.is_empty()
                {
                    self.review = Some((
                        Operation::Merge { keep: *keep, source: *source },
                        format!("Merge node {} into {} and redirect loaded references?", source.0, keep.0),
                    ));
                    return Ok(());
                }
                if name == "Delete" && ids.len() == 1 {
                    if data.objects().filter(|o| o.metadata.action != Some(Action::Delete)).take(2).count() < 2 {
                        return Err("Keep at least one object in the working copy".into());
                    }
                    self.review = Some((
                        Operation::Delete(id),
                        format!("Delete {}? Unreferenced vertices will be retained. Only loaded references are known.", label(id)),
                    ));
                    return Ok(());
                }
                if ways.is_empty() && nodes.len() == 1 && matches!(name, "Split" | "Continue" | "Disconnect" | "Remove vertex") {
                    ways = data
                        .parents(ObjectId::Node(nodes[0]))
                        .filter_map(|p| if let ObjectId::Way(w) = p.parent { Some(w) } else { None })
                        .collect();
                }
                let Some(&way) = ways.first() else { return Err("Choose a way or two nodes".into()) };
                if name == "Combine" && ways.len() == 2 && nodes.is_empty() {
                    self.review = Some((Operation::Join { way, other: ways[1] }, format!("Combine ways and retain way {way}?")));
                    return Ok(());
                }
                if name == "Split" && ways.len() == 1 && nodes.len() > 1 {
                    let Element::Way { nodes: vertices, .. } = &data.get(ObjectId::Way(way)).ok_or("Missing way")?.element else {
                        return Err("Select a way".into());
                    };
                    let mut at = Vec::new();
                    for n in nodes {
                        let mut matches = vertices.iter().take(vertices.len().saturating_sub(1)).enumerate().filter(|(_, v)| **v == n);
                        let i = matches.next().ok_or("Choose interior vertices of this way")?.0;
                        if matches.next().is_some() {
                            return Err("Use a single explicit position for repeated nodes".into());
                        }
                        at.push(i);
                    }
                    at.sort_unstable();
                    let visits = editor.cuts_preview(way, &at)?;
                    let positions = at.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(", ");
                    self.review = Some((
                        Operation::Cuts { way, at, visits },
                        format!("Split way {way} at positions {positions}? All parts inherit the tags. Only loaded relations are checked."),
                    ));
                    return Ok(());
                }
                if ways.len() != 1 || nodes.len() > 1 {
                    return Err("Choose a single way and at most one node".into());
                }
                let Element::Way { nodes: vertices, .. } = &data.get(ObjectId::Way(way)).ok_or("Missing way")?.element else {
                    return Err("Choose a way".into());
                };
                let at = if let Some(n) = nodes.first()
                    && name != "Join node"
                {
                    let mut found = vertices.iter().enumerate().filter(|(_, v)| *v == n);
                    let i = found.next().ok_or("The node is outside this way")?.0;
                    if found.next().is_some() {
                        return Err("Select the way alone and specify a node position".into());
                    }
                    i
                } else {
                    self.vertex.saturating_sub(1)
                };
                let operation = match name {
                    "Split" => Operation::RouteSplit { way, at, visits: editor.split_preview(way, at)? },
                    "Disconnect" => Operation::Disconnect { way, at },
                    "Reverse" => Operation::Reverse(way),
                    "Remove vertex" => Operation::Remove { way, at },
                    "Join node" => {
                        Operation::Insert { way, at: at + 1, point: Vertex::Existing(*nodes.first().ok_or("Select a way and a node")?) }
                    }
                    "Continue" => {
                        if vertices.len() < 2 || vertices.first() == vertices.last() || (at != 0 && at + 1 != vertices.len()) {
                            return Err("Choose the first or last vertex of an open way".into());
                        }
                        let first = vertices[at];
                        self.focus(ObjectId::Way(way));
                        self.vertices.push(Vertex::Existing(first));
                        self.tool = Tool::Extend(at == 0);
                        return Ok(());
                    }
                    _ => return Err("Select two compatible ways or two nodes".into()),
                };
                self.review = Some((operation, format!("{name} · way {way} · position {}. Only loaded references are known.", at + 1)));
                return Ok(());
            }
        };
        self.plan(op)
    }

    pub(super) fn basic_controls(&mut self, ui: &mut egui::Ui, id: ObjectId) -> bool {
        if self.basic.drag_node.is_some()
            || self.basic.drag_way
            || self.review.is_some()
            || self.operation.is_some()
            || self.tool != Tool::Select
            || self.proposed.is_some()
            || matches!(id, ObjectId::Relation(_))
        {
            return false;
        }
        if self.basic.moving || !self.basic.moves.is_empty() {
            if self.basic.moving {
                ui.label(if self.basic.anchor.is_some() {
                    tl!("Click to place the selection. Esc cancels.")
                } else {
                    tl!("Click a starting point, then a destination. Esc cancels.")
                });
            } else {
                ui.label(&self.basic.warning);
                ui.weak(tl!("Check connected ways and tagged nodes before applying."));
                if ui.button(tl!("Apply geometry")).clicked()
                    && let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut)
                {
                    match editor.apply(self.basic.moves.iter().map(|(&n, &p)| Edit::Move(n, p))) {
                        Ok(_) => {
                            self.session_saved = false;
                            self.basic.cancel();
                            self.message = tl!("Applied to working copy").into();
                        }
                        Err(e) => self.message = e,
                    }
                }
            }
            if ui.button(tl!("Cancel")).clicked() {
                self.basic.cancel();
            }
            ui.label(&self.message);
            return true;
        }
        if !self.basic.extra.is_empty() {
            ui.horizontal(|ui| {
                ui.strong(format!("{} selected", 1 + self.basic.extra.len()));
                if ui.button(tl!("Keep first")).clicked() {
                    self.basic.extra.clear();
                }
            });
        }
        ui.collapsing(tl!("Edit geometry"), |ui| {
            ui.weak(if self.profile == Profile::Josm {
                tl!("P split · M merge · R reverse · L align · Q square")
            } else {
                tl!("X split · M move · V reverse · S straighten · Q square")
            });
            menu(ui, &mut self.basic);
            ui.horizontal_wrapped(|ui| {
                ui.label(tl!("East / north (m)"));
                ui.add(egui::DragValue::new(&mut self.basic.distance).speed(0.1));
                ui.add(egui::DragValue::new(&mut self.basic.north).speed(0.1));
                if ui.button(tl!("Translate")).clicked() {
                    self.basic.request = Some("Translate");
                }
            });
            ui.horizontal_wrapped(|ui| {
                if self.basic.scale == 0. {
                    self.basic.scale = 1.;
                }
                ui.add(egui::DragValue::new(self.basic.angle.get_or_insert(90.)).suffix("°"));
                if ui.button(tl!("Rotate")).clicked() {
                    self.basic.request = Some("Rotate");
                }
                ui.add(egui::DragValue::new(&mut self.basic.scale).speed(0.01).range(0.01..=100.));
                if ui.button(tl!("Scale")).clicked() {
                    self.basic.request = Some("Scale");
                }
            });
            ui.weak(tl!("Set the vertex position in Way geometry, or Shift-click a node."));
        });
        if let Some(name) = self.basic.request.take() {
            if let Err(e) = self.action(id, name) {
                self.message = e;
                ui.label(&self.message);
                return true;
            } else {
                return true;
            }
        }
        false
    }
}
/// Show original slots, including repeated uses of either way, in member order.
pub(super) fn way_review(ui: &mut egui::Ui, data: &Snapshot, way: i64, other: Option<i64>) {
    ui.weak(if other.is_some() {
        tl!("Each consecutive pair becomes one visit. All loaded visits must pair up.")
    } else {
        tl!("Member positions stay fixed. Forward and backward roles swap. Empty roles stay empty.")
    });
    let mut rows = Vec::new();
    for id in std::iter::once(way).chain(other) {
        for p in data.parents(ObjectId::Way(id)) {
            let Some(obj) = data.get(p.parent) else { continue };
            if obj.metadata.action == Some(Action::Delete) || obj.metadata.visible == Some(false) {
                continue;
            }
            if let Element::Relation { members, .. } = &obj.element
                && let Some(m) = members.get(p.position)
            {
                rows.push((p.parent, p.position, id, m.role.as_deref()));
            }
        }
    }
    rows.sort_unstable();
    ui.label(crate::i18n::fmt("{n} loaded occurrences", &[("n", &rows.len().to_string())]));
    egui::ScrollArea::vertical().id_salt("way-visits").max_height(190.).show_rows(
        ui,
        ui.spacing().interact_size.y,
        rows.len(),
        |ui, range| {
            for &(parent, index, id, role) in &rows[range] {
                let role = role.map_or_else(|| "—".to_owned(), |r| format!("{r:?}"));
                ui.add(egui::Label::new(format!("{} #{} · {} · {role}", label(parent), index + 1, label(ObjectId::Way(id)))).truncate());
            }
        },
    );
}

pub(super) fn menu(ui: &mut egui::Ui, b: &mut State) {
    ui.horizontal_wrapped(|ui| {
        for name in [
            "Move",
            "Continue",
            "Split",
            "Combine",
            "Reverse",
            "Merge",
            "Disconnect",
            "Join node",
            "Remove vertex",
            "Straighten",
            "Distribute",
            "Square",
            "Circle",
            "Reflect",
            "Delete",
        ] {
            if ui.button(tl!(name)).clicked() {
                b.request = Some(name);
            }
        }
    });
}
pub(super) fn offset(a: Position, b: Position) -> (f64, f64) {
    let dy = std::f64::consts::PI * 6371008.8 / 1.8e9;
    ((b.lon_e7 - a.lon_e7) as f64 * dy * (a.lat_e7 as f64 / 1e7).to_radians().cos(), (b.lat_e7 - a.lat_e7) as f64 * dy)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn switch_keeps_order_and_blocks_pending_transforms() -> Result<(), String> {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object":"way -2","text":include_str!("../../../data/src/osm/walk.osm")}))?;
        p.pick(ObjectId::Way(-1), true, false);
        let selection = p.selection();
        p.act("josm", [0.; 4])?;
        assert_eq!(p.selection(), selection);
        p.plan(Transform::Translate(1., 2.))?;
        assert_eq!(p.basic.moves.len(), 4);
        assert!(p.act("id", [0.; 4]).is_err());
        p.basic.cancel();
        p.act("id", [0.; 4])?;
        assert!(!p.dirty());
        assert_eq!(p.selection(), selection);
        p.pick(ObjectId::Way(-1), true, true);
        p.pick(ObjectId::Node(NodeId(-3)), true, false);
        p.action(ObjectId::Way(-2), "Split")?;
        assert!(matches!(p.review, Some((Operation::RouteSplit { way: -2, at: 1, .. }, _))));
        Ok(())
    }
}
