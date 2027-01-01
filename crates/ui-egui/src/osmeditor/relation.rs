//! The ordered member table. A row is a position in the list, never just a target ID: a feature
//! visited twice has two rows, each with its own role and place.
use super::*;
use rustgis_osm_editor::edit::members::{self, Join};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Selection {
    /// The slot whose role is in the role box.
    pub loaded: Option<usize>,
    pub reveal: bool,
    pub insert_role: String,
    /// The rows edits apply to, from zero.
    pub(super) rows: BTreeSet<usize>,
    /// The relation and the members the rows were chosen among. `None` when they were chosen after the
    /// last edit.
    pub(super) among: Option<(i64, Vec<Member>)>,
    /// The route in two columns, until the next edit.
    pub(super) beside: Option<(i64, Result<rustgis_transit::beside::Beside, rustgis_engine::data::osm::pt::RouteError>)>,
    /// Where the member ways touch, until the next edit.
    joins: Option<(i64, Vec<Join>)>,
    /// The relation to add the selected object to.
    parent: String,
}

/// UI slots start at one. Click a repeated feature again to cycle through its visits.
pub(super) fn next_slot(members: &[Member], target: ObjectId, slot: usize) -> Option<usize> {
    let after = slot.min(members.len());
    (after..members.len()).chain(0..after).find(|&i| members[i].target == target).map(|i| i + 1)
}

fn is_route(data: &Snapshot, id: ObjectId) -> bool {
    data.get(id).is_some_and(|o| o.tags.iter().any(|(k, v)| k == "type" && v == "route"))
}

/// The line down the member list: whole where the ways touch, broken where they don't.
pub(super) fn paint_join(ui: &mut egui::Ui, join: Join, height: f32) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(10., height), egui::Sense::hover());
    let x = rect.center().x;
    let (top, middle) = (rect.top() - 2., rect.center().y);
    match join {
        Join::None => {}
        Join::Connected => {
            ui.painter().vline(x, top..=middle, egui::Stroke::new(3., egui::Color32::from_rgb(46, 139, 87)));
        }
        Join::Gap => {
            let stroke = egui::Stroke::new(2., ui.visuals().error_fg_color);
            ui.painter().line_segment([egui::pos2(x - 4., middle - 4.), egui::pos2(x + 4., middle + 4.)], stroke);
            ui.painter().line_segment([egui::pos2(x + 4., middle - 4.), egui::pos2(x - 4., middle + 4.)], stroke);
        }
        Join::Unknown => {
            ui.painter().circle_stroke(egui::pos2(x, middle), 3., egui::Stroke::new(1.5, ui.visuals().weak_text_color()));
        }
    }
    let hint = match join {
        Join::None => return,
        Join::Connected => tl!("Connected to the way before it"),
        Join::Gap => tl!("Not connected to the way before it"),
        Join::Unknown => tl!("A way here is not in this copy"),
    };
    response.on_hover_text(hint);
}

impl Selection {
    pub(super) fn edited(&mut self) {
        self.loaded = None;
        self.joins = None;
        self.beside = None;
    }

    /// After Undo, Redo or an edit elsewhere a row can have another member: that one isn't chosen, so that
    /// no button works on what nobody clicked. The slot is then past the end, as for Append.
    fn track(&mut self, relation: i64, members: &[Member], slot: &mut usize) {
        if self.among.as_ref().is_some_and(|(own, before)| *own == relation && before == members) {
            return;
        }
        if let Some((_, before)) = self.among.take().filter(|(own, _)| *own == relation) {
            let same = |row: usize| before.get(row).zip(members.get(row)).is_some_and(|(a, b)| a.target == b.target);
            self.rows.retain(|row| same(*row));
            if !same(slot.saturating_sub(1)) {
                *slot = self.rows.first().map_or(members.len(), |row| *row) + 1;
            }
        }
        self.among = Some((relation, members.to_vec()));
    }

