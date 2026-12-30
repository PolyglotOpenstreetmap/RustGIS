//! The map tool that selects a road from fork to fork.
use super::*;
use crate::i18n::fmt;
use rustgis_transit::edge;
use std::collections::BTreeSet;

impl Panel {
    /// Selects the run through the stretch of `way` that was clicked, or adds it to the selection. The
    /// order is that of a vehicle, as the route editor adds what is selected in its order. The tool stays.
    pub(super) fn select_run(&mut self, data: &Snapshot, way: i64, segment: usize, add: bool) {
        let route = self.route_editor.route;
        let add = add && !matches!(self.id, None | Some(ObjectId::Relation(_)));
        let old = if add { self.selection() } else { vec![] };
        // Which ways it has doesn't depend on where it goes on from, only their order.
        let Some(mut run) = edge::run(data, way, segment, route, None) else { return };
        let inside: BTreeSet<ObjectId> = run.ways.iter().map(|way| ObjectId::Way(*way)).collect();
        self.message.clear();
        // What is selected already keeps its order. Else the run comes whole, where its first way was.
        if !inside.iter().all(|id| old.contains(id)) {
            let (before, rest) = old.split_at(old.iter().position(|id| inside.contains(id)).unwrap_or(old.len()));
            let last = before.iter().rev().find_map(|id| if let ObjectId::Way(way) = id { Some(*way) } else { None });
            if let Some(after) = last.or_else(|| route.and_then(|r| edge::last_way(data, r))) {
                run = edge::run(data, way, segment, route, Some(after)).unwrap_or(run);
            }
            let ways = run.ways.iter().map(|way| ObjectId::Way(*way));
            let all = before.iter().copied().chain(ways).chain(rest.iter().copied().filter(|id| !inside.contains(id)));
            let all: Vec<ObjectId> = all.collect();
            // The first stays selected, with what was typed for it.
            let stays = self.id.is_some() && all.first() == self.id.as_ref();
            if stays {
                self.basic.extra.clear();
            }
            for (n, id) in all.into_iter().enumerate() {
                self.pick(id, stays || n > 0, false);
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_over_what_is_selected_keeps_the_order_of_travel() -> Result<(), String> {
        let mut text = String::from("<osm version='0.6'>");
        (1..=6).for_each(|n| text += &format!("<node id='{n}' lat='0' lon='0.00{n}'/>"));
        text += "<node id='7' lat='0.001' lon='0.002'/><node id='8' lat='0.001' lon='0.005'/>";
        // Ways 2, 3 and 4 are one run, between the side streets 6 and 7.
        for (id, a, b) in [(1, 1, 2), (2, 2, 3), (3, 3, 4), (4, 4, 5), (5, 5, 6), (6, 2, 7), (7, 5, 8)] {
            text += &format!("<way id='{id}'><nd ref='{a}'/><nd ref='{b}'/><tag k='highway' v='primary'/></way>");
        }
        text += "</osm>";
        let mut p = Panel::default();
        p.select(&serde_json::json!({"object": "way 1", "text": text}))?;
        let copy = p.editor.clone().ok_or("no copy")?;
        for (old, new) in [
            (&[3][..], &[2, 3, 4][..]),
            (&[1, 3], &[1, 2, 3, 4]),
            (&[5, 3], &[5, 4, 3, 2]),
            (&[1, 4, 5, 2], &[1, 2, 3, 4, 5]),
            (&[4, 3, 2], &[4, 3, 2]),
            (&[1], &[1, 2, 3, 4]),
        ] {
            for (n, way) in old.iter().enumerate() {
                p.pick(ObjectId::Way(*way), n > 0, false);
            }
            p.key = "surface".into();
            p.select_run(&copy.document().snapshot, 2, 0, true);
            assert_eq!(p.key.is_empty(), old.first() != new.first(), "what was typed stays with the first: {old:?}");
            assert_eq!(p.selection(), new.iter().map(|w| ObjectId::Way(*w)).collect::<Vec<_>>(), "{old:?}");
            assert!(p.tool == Tool::Edge);
        }
        Ok(())
    }
}
