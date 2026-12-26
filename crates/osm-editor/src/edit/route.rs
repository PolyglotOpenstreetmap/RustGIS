//! Way editing works on ordered route occurrences, including repeated visits.
use super::{Batch, Editor, Element, NodeId, Object, ObjectId, Snapshot, check, live, position, put};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Visit {
    pub relation: i64,
    pub index: usize,
    pub role: Option<String>,
    /// None requires an explicit mapper decision. True puts the new half first.
    pub backward: Option<bool>,
    // Shared by every occurrence, even on routes with thousands of visits.
    split: Arc<SplitSource>,
}

#[derive(Debug, PartialEq, Eq)]
struct SplitSource {
    way: i64,
    nodes: Vec<NodeId>,
    cuts: Vec<usize>,
}

/// Whether a relation is an ordinary route, whose members are a path.
fn is_route(o: &Object) -> bool {
    let mut types = o.tags.iter().filter(|(k, _)| k == "type");
    matches!(types.next(), Some((_, v)) if v == "route") && types.next().is_none()
}

/// The route occurrences of a way. A split (`cuts`) leaves other relations to [`follow`]; any other
/// edit is refused by them.
fn visits(data: &Snapshot, way: i64, cuts: &[usize]) -> Result<Vec<Visit>, String> {
    let Element::Way { nodes, .. } = &live(data, ObjectId::Way(way))?.element else { return Err("Expected way".into()) };
    let mut cuts = cuts.to_vec();
    cuts.sort_unstable();
    let split = Arc::new(SplitSource { way, nodes: nodes.clone(), cuts });
    let mut out = Vec::new();
    let mut checked = None;
    for p in data.parents(ObjectId::Way(way)) {
        if !super::active(data, p.parent) {
            continue;
        }
        let ObjectId::Relation(relation) = p.parent else { return Err("Unexpected parent".into()) };
        let obj = live(data, p.parent)?;
        if checked != Some(relation) {
            if !is_route(obj) {
                if !split.cuts.is_empty() {
                    continue;
                }
                return Err(format!("Relation {relation} requires a separate editing policy. No changes applied."));
            }
            checked = Some(relation);
        }
        let Element::Relation { members, .. } = &obj.element else { return Err("Expected relation".into()) };
        let role = members.get(p.position).ok_or("Missing occurrence")?.role.clone();
        let backward = match role.as_deref() {
            Some("stop" | "stop_entry_only" | "stop_exit_only" | "platform" | "platform_entry_only" | "platform_exit_only") => {
                return Err(format!("Review stop or platform membership in route {relation} at member {}", p.position + 1));
            }
            Some("forward") => Some(false),
            Some("backward") => Some(true),
            _ => None,
        };
        out.push(Visit { relation, index: p.position, role, backward, split: split.clone() });
    }
    Ok(out)
}