    /// Plain clicks choose one row, Ctrl adds or drops one, Shift takes the rows between. Shift
    /// with no row to start from, as after Append, is a plain click.
    pub(super) fn choose(&mut self, row: usize, slot: &mut usize, modifiers: egui::Modifiers) {
        if modifiers.shift && !self.rows.is_empty() {
            let from = slot.saturating_sub(1);
            self.rows = (from.min(row)..=from.max(row)).collect();
            return;
        }
        if modifiers.command {
            if !self.rows.remove(&row) {
                self.rows.insert(row);
                *slot = row + 1;
            } else if let Some(&other) = self.rows.first() {
                *slot = other + 1;
            } else {
                self.rows.insert(row);
            }
            return;
        }
        self.rows = BTreeSet::from([row]);
        *slot = row + 1;
    }

    /// The rows follow a slot chosen elsewhere: on the map, in the stop list or by number.
    pub(super) fn follow(&mut self, slot: usize, count: usize) {
        let row = slot.saturating_sub(1);
        self.rows.retain(|r| *r < count);
        if row < count && !self.rows.contains(&row) {
            self.rows = BTreeSet::from([row]);
        } else if row >= count {
            self.rows.clear();
        }
    }

    fn list(&mut self, ui: &mut egui::Ui, data: &Snapshot, id: i64, members: &[Member], slot: &mut usize, docked: bool) {
        *slot = (*slot).clamp(1, members.len() + 1);
        ui.horizontal(|ui| {
            let name = ui.label(tl!("Position"));
            let hint =
                tl!("Click a map feature to select its next occurrence or prepare an insertion. Ctrl and Shift choose several rows.");
            let name = name.on_hover_text(hint);
            if ui.add(egui::DragValue::new(&mut *slot).range(1..=members.len() + 1)).labelled_by(name.id).changed() {
                self.reveal = true;
            }
            ui.label(format!("/ {}", members.len()));
            if ui.button(tl!("Append")).clicked() {
                *slot = members.len() + 1;
                self.reveal = true;
            }
        });
        self.follow(*slot, members.len());
        let route = is_route(data, ObjectId::Relation(id));
        if route && self.joins.as_ref().is_none_or(|(own, _)| *own != id) {
            self.joins = Some((id, members::joins(data, members)));
        }
        let joins = self.joins.take().filter(|_| route);
        let height = ui.spacing().interact_size.y;
        // In a place of its own the table grows with it; the form below stays in reach.
        let rows = if docked { 7. } else { ((ui.clip_rect().height() - 230.) / height).clamp(5., 40.).floor() };
        let mut area = egui::ScrollArea::vertical().id_salt(("osm-members", id)).max_height(rows * height);
        if self.reveal || self.loaded.is_none() {
            area = area.vertical_scroll_offset(slot.saturating_sub(3) as f32 * (height + ui.spacing().item_spacing.y));
            self.reveal = false;
        }
        let modifiers = ui.input(|i| i.modifiers);
        area.show_rows(ui, height, members.len(), |ui, range| {
            for i in range {
                let Some(m) = members.get(i) else { continue };
                let status = match data.get(m.target) {
                    None => tl_raw!("missing"),
                    Some(o) if !o.is_live() => tl_raw!("deleted"),
                    _ => "",
                };
                let role =
                    m.role.as_deref().filter(|r| !r.is_empty()).map_or_else(|| "—".into(), |r| r.chars().take(80).collect::<String>());
                let text = format!("#{}  {}", i + 1, names::line(&[&names::short(data, m.target), &role, status]));
                ui.horizontal(|ui| {
                    if let Some((_, joins)) = &joins {
                        paint_join(ui, joins.get(i).copied().unwrap_or(Join::None), height);
                    }
                    let row = egui::Button::selectable(self.rows.contains(&i), text).truncate();
                    ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                        if ui.add(row).on_hover_text(names::detail(data, m.target)).clicked() {
                            self.choose(i, slot, modifiers);
                        }
                    });
                });
            }
        });
        if let Some((_, joins)) = &joins {
            let gaps = joins.iter().filter(|j| **j == Join::Gap).count();
            if gaps > 0 {
                let text = crate::i18n::fmt("{n} gaps between consecutive ways", &[("n", &gaps.to_string())]);
                ui.colored_label(ui.visuals().error_fg_color, text);
            }
        }
        self.joins = joins;
    }
}

