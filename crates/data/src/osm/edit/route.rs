//! Split propagation works on ordered route occurrences, including repeated visits.
use super::{Batch, Editor, Element, NodeId, Object, ObjectId, Snapshot, check, live, position, put};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub relation: i64,
    pub index: usize,
    pub role: Option<String>,
    /// None requires an explicit mapper decision. True puts the new half first.
    pub backward: Option<bool>,
}

fn visits(data: &Snapshot, way: i64) -> Result<Vec<Visit>, String> {
    let mut out = Vec::new();
    let mut checked = None;
    for p in data.parents(ObjectId::Way(way)) {
        let ObjectId::Relation(relation) = p.parent else { return Err("Unexpected parent".into()) };
        let obj = live(data, p.parent)?;
        if checked != Some(relation) {
            let mut types = obj.tags.iter().filter(|(k, _)| k == "type");
            if !matches!(types.next(),Some((_,v)) if v=="route") || types.next().is_some() {
                return Err(format!("Relation {relation} requires a separate split policy. No changes applied."));
            }
            checked = Some(relation);
        }
        let Element::Relation { members, .. } = &obj.element else { return Err("Expected relation".into()) };
        let role = members.get(p.position).ok_or("Missing occurrence")?.role.clone();
        let backward = match role.as_deref() {
            Some("forward") => Some(false),
            Some("backward") => Some(true),
            _ => None,
        };
        out.push(Visit { relation, index: p.position, role, backward });
    }
    Ok(out)
}

pub(super) fn parts(data: &Snapshot, way: i64, cuts: &[usize]) -> Result<(Object, Vec<Vec<NodeId>>), String> {
    let obj = live(data, ObjectId::Way(way))?;
    let Element::Way { nodes, .. } = &obj.element else { return Err("Expected way".into()) };
    check(nodes)?;
    for &n in nodes {
        position(data, n)?;
    }
    let last = nodes.len() - 1;
    let mut at = cuts.to_vec();
    at.sort_unstable();
    if at.is_empty() || at.iter().any(|&i| i >= last) || at.windows(2).any(|p| p[0] == p[1]) {
        return Err("Select distinct split positions".into());
    }
    let mut parts = Vec::new();
    if nodes.first() == nodes.last() {
        if at.len() < 2
            || data.parents(obj.id()).next().is_some()
            || !obj.tags.iter().any(|(k, _)| matches!(k.as_str(), "highway" | "railway" | "barrier" | "waterway"))
            || obj
                .tags
                .iter()
                .any(|(k, v)| matches!(k.as_str(), "building" | "landuse" | "natural" | "amenity" | "leisure") || k == "area" && v != "no")
        {
            return Err("Select two nodes of a closed linear way without parent relations".into());
        }
        let mut wrap = nodes[*at.last().ok_or("Select split positions")?..last].to_vec();
        wrap.extend_from_slice(&nodes[..=at[0]]);
        parts.push(wrap);
    } else {
        if at[0] == 0 {
            return Err("Split at an interior node".into());
        }
        at.insert(0, 0);
        at.push(last);
    }
    parts.extend(at.windows(2).map(|p| nodes[p[0]..=p[1]].to_vec()));
    for part in &parts {
        check(part)?;
    }
    Ok((obj.clone(), parts))
}

impl Editor {
    pub fn split_preview(&self, way: i64, at: usize) -> Result<Vec<Visit>, String> {
        self.cuts_preview(way, &[at])
    }
    pub fn cuts_preview(&self, way: i64, at: &[usize]) -> Result<Vec<Visit>, String> {
        let data = &self.document().snapshot;
        parts(data, way, at)?;
        visits(data, way)
    }
}

