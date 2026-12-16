//! Selection is an occurrence in the ordered list, never just a target ID.
use super::*;

#[derive(Default)]
pub(super) struct Selection {
    pub loaded: Option<usize>,
    pub reveal: bool,
    pub insert_role: String,
}

/// UI slots start at one. Click a repeated feature again to cycle through its visits.
pub(super) fn next_slot(members: &[Member], target: ObjectId, slot: usize) -> Option<usize> {
    let after = slot.min(members.len());
    (after..members.len()).chain(0..after).find(|&i| members[i].target == target).map(|i| i + 1)
}

impl Selection {
    pub(super) fn list(&mut self, ui: &mut egui::Ui, data: &Snapshot, id: i64, members: &[Member], slot: &mut usize) {
        ui.strong(tl!("Relation members"));
        ui.weak(tl!("Click a map feature to select its next occurrence or prepare an insertion."));
        *slot = (*slot).clamp(1, members.len() + 1);
        ui.horizontal(|ui| {
            ui.label(tl!("Position"));
            if ui.add(egui::DragValue::new(&mut *slot).range(1..=members.len() + 1)).changed() {
                self.reveal = true;
            }
            ui.label(format!("/ {}", members.len()));
            if ui.button(tl!("Append")).clicked() {
                *slot = members.len() + 1;
                self.reveal = true;
            }
        });
        let height = ui.spacing().interact_size.y;
        let mut area = egui::ScrollArea::vertical().id_salt(("osm-members", id)).max_height(5. * height);
        if self.reveal || self.loaded.is_none() {
            area = area.vertical_scroll_offset(slot.saturating_sub(3) as f32 * (height + ui.spacing().item_spacing.y));
            self.reveal = false;
        }
        area.show_rows(ui, height, members.len(), |ui, range| {
            for i in range {
                let Some(m) = members.get(i) else { continue };
                let status = match data.get(m.target) {
                    None => " · missing",
                    Some(o) if o.metadata.visible == Some(false) || o.metadata.action == Some(Action::Delete) => " · deleted",
                    _ => "",
                };
                let role = m.role.as_deref().map(|r| format!("{:?}", r.chars().take(80).collect::<String>())).unwrap_or_else(|| "—".into());
                let text = format!("#{}  {}{}  {role}", i + 1, label(m.target), status);
                if ui.add_sized([ui.available_width(), height], egui::Button::selectable(*slot == i + 1, text).truncate()).clicked() {
                    *slot = i + 1;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