/// What the table asks for once the copy is free again.
#[derive(Default)]
struct Asked {
    edits: Vec<Edit>,
    /// The rows and slot to choose when the edits were applied.
    then: Option<(BTreeSet<usize>, usize)>,
    open: Option<(ObjectId, usize)>,
}

impl Panel {
    /// Chooses a member on the map or in the stop list. The panel may not have been drawn since the last
    /// edit, so the rows chosen before that are looked at first.
    pub(super) fn show_member(&mut self, slot: usize) {
        if let Some(editor) = &self.editor
            && let Some(Element::Relation { id, members }) = self.id.and_then(|id| editor.document().snapshot.get(id)).map(|o| &o.element)
        {
            self.relation.track(*id, members, &mut self.slot);
        }
        self.slot = slot;
        self.relation.reveal = true;
    }

    pub(super) fn relation_panel(&mut self, ui: &mut egui::Ui, id: ObjectId) {
        let Some(editor) = self.editor.clone() else { return };
        let data = &editor.document().snapshot;
        let Some(object) = data.get(id) else {
            ui.label(tl!("Object missing from this extract."));
            return;
        };
        let mut asked = Asked::default();
        if let Element::Relation { id: relation, members } = &object.element {
            self.members(ui, data, *relation, members, &mut asked);
            ui.separator();
        }
        self.memberships(ui, data, id, &mut asked);
        drop(editor);
        if !asked.edits.is_empty()
            && self.commit(asked.edits)
            && let Some((rows, slot)) = asked.then
        {
            self.relation.rows = rows;
            self.relation.among = None;
            self.slot = slot;
        }
        if let Some((target, slot)) = asked.open {
            if self.editor.as_ref().is_some_and(|e| e.document().snapshot.live(target).is_some()) {
                self.focus(target);
                self.slot = slot;
                self.relation.reveal = true;
            } else {
                self.message = crate::i18n::fmt("Missing {object}", &[("object", &label(target))]);
            }
        }
    }