/// The relations other than routes that a split way is in, changed to have its parts.
///
/// - A turn restriction keeps the part at its via, as `from` or `to`. A split via way has all its parts.
/// - An area, a street or another collection has all parts in the place of the way.
/// - Anything else is refused: what its members mean isn't known.
fn follow(data: &Snapshot, way: i64, parts: &[Vec<NodeId>], ids: &[i64]) -> Result<Vec<Object>, String> {
    let target = ObjectId::Way(way);
    let relations: std::collections::BTreeSet<ObjectId> =
        data.parents(target).map(|p| p.parent).filter(|p| super::active(data, *p)).collect();
    let mut changed = vec![];
    for parent in relations {
        let mut obj = live(data, parent)?.clone();
        if is_route(&obj) {
            continue;
        }
        let refused =
            || format!("Relation {} requires a separate editing policy. No changes applied.", rustgis_data::osm::xml::identity(parent).1);
        let mut types = obj.tags.iter().filter(|(k, _)| k == "type");
        let ty = types.next().map(|(_, v)| v.as_str()).unwrap_or_default();
        if types.next().is_some() {
            return Err(refused());
        }
        let turn = ty == "restriction" || ty.starts_with("restriction:");
        const COLLECTIONS: &[&str] =
            &["multipolygon", "boundary", "street", "associatedStreet", "site", "network", "collection", "waterway", "public_transport"];
        if !turn && !COLLECTIONS.contains(&ty) {
            return Err(refused());
        }
        let Element::Relation { members, .. } = &mut obj.element else { return Err("Expected relation".into()) };
        // The nodes a vehicle turns at.
        let mut via = std::collections::BTreeSet::new();
        for m in members.iter().filter(|m| turn && m.role.as_deref() == Some("via") && m.target != target) {
            match m.target {
                ObjectId::Node(n) => {
                    via.insert(n);
                }
                ObjectId::Way(_) => match data.get(m.target).map(|o| &o.element) {
                    Some(Element::Way { nodes, .. }) => via.extend(nodes.first().into_iter().chain(nodes.last()).copied()),
                    _ => return Err(refused()),
                },
                ObjectId::Relation(_) => return Err(refused()),
            }
        }
        let mut expanded = Vec::with_capacity(members.len() + ids.len());
        for m in members.drain(..) {
            if m.target != target {
                expanded.push(m);
                continue;
            }
            let end = turn && matches!(m.role.as_deref(), Some("from" | "to"));
            if turn && !end && m.role.as_deref() != Some("via") {
                return Err(refused());
            }
            if end {
                let mut at =
                    parts.iter().zip(ids).filter(|(nodes, _)| [nodes.first(), nodes.last()].iter().flatten().any(|n| via.contains(n)));
                // Which part turns there has to be plain.
                let (Some((_, id)), None) = (at.next(), at.next()) else { return Err(refused()) };
                expanded.push(rustgis_data::osm::model::Member { target: ObjectId::Way(*id), ..m });
            } else {
                expanded.extend(ids.iter().map(|id| rustgis_data::osm::model::Member { target: ObjectId::Way(*id), ..m.clone() }));
            }
        }
        *members = expanded;
        changed.push(obj);
    }
    Ok(changed)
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
        let (_, parts) = parts(data, way, at)?;
        // Refused now rather than after the choices.
        follow(data, way, &parts, &vec![way; parts.len()])?;
        visits(data, way, at)
    }
}

