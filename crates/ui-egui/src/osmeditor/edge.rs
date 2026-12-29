//! The map tool that selects a road from fork to fork.
use super::*;
use crate::i18n::fmt;
use rustgis_transit::edge;

impl Panel {
    /// Selects the run through the stretch of `way` that was clicked, or adds it to the selection. The
    /// order is that of a vehicle, as the route editor adds what is selected in its order. The tool stays.
    pub(super) fn select_run(&mut self, data: &Snapshot, way: i64, segment: usize, add: bool) {
        let route = self.route_editor.route;
        let add = add && !matches!(self.id, None | Some(ObjectId::Relation(_)));
        let last = self.selection().iter().rev().find_map(|id| if let ObjectId::Way(way) = id { Some(*way) } else { None });
        let after = if add { last } else { route.and_then(|r| edge::last_way(data, r)) };
        let Some(run) = edge::run(data, way, segment, route, after) else { return };
        self.message.clear();
        let mut add = add;
        for way in &run.ways {
            self.pick(ObjectId::Way(*way), add, false);
            add = true;
        }
        self.tool = Tool::Edge;
        // Else it says that not all could be selected.
        if self.message.is_empty() {
            self.message = fmt("{n} selected", &[("n", &self.selection().len().to_string())]);
            if run.cut {
                self.message += ". ";
                self.message += tl!("The road goes on, but no more can be selected at once.");
            }
        }
    }
}