    fn members(&mut self, ui: &mut egui::Ui, data: &Snapshot, relation: i64, members: &[Member], asked: &mut Asked) {
        self.relation.track(relation, members, &mut self.slot);
        let before = self.slot;
        let docked = self.layout.item(layout::Which::Relation).is_none_or(|i| i.place == layout::Place::Dock);
        let columns = self.columns_tab(ui, data, relation);
        if columns {
            asked.edits = self.columns(ui, data, relation, members, docked);
        } else {
            self.relation.list(ui, data, relation, members, &mut self.slot, docked);
        }
        if before != self.slot || self.relation.loaded != Some(self.slot) {
            self.role = members.get(self.slot.saturating_sub(1)).and_then(|m| m.role.clone()).unwrap_or_default();
            self.relation.loaded = Some(self.slot);
        }
        let at = self.slot.saturating_sub(1);
        let rows = self.relation.rows.clone();
        if let Some(current) = members.get(at) {
            ui.horizontal_wrapped(|ui| {
                if rows.len() > 1 {
                    ui.label(crate::i18n::fmt("{n} members selected", &[("n", &rows.len().to_string())]));
                }
                if ui.button(tl!("Open member")).clicked() {
                    asked.open = Some((current.target, 1));
                }
                for (up, title) in [(true, tl!("Move up")), (false, tl!("Move down"))] {
                    // A way doesn't go among the stops, where it can't be seen.
                    let stays =
                        !columns || self.relation.beside.as_ref().and_then(|b| b.1.as_ref().ok()).is_none_or(|b| b.can_move(&rows, up));
                    let shifted = members::shift(relation, &rows, members.len(), up).filter(|_| stays);
                    if ui.add_enabled(shifted.is_some(), egui::Button::new(title)).clicked()
                        && let Some((edits, moved)) = shifted
                    {
                        asked.edits = edits;
                        asked.then = Some((moved, if up { self.slot.saturating_sub(1) } else { self.slot + 1 }));
                    }
                }
                if ui.button(tl!("Remove occurrence")).clicked() {
                    asked.edits = members::remove(relation, &rows);
                    asked.then = Some((BTreeSet::new(), rows.first().map_or(1, |r| r + 1)));
                }
            });
            ui.horizontal(|ui| {
                let name = ui.label(tl!("Role"));
                ui.add(egui::TextEdit::singleline(&mut self.role).desired_width(135.)).labelled_by(name.id);
                if ui.button(tl!("Set role")).clicked() {
                    asked.edits = members::set_role(relation, &rows, &self.role);
                    asked.then = Some((rows.clone(), self.slot));
                }
            });
        }
        ui.collapsing(tl!("Insert member here"), |ui| {
            let name = ui.label(tl!("Enter a loaded object, for example way -2"));
            ui.text_edit_singleline(&mut self.target).labelled_by(name.id);
            // What the ID stands for, before it is used.
            if let Some(name) = identity(self.target.trim()).ok().filter(|id| data.get(*id).is_some()).map(|id| names::short(data, id)) {
                ui.weak(names::line(&[&name]));
            }
            ui.horizontal(|ui| {
                let name = ui.label(tl!("Role"));
                ui.text_edit_singleline(&mut self.relation.insert_role).labelled_by(name.id);
            });
            if ui.button(tl!("Insert member")).clicked() {
                match identity(self.target.trim()) {
                    Ok(target) if target != ObjectId::Relation(relation) => {
                        let member = Member { target, role: Some(self.relation.insert_role.clone()) };
                        asked.edits = vec![Edit::InsertMember { relation, at, member }];
                        asked.then = Some((BTreeSet::from([at]), self.slot));
                    }
                    Ok(_) => self.message = tl!("Cannot insert a relation into itself").into(),
                    Err(e) => self.message = tl!(&e).into(),
                }
            }
        });
    }