pub(super) fn stage(data: &Snapshot, way: i64, ids: &[i64], choices: &[Visit], batch: &mut Batch) -> Result<(), String> {
    let expected = visits(data, way)?;
    if choices.len() != expected.len() {
        return Err("Review all route occurrences before splitting".into());
    }
    for (a, b) in expected.iter().zip(choices) {
        if a.relation != b.relation
            || a.index != b.index
            || a.role != b.role
            || b.backward.is_none()
            || (a.backward.is_some() && a.backward != b.backward)
        {
            return Err("Missing, changed or conflicting route direction".into());
        }
    }
    for group in choices.chunk_by(|a, b| a.relation == b.relation) {
        let Some(first) = group.first() else { continue };
        let mut obj = live(data, ObjectId::Relation(first.relation))?.clone();
        let Element::Relation { members, .. } = &mut obj.element else { return Err("Expected relation".into()) };
        let mut pending = group.iter().peekable();
        let extra = group.len().saturating_mul(ids.len().saturating_sub(1));
        if members.len().saturating_add(extra) > 32000 {
            return Err("Split exceeds relation member limit".into());
        }
        let mut expanded = Vec::with_capacity(members.len() + extra);
        for (i, m) in members.drain(..).enumerate() {
            if let Some(v) = pending.next_if(|v| v.index == i) {
                for j in 0..ids.len() {
                    let mut other = m.clone();
                    other.target = ObjectId::Way(ids[if v.backward == Some(true) { ids.len() - 1 - j } else { j }]);
                    expanded.push(other);
                }
            } else {
                expanded.push(m);
            }
        }
        *members = expanded;
        put(batch, obj);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Operation;
    use super::*;
    use crate::osm::xml::{read, write};
    fn example(extra: &str) -> Result<Editor, String> {
        let text = include_str!("../walk.osm").replace("</osm>", &format!("{extra}</osm>"));
        Editor::new(read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    #[test]
    fn both_directions_and_ambiguous_second_route_are_one_transaction() -> Result<(), String> {
        let mut e = example(
            r#"<relation id="2"><member type="way" ref="-2"/><member type="node" ref="99"/><member type="way" ref="-2" role="custom"/><tag k="type" v="route"/></relation>"#,
        )?;
        let original = write(e.document()).map_err(|e| e.to_string())?;
        let mut visits = e.split_preview(-2, 1)?;
        assert_eq!(visits.iter().map(|v| v.backward).collect::<Vec<_>>(), [Some(false), Some(true), None, None]);
        let operation = |visits| Operation::RouteSplit { way: -2, at: 1, visits };
        assert!(e.geometry(operation(visits.clone())).is_err());
        assert!(!e.undo());
        visits[2].backward = Some(true);
        visits[3].backward = Some(false);
        let mut wrong = visits.clone();
        wrong[0].backward = Some(true);
        assert!(e.geometry(operation(wrong)).is_err());
        assert_eq!(write(e.document()).map_err(|e| e.to_string())?, original);
        let new = e.geometry(operation(visits))?;
        let old = ObjectId::Way(-2);
        let data = &e.document().snapshot;
        let find = |id| match &data.get(ObjectId::Relation(id))?.element {
            Element::Relation { members, .. } => Some(members),
            _ => None,
        };
        let first = find(-1).ok_or("missing route")?;
        assert_eq!(first.iter().map(|m| m.target).collect::<Vec<_>>(), [old, new, ObjectId::Way(-1), new, old]);
        let second = find(2).ok_or("missing route")?;
        assert_eq!(second.iter().map(|m| m.target).collect::<Vec<_>>(), [new, old, ObjectId::Node(super::super::NodeId(99)), old, new]);
        assert_eq!(second.iter().map(|m| m.role.as_deref()).collect::<Vec<_>>(), [None, None, None, Some("custom"), Some("custom")]);
        assert_eq!(data.parents(new).count(), 4);
        let saved = write(e.document()).map_err(|e| e.to_string())?;
        assert_eq!(&read(&saved).map_err(|e| e.to_string())?, e.document());
        assert!(e.undo());
        assert_eq!(write(e.document()).map_err(|e| e.to_string())?, original);
        assert!(e.redo());
        assert_eq!(write(e.document()).map_err(|e| e.to_string())?, saved);
        Ok(())
    }

    #[test]
    fn restriction_blocks_entire_split() -> Result<(), String> {
        let mut e = example(r#"<relation id="3"><member type="way" ref="-2" role="from"/><tag k="type" v="restriction"/></relation>"#)?;
        assert!(e.split_preview(-2, 1).is_err());
        assert!(!e.undo());
        Ok(())
    }
}