pub(super) fn stage(
    data: &Snapshot,
    way: i64,
    cuts: &[usize],
    parts: &[Vec<NodeId>],
    ids: &[i64],
    choices: &[Visit],
    batch: &mut Batch,
) -> Result<(), String> {
    for relation in follow(data, way, parts, ids)? {
        put(batch, relation);
    }
    let expected = visits(data, way, cuts)?;
    if expected.first().map(|v| &v.split) != choices.first().map(|v| &v.split) {
        return Err("Way or cuts changed. Review the split again.".into());
    }
    if choices.len() != expected.len() {
        return Err("Review all route occurrences before splitting".into());
    }
    for (a, b) in expected.iter().zip(choices) {
        if (!Arc::ptr_eq(&choices[0].split, &b.split) && choices[0].split != b.split)
            || a.relation != b.relation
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

/// Keep the member sequence intact. A role is relative to the stored node order.
pub(super) fn reverse(data: &Snapshot, way: i64, batch: &mut Batch) -> Result<(), String> {
    let occurrences = visits(data, way, &[])?;
    for group in occurrences.chunk_by(|a, b| a.relation == b.relation) {
        let mut obj = live(data, ObjectId::Relation(group[0].relation))?.clone();
        let Element::Relation { members, .. } = &mut obj.element else { return Err("Expected relation".into()) };
        let mut changed = false;
        for v in group {
            let role = match v.role.as_deref() {
                None | Some("") => continue,
                Some("forward") => "backward",
                Some("backward") => "forward",
                _ => return Err(format!("Unsupported role in route {} at member {}", v.relation, v.index + 1)),
            };
            members[v.index].role = Some(role.into());
            changed = true;
        }
        if changed {
            put(batch, obj);
        }
    }
    Ok(())
}

/// Consume each pair once in original member order. Never search ahead past a stop
/// or silently extend a route which uses only one of the ways.
pub(super) fn combine(data: &Snapshot, way: i64, other: i64, prepend: bool, batch: &mut Batch) -> Result<(), String> {
    let mut routes = std::collections::BTreeSet::new();
    for id in [way, other] {
        routes.extend(visits(data, id, &[])?.iter().map(|v| v.relation));
    }
    let keep = ObjectId::Way(way);
    let retired = ObjectId::Way(other);
    let (first, last) = if prepend { (retired, keep) } else { (keep, retired) };
    for relation in routes {
        let mut obj = live(data, ObjectId::Relation(relation))?.clone();
        let Element::Relation { members, .. } = &mut obj.element else { return Err("Expected relation".into()) };
        let mut result = Vec::with_capacity(members.len());
        let mut iter = members.drain(..).enumerate();
        while let Some((index, mut m)) = iter.next() {
            if m.target == first || m.target == last {
                let error = || format!("Route {relation} needs a compatible consecutive pair at member {}", index + 1);
                let (_, next) = iter.next().ok_or_else(error)?;
                let backward = m.target == last;
                let compatible = match m.role.as_deref() {
                    Some("forward") => !backward,
                    Some("backward") => backward,
                    None | Some("") => true,
                    _ => false,
                };
                if !compatible || next.role != m.role || next.target != (if backward { first } else { last }) {
                    return Err(error());
                }
                m.target = keep;
            }
            result.push(m);
        }
        drop(iter);
        *members = result;
        put(batch, obj);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::Operation;
    use super::*;
    use rustgis_data::osm::xml::{read, write};
    fn example(extra: &str) -> Result<Editor, String> {
        let text = include_str!("../../../data/src/osm/walk.osm").replace("</osm>", &format!("{extra}</osm>"));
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
        assert!(e.geometry(Operation::Reverse(-2)).is_err());
        assert!(!e.undo());
        Ok(())
    }
    #[test]
    fn a_split_keeps_restrictions_and_collections_right() -> Result<(), String> {
        // Way -2 runs from -1 over -2 to -4 in the example, whatever its other nodes.
        let e = example("")?;
        let Element::Way { nodes, .. } = live(&e.document().snapshot, ObjectId::Way(-2))?.element.clone() else { return Err("way".into()) };
        let (NodeId(first), NodeId(last)) = (nodes[0], nodes[nodes.len() - 1]);
        let members = |e: &Editor, id| match &live(&e.document().snapshot, ObjectId::Relation(id))?.element {
            Element::Relation { members, .. } => Ok::<_, String>(members.iter().map(|m| m.target).collect::<Vec<_>>()),
            _ => Err("relation".into()),
        };
        let old = ObjectId::Way(-2);
        for (via, role, second) in [(first, "from", false), (last, "to", true)] {
            let mut e = example(&format!(
                r#"<relation id="3"><member type="way" ref="-2" role="{role}"/><member type="node" ref="{via}" role="via"/><tag k="type" v="restriction"/></relation>
                <relation id="4"><member type="way" ref="-2" role="outer"/><tag k="type" v="multipolygon"/></relation>"#
            ))?;
            let before = write(e.document()).map_err(|e| e.to_string())?;
            let mut visits = e.split_preview(-2, 1)?;
            visits.iter_mut().for_each(|v| v.backward = v.backward.or(Some(false)));
            let new = e.geometry(Operation::RouteSplit { way: -2, at: 1, visits })?;
            assert_eq!(members(&e, 3)?, [if second { new } else { old }, ObjectId::Node(NodeId(via))]);
            assert_eq!(members(&e, 4)?, [old, new]);
            assert!(e.undo());
            assert_eq!(write(e.document()).map_err(|e| e.to_string())?, before);
        }
        // A via that is neither end, and a relation of an unknown kind.
        for refused in [
            format!(
                r#"<relation id="3"><member type="way" ref="-2" role="to"/><member type="node" ref="{}" role="via"/><tag k="type" v="restriction"/></relation>"#,
                nodes[1].0
            ),
            r#"<relation id="3"><member type="way" ref="-2" role=""/><tag k="type" v="enforcement"/></relation>"#.into(),
        ] {
            assert!(example(&refused)?.split_preview(-2, 1).is_err(), "{refused}");
        }
        Ok(())
    }

    #[test]
    fn split_then_combine_restores_each_visit_in_both_selection_orders() -> Result<(), String> {
        for prepend in [false, true] {
            let mut e = example(
                r#"<relation id="2"><member type="way" ref="-2"/><member type="node" ref="99" role="stop"/><member type="way" ref="-2" role=""/><tag k="type" v="route"/></relation>"#,
            )?;
            let mut visits = e.split_preview(-2, 1)?;
            visits[2].backward = Some(true);
            visits[3].backward = Some(false);
            let ObjectId::Way(new) = e.geometry(Operation::RouteSplit { way: -2, at: 1, visits })? else { return Err("way".into()) };
            let split = write(e.document()).map_err(|e| e.to_string())?;
            let (way, other) = if prepend { (new, -2) } else { (-2, new) };
            e.geometry(Operation::Join { way, other })?;
            let data = &e.document().snapshot;
            assert_eq!(data.parents(ObjectId::Way(way)).count(), 4);
            assert!(data.get(ObjectId::Way(other)).is_none());
            for (id, middle, roles) in
                [(-1, ObjectId::Way(-1), [Some("forward"), Some("backward")]), (2, ObjectId::Node(NodeId(99)), [None, Some("")])]
            {
                let Element::Relation { members, .. } = &live(data, ObjectId::Relation(id))?.element else { return Err("relation".into()) };
                assert_eq!(members.iter().map(|m| m.target).collect::<Vec<_>>(), [ObjectId::Way(way), middle, ObjectId::Way(way)]);
                assert_eq!([members[0].role.as_deref(), members[2].role.as_deref()], roles);
            }
            let joined = write(e.document()).map_err(|e| e.to_string())?;
            assert_eq!(&read(&joined).map_err(|e| e.to_string())?, e.document());
            assert!(e.undo());
            assert_eq!(write(e.document()).map_err(|e| e.to_string())?, split);
            assert!(e.redo());
            assert_eq!(write(e.document()).map_err(|e| e.to_string())?, joined);
        }
        Ok(())
    }

    #[test]
    fn reverse_swaps_roles_in_place_and_invalidates_the_old_split() -> Result<(), String> {
        let mut e = example(
            r#"<relation id="2"><member type="way" ref="-2"/><member type="way" ref="-2" role=""/><tag k="type" v="route"/></relation>"#,
        )?;
        let before = write(e.document()).map_err(|e| e.to_string())?;
        let mut visits = e.split_preview(-2, 1)?;
        e.geometry(Operation::Reverse(-2))?;
        let mut now = e.split_preview(-2, 1)?;
        assert_eq!(now.iter().map(|v| v.role.as_deref()).collect::<Vec<_>>(), [Some("backward"), Some("forward"), None, Some("")]);
        assert_eq!(e.changes().len(), 2);
        for (old, new) in visits.iter_mut().zip(&mut now) {
            old.role = new.role.clone();
            old.backward = new.backward.or(Some(false));
        }
        assert!(e.geometry(Operation::RouteSplit { way: -2, at: 1, visits }).is_err());
        assert!(e.undo());
        assert_eq!(write(e.document()).map_err(|e| e.to_string())?, before);
        Ok(())
    }

    #[test]
    fn platform_membership_cannot_be_expanded_as_a_path() -> Result<(), String> {
        let mut e = example(r#"<relation id="3"><member type="way" ref="-2" role="platform"/><tag k="type" v="route"/></relation>"#)?;
        assert!(e.split_preview(-2, 1).is_err());
        assert!(e.geometry(Operation::Reverse(-2)).is_err());
        assert!(!e.undo());
        Ok(())
    }

    #[test]
    fn invalid_pair_in_another_route_aborts_the_whole_join() -> Result<(), String> {
        for extra in [
            "",
            r#"<member type="node" ref="99" role="stop"/><member type="way" ref="6" role="forward"/>"#,
            r#"<member type="way" ref="6" role="backward"/>"#,
        ] {
            let mut e = example(&format!(
                r#"<way id="5"><nd ref="-4"/><nd ref="-2"/></way>
                <way id="6"><nd ref="-2"/><nd ref="-1"/></way>
                <relation id="1"><member type="way" ref="5"/><member type="way" ref="6"/><tag k="type" v="route"/></relation>
                <relation id="2"><member type="way" ref="5" role="forward"/>{extra}<tag k="type" v="route"/></relation>"#
            ))?;
            let before = write(e.document()).map_err(|e| e.to_string())?;
            assert!(e.geometry(Operation::Join { way: 5, other: 6 }).is_err());
            assert_eq!(write(e.document()).map_err(|e| e.to_string())?, before);
            assert!(!e.undo());
        }
        Ok(())
    }
}