    /// Every place the object has in a relation, repeats included.
    fn memberships(&mut self, ui: &mut egui::Ui, data: &Snapshot, id: ObjectId, asked: &mut Asked) {
        ui.strong(crate::i18n::fmt("Relations with {object}", &[("object", &names::short(data, id))]));
        let mut count = 0;
        for place in data.parents(id) {
            let ObjectId::Relation(_) = place.parent else { continue };
            let Some(Element::Relation { members, .. }) = data.get(place.parent).map(|o| &o.element) else { continue };
            count += 1;
            if count > 100 {
                continue;
            }
            let role = members.get(place.position).and_then(|m| m.role.as_deref()).filter(|r| !r.is_empty()).unwrap_or("—");
            let text = names::line(&[&names::short(data, place.parent), &format!("#{}", place.position + 1), role]);
            if ui.link(text).on_hover_text(names::detail(data, place.parent)).clicked() {
                asked.open = Some((place.parent, place.position + 1));
            }
        }
        if count == 0 {
            ui.weak(tl!("In no relation of this copy."));
        } else if count > 100 {
            ui.weak(crate::i18n::fmt("and {n} more", &[("n", &(count - 100).to_string())]));
        }
        ui.collapsing(tl!("Add to a relation"), |ui| {
            ui.horizontal(|ui| {
                let name = ui.label(tl!("Relation ID"));
                ui.add(egui::TextEdit::singleline(&mut self.relation.parent).desired_width(110.)).labelled_by(name.id);
                let ready = self.relation.parent.trim().parse::<i64>().ok().filter(|r| ObjectId::Relation(*r) != id);
                let found = ready.and_then(|r| match data.get(ObjectId::Relation(r)).map(|o| &o.element) {
                    Some(Element::Relation { members, .. }) => Some((r, members.len())),
                    _ => None,
                });
                let button = ui.add_enabled(found.is_some(), egui::Button::new(tl!("Append as member")));
                if button.on_disabled_hover_text(tl!("Enter the ID of a relation in this copy.")).clicked()
                    && let Some((relation, at)) = found
                {
                    asked.edits = vec![Edit::InsertMember { relation, at, member: Member { target: id, role: Some(String::new()) } }];
                }
                found
            })
            .inner
            .inspect(|(relation, _)| {
                ui.weak(names::line(&[&names::short(data, ObjectId::Relation(*relation))]));
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn duplicate_visits_cycle_without_matching_other_types() {
        let way = ObjectId::Way(1);
        let members = [way, ObjectId::Node(NodeId(1)), way].map(|target| Member { target, role: None });
        assert_eq!(next_slot(&members, way, 1), Some(3));
        assert_eq!(next_slot(&members, way, 3), Some(1));
        assert_eq!(next_slot(&members, way, 4), Some(1));
        assert_eq!(next_slot(&members, ObjectId::Way(2), 1), None);
        assert_eq!(next_slot(&[], way, 0), None);
    }

    #[test]
    fn rows_are_chosen_as_in_any_list() {
        use egui::Modifiers;
        let (mut s, mut slot) = (Selection::default(), 1);
        s.choose(2, &mut slot, Modifiers::NONE);
        s.choose(4, &mut slot, Modifiers::SHIFT);
        assert_eq!((s.rows.clone(), slot), (BTreeSet::from([2, 3, 4]), 3));
        s.choose(2, &mut slot, Modifiers::COMMAND);
        assert_eq!((s.rows.clone(), slot), (BTreeSet::from([3, 4]), 4));
        s.choose(0, &mut slot, Modifiers::COMMAND);
        assert_eq!((s.rows.clone(), slot), (BTreeSet::from([0, 3, 4]), 1));
        // A member picked on the map replaces the rows; the end of the list has none.
        s.follow(2, 5);
        assert_eq!(s.rows, BTreeSet::from([1]));
        s.follow(6, 5);
        assert!(s.rows.is_empty());
        slot = 6;
        s.choose(3, &mut slot, Modifiers::SHIFT);
        assert_eq!((s.rows.clone(), slot), (BTreeSet::from([3]), 4));
    }

    /// The walk visits way -2 twice: only the chosen visit is edited, in one undo step.
    #[test]
    fn a_repeated_member_is_edited_by_its_row() {
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object":"relation -1","text":include_str!("../../../data/src/osm/walk.osm")})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(460., 900.)).build_ui_state(
            |ui, p: &mut Panel| {
                if let Some(id) = p.id {
                    p.relation_panel(ui, id);
                }
            },
            p,
        );
        let roles = |h: &Harness<'static, Panel>| {
            let data = &h.state().editor.as_ref().unwrap().document().snapshot;
            let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(-1)).map(|o| &o.element) else { return vec![] };
            members.iter().map(|m| m.role.clone().unwrap_or_default()).collect::<Vec<_>>()
        };
        h.run_steps(3);
        assert_eq!(roles(&h), ["forward", "", "backward"]);
        h.get_by_label_contains("#3  Main path").click();
        h.run_steps(3);
        assert_eq!((h.state().slot, h.state().role.as_str()), (3, "backward"));
        h.get_by_label("Move up").click();
        h.run_steps(3);
        assert_eq!((roles(&h), h.state().slot), (vec!["forward".into(), "backward".into(), String::new()], 2));
        h.get_by_label("Remove occurrence").click();
        h.run_steps(3);
        assert_eq!(roles(&h), ["forward", ""]);
        h.state_mut().history(true);
        h.state_mut().history(true);
        h.run_steps(3);
        assert_eq!(roles(&h), ["forward", "", "backward"]);
        // From a member back to the relation, at the visit that was clicked.
        h.get_by_label("Open member").click();
        h.run_steps(3);
        assert!(matches!(h.state().id, Some(ObjectId::Way(_))));
        h.get_all_by_label_contains("Demo walk · #").last().unwrap().click();
        h.run_steps(3);
        assert_eq!(h.state().id, Some(ObjectId::Relation(-1)));
    }

    /// A member the list calls deleted isn't opened, whether deleted here or hidden on the server.
    #[test]
    fn a_deleted_member_is_not_opened() {
        let mut p = Panel::default();
        let text = "<osm version='0.6'><node id='1' lat='0' lon='0' version='2' visible='false'/><node id='2' lat='0' lon='1' version='2' action='delete'/>
            <node id='3' lat='0' lon='2'/><relation id='9'><member type='node' ref='1'/><member type='node' ref='2'/><member type='node' ref='3'/></relation></osm>";
        p.select(&serde_json::json!({"object": "relation 9", "text": text})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(460., 900.)).build_ui_state(
            |ui, p: &mut Panel| {
                if let Some(id) = p.id {
                    p.relation_panel(ui, id);
                }
            },
            p,
        );
        for (row, opened) in [("#1  ", false), ("#2  ", false), ("#3  ", true)] {
            h.run_steps(3);
            h.get_by_label_contains(row).click();
            h.run_steps(3);
            h.state_mut().message.clear();
            h.get_by_label("Open member").click();
            h.run_steps(3);
            assert_eq!(
                (h.state().id != Some(ObjectId::Relation(9)), h.state().message.contains("Missing node")),
                (opened, !opened),
                "{row}"
            );
        }
    }

    /// Rows 1 and 2 change places, and that is undone: the row that was chosen has the other member.
    #[test]
    fn undo_leaves_no_other_member_chosen() {
        let mut p = Panel::default();
        let text = "<osm version='0.6'><node id='1' lat='0' lon='0'/><node id='2' lat='0' lon='1'/><node id='3' lat='0' lon='2'/>
            <relation id='9'><member type='node' ref='1' role='a'/><member type='node' ref='2' role='b'/><member type='node' ref='3' role='c'/></relation></osm>";
        p.select(&serde_json::json!({"object": "relation 9", "text": text})).unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(460., 900.)).build_ui_state(
            |ui, p: &mut Panel| {
                if let Some(id) = p.id {
                    p.relation_panel(ui, id);
                }
            },
            p,
        );
        h.run_steps(3);
        h.get_by_label_contains("#1").click();
        h.run_steps(3);
        h.get_by_label("Move down").click();
        h.run_steps(3);
        assert_eq!((h.state().relation.rows.clone(), h.state().slot, h.state().role.as_str()), (BTreeSet::from([1]), 2, "a"));
        h.state_mut().history(true);
        h.run_steps(3);
        assert!(h.state().relation.rows.is_empty() && h.query_by_label("Remove occurrence").is_none(), "node 2 was never chosen");
        // One chosen on the map while the panel is closed after Undo stays chosen.
        h.get_by_label_contains("#1").click();
        h.run_steps(3);
        h.get_by_label("Move down").click();
        h.run_steps(3);
        h.state_mut().history(true);
        h.state_mut().show_member(1);
        h.run_steps(3);
        assert_eq!((h.state().relation.rows.clone(), h.state().slot, h.state().role.as_str()), (BTreeSet::from([0]), 1, "a"));
        // A tag doesn't change the rows.
        h.get_by_label_contains("#3").click();
        h.run_steps(3);
        assert!(h.state_mut().commit(vec![Edit::Tag(ObjectId::Node(NodeId(1)), "name".into(), Some("A".into()))]));
        h.run_steps(3);
        assert_eq!((h.state().relation.rows.clone(), h.state().slot), (BTreeSet::from([2]), 3));
    }
}
