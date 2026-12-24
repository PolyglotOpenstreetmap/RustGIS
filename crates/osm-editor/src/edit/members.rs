//! Edits of several relation members at once, addressed by position: a repeated member is a
//! member of its own, so its target never identifies it.
use super::Edit;
use rustgis_data::osm::model::{Action, Element, Member, NodeId, ObjectId, Snapshot};
use std::collections::BTreeSet;

/// Removes the members at `rows`, from the last so that the rest keep their positions meanwhile.
pub fn remove(relation: i64, rows: &BTreeSet<usize>) -> Vec<Edit> {
    rows.iter().rev().map(|&at| Edit::RemoveMember { relation, at }).collect()
}

pub fn set_role(relation: i64, rows: &BTreeSet<usize>, role: &str) -> Vec<Edit> {
    rows.iter().map(|&at| Edit::Role { relation, at, role: Some(role.to_owned()) }).collect()
}

/// Moves every row one place up or down, keeping their order, with the rows they end at. `None`
/// when a row is already at that end.
pub fn shift(relation: i64, rows: &BTreeSet<usize>, count: usize, up: bool) -> Option<(Vec<Edit>, BTreeSet<usize>)> {
    let step = |at: usize| if up { at.checked_sub(1) } else { at.checked_add(1).filter(|to| *to < count) };
    let moved = rows.iter().map(|&at| step(at)).collect::<Option<BTreeSet<_>>>().filter(|to| !to.is_empty())?;
    let edit = |&from: &usize| step(from).map(|to| Edit::MoveMember { relation, from, to });
    // The leading row goes first, or the next would be moved past it.
    let edits = if up { rows.iter().filter_map(edit).collect() } else { rows.iter().rev().filter_map(edit).collect() };
    Some((edits, moved))
}

/// How a member way meets the way member before it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Join {
    /// Not a way, or the first one.
    None,
    Connected,
    Gap,
    /// This way or the one before is not in the copy.
    Unknown,
}

fn way(data: &Snapshot, id: ObjectId) -> Option<&[NodeId]> {
    let object = data.get(id)?;
    if object.metadata.action == Some(Action::Delete) || object.metadata.visible == Some(false) {
        return None;
    }
    if let Element::Way { nodes, .. } = &object.element { Some(nodes) } else { None }
}

/// Where the ways of a member list touch. Roles that place an object beside the path, such as a
/// platform, are passed over. A closed way, as a roundabout, is entered and left at any node.
pub fn joins(data: &Snapshot, members: &[Member]) -> Vec<Join> {
    let mut last: Option<Option<&[NodeId]>> = None;
    members
        .iter()
        .map(|m| {
            let beside = m.role.as_deref().is_some_and(|r| r.starts_with("platform") || r.starts_with("stop"));
            if !matches!(m.target, ObjectId::Way(_)) || beside {
                return Join::None;
            }
            let nodes = way(data, m.target);
            let join = match last {
                None => Join::None,
                Some(before) => match (before, nodes) {
                    (Some(a), Some(b)) if touch(a, b) => Join::Connected,
                    (Some(_), Some(_)) => Join::Gap,
                    _ => Join::Unknown,
                },
            };
            last = Some(nodes);
            join
        })
        .collect()
}

fn touch(a: &[NodeId], b: &[NodeId]) -> bool {
    let closed = |w: &[NodeId]| w.len() > 2 && w.first() == w.last();
    let ends = |w: &[NodeId]| [w.first().copied(), w.last().copied()].into_iter().flatten().collect::<Vec<_>>();
    let meets = |w: &[NodeId], n: NodeId| if closed(w) { w.contains(&n) } else { w.first() == Some(&n) || w.last() == Some(&n) };
    match (closed(a), closed(b)) {
        (true, true) => a.iter().collect::<BTreeSet<_>>().intersection(&b.iter().collect()).next().is_some(),
        (true, false) => ends(b).into_iter().any(|n| meets(a, n)),
        _ => ends(a).into_iter().any(|n| meets(b, n)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Editor;
    use rustgis_data::osm::xml;

    /// A route over ways 1, 2, 1 with the stop between them, then a gap and a way not loaded.
    fn editor() -> Result<Editor, String> {
        let text = "<osm version='0.6'><node id='2' lat='0' lon='0'/>
            <way id='1'><nd ref='1'/><nd ref='2'/></way><way id='2'><nd ref='2'/><nd ref='3'/></way><way id='4'><nd ref='8'/><nd ref='9'/></way>
            <relation id='5'><member type='way' ref='1' role='a'/><member type='node' ref='2' role='stop'/><member type='way' ref='2' role='b'/>
            <member type='way' ref='1' role='c'/><member type='way' ref='4' role='d'/><member type='way' ref='7' role='e'/></relation></osm>";
        Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    fn roles(e: &Editor) -> String {
        match e.document().snapshot.get(ObjectId::Relation(5)).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => members.iter().filter_map(|m| m.role.as_deref()).collect::<Vec<_>>().join(" "),
            _ => String::new(),
        }
    }

    #[test]
    fn rows_are_edited_by_position_in_one_undo_step() -> Result<(), String> {
        let mut e = editor()?;
        let before = roles(&e);
        // Way 1 is a member twice: only the second visit goes.
        e.apply(remove(5, &BTreeSet::from([3, 5])))?;
        assert_eq!(roles(&e), "a stop b d");
        assert!(e.undo());
        assert_eq!(roles(&e), before);
        e.apply(set_role(5, &BTreeSet::from([0, 3]), "forward"))?;
        assert_eq!(roles(&e), "forward stop b forward d e");
        Ok(())
    }

    #[test]
    fn a_group_of_rows_moves_together_and_stops_at_the_ends() -> Result<(), String> {
        let mut e = editor()?;
        let rows = BTreeSet::from([2, 3]);
        let (edits, moved) = shift(5, &rows, 6, true).ok_or("up")?;
        e.apply(edits)?;
        assert_eq!((roles(&e).as_str(), &moved), ("a b c stop d e", &BTreeSet::from([1, 2])));
        let (edits, moved) = shift(5, &moved, 6, false).ok_or("down")?;
        e.apply(edits)?;
        assert_eq!((roles(&e).as_str(), &moved), ("a stop b c d e", &rows));
        assert!(shift(5, &BTreeSet::from([0, 2]), 6, true).is_none());
        assert!(shift(5, &BTreeSet::from([5]), 6, false).is_none() && shift(5, &BTreeSet::new(), 6, true).is_none());
        Ok(())
    }

    #[test]
    fn ways_say_where_they_touch() -> Result<(), String> {
        let e = editor()?;
        let data = &e.document().snapshot;
        let Some(Element::Relation { members, .. }) = data.get(ObjectId::Relation(5)).map(|o| &o.element) else {
            return Err("no route".into());
        };
        assert_eq!(joins(data, members), [Join::None, Join::None, Join::Connected, Join::Connected, Join::Gap, Join::Unknown]);
        let id = |n: &[i64]| n.iter().map(|n| NodeId(*n)).collect::<Vec<_>>();
        let ring = id(&[1, 2, 3, 4, 1]);
        assert!(touch(&id(&[9, 3]), &ring) && touch(&ring, &id(&[2, 8])) && touch(&ring, &id(&[7, 4, 7])));
        assert!(!touch(&id(&[9, 8]), &ring) && !touch(&id(&[1, 2, 3]), &id(&[2, 5])));
        Ok(())
    }
}
