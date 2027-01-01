//! Shared selection and edit previews. Gestures are translated here before editing the snapshot.
use super::*;
use interaction::Profile;
use rustgis_osm_editor::edit::{Reversal, Transform, transform};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct State {
    pub extra: Vec<ObjectId>,
    pub moves: BTreeMap<NodeId, Position>,
    pub moving: bool,
    pub anchor: Option<Position>,
    pub request: Option<&'static str>,
    /// The map's Apply or Enter answered the pending edit: its form applies it when next drawn.
    pub accept: bool,
    /// A drag that is applied without a question, once the map is drawn ([`Panel::drop_now`]).
    pub dropped: bool,
    /// Split roundabout was chosen in the map's menu. It waits until the map is drawn, which holds the copy.
    pub ring: bool,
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
    /// Ends a primary-button drag that is over. A preview of the whole selection stays to be
    /// applied or cancelled; a drag with nowhere to go is dropped, which it says with `true`.
    pub fn release(&mut self) -> bool {
        if self.drag_way {
            self.drag_way = false;
            self.anchor = None;
            self.spin = false;
            self.resize = false;
            return false;
        }
        let dropped = self.drag_node.is_some() || self.edge.is_some() || !self.outline.is_empty();
        if dropped {
            self.cancel();
        }
        dropped
    }
    pub fn cancel(&mut self) {
        self.accept = false;
        self.dropped = false;
        self.ring = false;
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
/// The most objects that can be selected.
pub(super) const MOST: usize = 2000;

pub(super) fn too_many() -> String {
    tl!("Select at most 2000 objects.").into()
}

/// The review of a merge: `text`, and what it does to the relations with both nodes. Looked up once.
pub(super) fn merging(editor: &Editor, source: NodeId, keep: NodeId, mut text: String) -> (Operation, String) {
    let data = &editor.document().snapshot;
    let relisted = editor.relisted(source, keep);
    for (relations, about) in [
        (relisted.joined, "Both nodes are next to each other as members, and become one here: {relations}."),
        (relisted.again, "The node is then a member more than once here: {relations}. Look whether that is right."),
    ] {
        if !relations.is_empty() {
            let mut names = relations.iter().take(5).map(|id| names::short(data, *id)).collect::<Vec<_>>().join(", ");
            if relations.len() > 5 {
                names = crate::i18n::fmt("{names} … ({n} in all)", &[("names", &names), ("n", &relations.len().to_string())]);
            }
            text.push('\n');
            text += &crate::i18n::fmt(about, &[("relations", &names)]);
        }
    }
    (Operation::Merge { source, keep }, text)
}

impl Panel {
    /// Whether a question or running work holds the map's gestures back.
    pub(super) fn held(&self) -> bool {
        self.confirm || self.job.is_some() || self.incoming.is_some() || self.publish.reviewing() || self.review.is_some()
    }
    /// What waits to be applied or cancelled, in a few words; `None` when nothing does.
    pub(super) fn question(&self) -> Option<String> {
        if let Some((_, text)) = &self.review {
            return Some(text.clone());
        }
        if self.proposed.is_some() {
            let object = self.id.zip(self.editor.as_ref()).map(|(id, e)| names::short(&e.document().snapshot, id));
            return Some(crate::i18n::fmt("Move {object} here?", &[("object", &object.unwrap_or_default())]));
        }
        let placed = !self.basic.moves.is_empty() && !self.basic.moving && !self.basic.drag_way && self.basic.drag_node.is_none();
        placed.then(|| self.basic.warning.clone())
    }
    /// Drops what [`Panel::question`] asks about. Nothing was changed yet.
    pub(super) fn decline(&mut self) {
        self.review = None;
        self.proposed = None;
        self.basic.cancel();
        self.message.clear();
    }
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
        let Some(id) = self.id else {
            self.focus(target);
            return;
        };
        if target == id {
            if toggle && self.basic.extra.is_empty() {
                self.deselect();
            } else if toggle {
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
            if self.basic.extra.len() + 1 < MOST {
                self.basic.extra.push(target);
            } else {
                self.message = too_many();
            }
        }
    }
    /// Applies a drag as it was let go, as JOSM does: Undo takes it back. An edit that can't be made
    /// says why and leaves everything where it was.
    pub(super) fn drop_now(&mut self) {
        let mut edits: Vec<_> = std::mem::take(&mut self.basic.moves).into_iter().map(|(n, p)| Edit::Move(n, p)).collect();
        if let (Some(p), Some(ObjectId::Node(n))) = (self.proposed.take(), self.id) {
            edits.push(Edit::Move(n, p));
        }
        self.basic.cancel();
        if let Some((op, _)) = self.review.take() {
            let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut) else { return };
            match editor.geometry(op) {
                Ok(id) => {
                    self.touched();
                    self.focus(id);
                }
                Err(e) => self.message = crate::i18n::t(&e).to_owned(),
            }
        } else if !edits.is_empty() && self.commit(edits) {
            // The map shows it.
            self.message.clear();
        }
    }
    pub(super) fn basic_shortcut(&mut self, ctx: &egui::Context) -> bool {
        let Some(name) = commands::pressed(self.profile, ctx) else {
            return false;
        };
        self.basic.request = Some(name);
        true
    }
    pub(super) fn selection(&self) -> Vec<ObjectId> {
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
        self.basic.warning = crate::i18n::fmt(
            "{n} nodes · {distance} m maximum displacement\n{tagged} tagged nodes · {parents} other loaded parents affected",
            &[
                ("n", &moves.len().to_string()),
                ("distance", &format!("{max:.2}")),
                ("tagged", &tagged.to_string()),
                ("parents", &parents.len().to_string()),
            ],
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
                    self.review = Some(merging(
                        editor,
                        *source,
                        *keep,
                        crate::i18n::fmt(
                            "Merge {node} into {keep} and redirect loaded references?",
                            &[("node", &names::full(data, ObjectId::Node(*source))), ("keep", &names::full(data, ObjectId::Node(*keep)))],
                        ),
                    ));
                    return Ok(());
                }
                if name == "Delete" && ids.len() == 1 {
                    if data.objects().filter(|o| o.metadata.action != Some(Action::Delete)).take(2).count() < 2 {
                        return Err("Keep at least one object in the working copy".into());
                    }
                    self.review = Some((
                        Operation::Delete(id),
                        crate::i18n::fmt(
                            "Delete {object}? Unreferenced vertices will be retained. Only loaded references are known.",
                            &[("object", &names::short(data, id))],
                        ),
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
                    self.review = Some((
                        Operation::Join { way, other: ways[1] },
                        crate::i18n::fmt("Combine ways and retain {way}?", &[("way", &names::full(data, ObjectId::Way(way)))]),
                    ));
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
                        crate::i18n::fmt(
                            "Split {way} at positions {positions}? All parts inherit the tags. Only loaded relations are checked.",
                            &[("way", &names::short(data, ObjectId::Way(way))), ("positions", &positions)],
                        ),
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
                    "Reverse" => {
                        self.review = Some(reverse_question(editor, way)?);
                        return Ok(());
                    }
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
                self.review = Some((
                    operation,
                    crate::i18n::fmt(
                        "{action} · {way} · position {at}. Only loaded references are known.",
                        &[("action", tl_raw!(name)), ("way", &names::short(data, ObjectId::Way(way))), ("at", &(at + 1).to_string())],
                    ),
                ));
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
                if (ui.button(tl!("Apply geometry")).clicked() | std::mem::take(&mut self.basic.accept))
                    && let Some(editor) = self.editor.as_mut().and_then(Arc::get_mut)
                {
                    match editor.apply(self.basic.moves.iter().map(|(&n, &p)| Edit::Move(n, p))) {
                        Ok(_) => {
                            self.touched();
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
            return true;
        }
        if !self.basic.extra.is_empty() {
            ui.horizontal(|ui| {
                ui.strong(crate::i18n::fmt("{n} selected", &[("n", &(1 + self.basic.extra.len()).to_string())]));
                if ui.button(tl!("Keep first")).clicked() {
                    self.basic.extra.clear();
                }
            });
        }
        ui.collapsing(tl!("Edit geometry"), |ui| {
            menu(ui, &mut self.basic, self.profile);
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
                self.message = crate::i18n::t(&e).to_owned();
            }
            return true;
        }
        false
    }
}
/// The question a reversal asks, or why it can't be done: said before it is asked.
pub(super) fn reverse_question(editor: &Editor, way: i64) -> Result<(Operation, String), String> {
    let seen = editor.reverse_preview(way)?;
    let mut text = crate::i18n::fmt("Reverse {way}?", &[("way", &names::short(&editor.document().snapshot, ObjectId::Way(way)))]);
    if !seen.changes.is_empty() {
        text += " ";
        text += &crate::i18n::fmt("Tags that change with it: {n}.", &[("n", &seen.changes.len().to_string())]);
    }
    if !seen.check.is_empty() {
        text += " ";
        text += &crate::i18n::fmt("Tags to check: {n}.", &[("n", &seen.check.len().to_string())]);
    }
    Ok((Operation::Reverse(way), text))
}

/// The tags a reversal rewrites, and those it leaves to the mapper.
pub(super) fn reversal(ui: &mut egui::Ui, seen: &Reversal) {
    if !seen.changes.is_empty() {
        ui.strong(tl!("Changes with the direction"));
        egui::ScrollArea::vertical().id_salt("reverse-changes").max_height(140.).show(ui, |ui| {
            for c in &seen.changes {
                ui.label(format!("{}={} → {}={}", c.from.0, c.from.1, c.to.0, c.to.1)).on_hover_text(label(c.id));
            }
        });
    }
    if !seen.check.is_empty() {
        ui.strong(tl!("Check whether these still hold"));
        egui::ScrollArea::vertical().id_salt("reverse-check").max_height(140.).show(ui, |ui| {
            for (id, tag) in &seen.check {
                ui.label(tag).on_hover_text(label(*id));
            }
        });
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
                let id = ObjectId::Way(id);
                let place = format!("#{}", index + 1);
                let text = names::line(&[&names::short(data, parent), &place, &names::short(data, id), &role]);
                let hint = format!("{}\n{}", names::detail(data, parent), names::detail(data, id));
                ui.add(egui::Label::new(text).truncate()).on_hover_text(hint);
            }
        },
    );
}

pub(super) fn menu(ui: &mut egui::Ui, b: &mut State, profile: Profile) {
    ui.horizontal_wrapped(|ui| {
        for cmd in commands::commands(profile) {
            // The inspector supplies a separate angle input with its Rotate button.
            if cmd.name == "Rotate" {
                continue;
            }
            let mut response = ui.button(tl!(cmd.name));
            if let Some(shortcut) = cmd.shortcut {
                response = response.on_hover_text(ui.ctx().format_shortcut(&shortcut));
            }
            if response.clicked() {
                b.request = Some(cmd.name);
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

    #[test]
    fn letting_go_keeps_a_preview_of_the_selection_and_drops_the_rest() {
        let place = Position { lon_e7: 1, lat_e7: 2 };
        let moves = BTreeMap::from([(NodeId(1), place)]);
        let mut preview = State { drag_way: true, spin: true, anchor: Some(place), moves: moves.clone(), ..Default::default() };
        assert!(!preview.release());
        assert!(!preview.drag_way && !preview.spin && preview.anchor.is_none() && preview.moves == moves);
        // Nothing is being dragged now, so the preview stays.
        assert!(!preview.release() && preview.moves == moves);
        for mut drag in [
            State { drag_node: Some(NodeId(1)), moves, ..Default::default() },
            State { edge: Some((1, 1)), ..Default::default() },
            State { outline: vec![egui::Pos2::ZERO], ..Default::default() },
        ] {
            assert!(drag.release() && !drag.pending());
        }
    }
}
