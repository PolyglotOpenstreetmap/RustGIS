//! Reversible edits to a local document. Undo stores only the exchanged objects.
use rustgis_data::osm::model::{Action, Element, Member, NodeId, Object, ObjectId, Position};
use rustgis_data::osm::{tags, xml::Document};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Tag(ObjectId, String, Option<String>),
    ResolveDuplicates(ObjectId, String, Option<String>),
    Move(NodeId, Position),
    InsertNode {
        way: i64,
        at: usize,
        node: NodeId,
    },
    InsertMember {
        relation: i64,
        at: usize,
        member: Member,
    },
    RemoveMember {
        relation: i64,
        at: usize,
    },
    /// The destination is the final zero-based position.
    MoveMember {
        relation: i64,
        from: usize,
        to: usize,
    },
    Role {
        relation: i64,
        at: usize,
        role: Option<String>,
    },
}

impl Edit {
    fn id(&self) -> ObjectId {
        match self {
            Self::Tag(id, ..) | Self::ResolveDuplicates(id, ..) => *id,
            Self::Move(id, _) => ObjectId::Node(*id),
            Self::InsertNode { way, .. } => ObjectId::Way(*way),
            Self::InsertMember { relation, .. }
            | Self::RemoveMember { relation, .. }
            | Self::MoveMember { relation, .. }
            | Self::Role { relation, .. } => ObjectId::Relation(*relation),
        }
    }

    fn stage(self, obj: &mut Object) -> Result<(), String> {
        if let Self::InsertMember { member: Member { role: Some(role), .. }, .. } | Self::Role { role: Some(role), .. } = &self
            && !tags::valid_text(role)
        {
            return Err("The member role contains a character that OSM XML cannot represent.".into());
        }
        match (self, &mut obj.element) {
            (Self::Tag(_, key, value), _) => *obj = tags::set_tag(obj, &key, value.as_deref())?,
            (Self::ResolveDuplicates(_, key, value), _) => *obj = tags::resolve_duplicates(obj, &key, value.as_deref())?,
            (Self::Move(_, p), Element::Node { position, .. }) => {
                if !p.valid() {
                    return Err("Position outside WGS84 bounds".into());
                }
                *position = Some(p);
            }
            (Self::InsertNode { at, node, .. }, Element::Way { nodes, .. }) if at <= nodes.len() => {
                if (at == 0 || at == nodes.len()) && nodes.len() > 1 && nodes.first() == nodes.last() {
                    return Err("This would open the closed way. Choose a position between its first and its last node.".into());
                }
                nodes.insert(at, node);
            }
            (Self::InsertMember { at, member, .. }, Element::Relation { members, .. }) if at <= members.len() => members.insert(at, member),
            (Self::RemoveMember { at, .. }, Element::Relation { members, .. }) if at < members.len() => {
                members.remove(at);
            }
            (Self::MoveMember { from, to, .. }, Element::Relation { members, .. }) if from < members.len() && to < members.len() => {
                let m = members.remove(from);
                members.insert(to, m);
            }
            (Self::Role { at, role, .. }, Element::Relation { members, .. }) => {
                members.get_mut(at).ok_or("Missing member")?.role = role;
            }
            _ => return Err("Invalid OSM edit position".into()),
        }
        Ok(())
    }
}

mod change;
mod geometry;
pub mod members;
mod reconcile;
pub use reconcile::{Choice, Merge, Review};
// A saved session is the desktop editor's, and is checked with a hash the web build does not carry.
#[cfg(not(target_arch = "wasm32"))]
mod session;
pub use geometry::{EdgeSnap, Operation, Reversal, TagChange, Transform, Vertex, Visit, transform};
#[cfg(not(target_arch = "wasm32"))]
pub use session::{MAX_SESSION_BYTES, Written};
type Batch = Vec<(ObjectId, Option<Object>)>;

/// Exclusive ownership keeps the history synchronized with the document.
pub struct Editor {
    document: Document,
    baseline: BTreeMap<ObjectId, Option<Object>>,
    undo: Vec<Batch>,
    redo: Vec<Batch>,
}

impl Editor {
    pub fn new(document: Document) -> Result<Self, String> {
        if document.lossy() {
            return Err("Reopen a lossless OSM document to edit".into());
        }
        if document.header().get("locked").is_some_and(|s| s != "false") {
            return Err("Locked OSM document".into());
        }
        Ok(Self { document, baseline: BTreeMap::new(), undo: vec![], redo: vec![] })
    }
    pub fn document(&self) -> &Document {
        &self.document
    }
    pub fn into_document(self) -> Document {
        self.document
    }

    /// Apply in order to private copies. An error leaves both history stacks intact.
    pub fn preview(&self, edits: impl IntoIterator<Item = Edit>) -> Result<Vec<Object>, String> {
        let mut staged = BTreeMap::new();
        let data = &self.document.snapshot;
        for edit in edits {
            let id = edit.id();
            let original = data.get(id).ok_or_else(|| format!("Missing {id:?}"))?;
            if !original.is_live() {
                return Err(format!("Deleted {id:?}"));
            }
            let target = match &edit {
                Edit::InsertNode { node, .. } => Some(ObjectId::Node(*node)),
                Edit::InsertMember { member, .. } => Some(member.target),
                _ => None,
            };
            if let Some(target) = target {
                let linked = data.get(target).ok_or_else(|| format!("Missing {target:?}"))?;
                if !linked.is_live() {
                    return Err(format!("Deleted {target:?}"));
                }
            }
            edit.stage(staged.entry(id).or_insert_with(|| original.clone()))?;
        }
        staged.retain(|id, obj| data.get(*id) != Some(obj));
        for obj in staged.values_mut() {
            obj.metadata.action.get_or_insert(Action::Modify);
        }
        Ok(staged.into_values().collect())
    }

    /// Returns the number of distinct changed objects. No-op edits preserve redo.
    pub fn apply(&mut self, edits: impl IntoIterator<Item = Edit>) -> Result<usize, String> {
        let changes = self.preview(edits)?;
        Ok(self.commit(changes.into_iter().map(|o| (o.id(), Some(o))).collect()))
    }

    /// Runs several edits as one undo step. When one fails, those before it are taken back and
    /// the history is as it was.
    pub fn together<T>(&mut self, edits: impl FnOnce(&mut Self) -> Result<T, String>) -> Result<T, String> {
        let start = self.undo.len();
        let redo = std::mem::take(&mut self.redo);
        let result = edits(self);
        // An undo among the edits would have reached into the steps before.
        let steps = self.undo.split_off(start.min(self.undo.len()));
        if result.is_err() {
            for mut batch in steps.into_iter().rev() {
                self.exchange(&mut batch);
            }
            self.redo = redo;
            return result;
        }
        // The first value an object had is the one to go back to.
        let mut first: BTreeMap<ObjectId, Option<Object>> = BTreeMap::new();
        for (id, old) in steps.into_iter().flatten() {
            first.entry(id).or_insert(old);
        }
        first.retain(|id, old| old.as_ref() != self.document.snapshot.get(*id));
        if first.is_empty() {
            self.redo = redo;
        } else {
            self.undo.push(first.into_iter().collect());
            self.redo.clear();
        }
        result
    }

    fn commit(&mut self, mut batch: Batch) -> usize {
        let count = batch.len();
        if count > 0 {
            self.exchange(&mut batch);
            self.undo.push(batch);
            self.redo.clear();
        }
        count
    }

    fn exchange(&mut self, batch: &mut Batch) {
        for (id, obj) in batch {
            self.document.snapshot.exchange(*id, obj);
            // The batch now contains the previous value. Keep the first such
            // value since save, including absence, until the object matches it.
            let before = self.baseline.entry(*id).or_insert_with(|| obj.clone());
            if before.as_ref() == self.document.snapshot.get(*id) {
                self.baseline.remove(id);
            }
        }
    }

    /// One row per changed ID, in typed ID order, relative to the last
    /// verified save or initial load. None represents absence on that side.
    pub fn changes(&self) -> impl ExactSizeIterator<Item = (ObjectId, Option<&Object>, Option<&Object>)> {
        self.baseline.iter().map(|(id, old)| (*id, old.as_ref(), self.document.snapshot.get(*id)))
    }

    /// Call only after a successful durable copy operation. Keep both history stacks.
    pub fn mark_saved(&mut self) {
        self.baseline.clear();
    }

    /// Takes over what an upload changed: for each object what it is by now, or none. What it was
    /// before is not to be gone back to, so the history starts anew.
    pub fn uploaded(&mut self, changed: impl IntoIterator<Item = (ObjectId, Option<Object>)>) {
        let (nodes, others): (Vec<_>, Vec<_>) = changed.into_iter().partition(|(id, _)| matches!(id, ObjectId::Node(_)));
        // Out while their nodes change, or the box of a long way would be worked out for each of them.
        for (id, _) in &others {
            self.document.snapshot.exchange(*id, &mut None);
        }
        for (id, mut object) in nodes.into_iter().chain(others) {
            self.document.snapshot.exchange(id, &mut object);
        }
        (self.undo, self.redo) = (vec![], vec![]);
        self.baseline.clear();
    }

    /// Restore the last saved state in one reversible step, even when a new
    /// edit after undo discarded the redo path to that state.
    pub fn restore_saved(&mut self) -> usize {
        let mut batch: Batch = std::mem::take(&mut self.baseline).into_iter().collect();
        let count = batch.len();
        if count > 0 {
            for (id, old) in &mut batch {
                self.document.snapshot.exchange(*id, old);
            }
            self.undo.push(batch);
            self.redo.clear();
        }
        count
    }

    pub fn undo(&mut self) -> bool {
        let Some(mut batch) = self.undo.pop() else { return false };
        self.exchange(&mut batch);
        self.redo.push(batch);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(mut batch) = self.redo.pop() else { return false };
        self.exchange(&mut batch);
        self.undo.push(batch);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::Geometry;
    use rustgis_data::osm::xml::{read, write};

    #[test]
    fn edits_together_are_one_step_or_none() -> Result<(), String> {
        let doc = read(
            br#"<osm version="0.6"><node id="1" lat="1" lon="2"/><node id="2" lat="1" lon="3"/><way id="1"><nd ref="1"/><nd ref="2"/></way></osm>"#,
        )
        .map_err(|e| format!("{e:?}"))?;
        let mut e = Editor::new(doc)?;
        let text = |e: &Editor| write(e.document()).map_err(|e| e.to_string());
        let way = ObjectId::Way(1);
        let tag = |v: &str| Edit::Tag(way, "name".into(), Some(v.into()));
        e.apply([tag("a")])?;
        e.apply([tag("b")])?;
        e.undo();
        let before = text(&e)?;
        let member = Member { target: way, role: None };
        let relate =
            |target| Operation::Relate { tags: vec![("type".into(), "route".into())], members: vec![Member { target, role: None }] };
        // The second fails: nothing changed, and what was undone can still be redone.
        let failed = e.together(|e| {
            e.apply([tag("c")])?;
            e.geometry(relate(ObjectId::Way(9)))
        });
        assert!(failed.is_err() && text(&e)? == before && e.changes().len() == 1);
        assert!(e.redo() && e.undo());
        // Nothing changed in the end: no step either.
        e.together(|e| e.apply([tag("c")]).and_then(|_| e.apply([tag("a")])))?;
        assert!(e.redo() && e.undo());

        let id = e.together(|e| {
            e.apply([tag("c")])?;
            let id = e.geometry(relate(way))?;
            let ObjectId::Relation(relation) = id else { return Err("relation".into()) };
            e.apply([Edit::InsertMember { relation, at: 1, member: member.clone() }, tag("d")])?;
            Ok(id)
        })?;
        assert_eq!(id, ObjectId::Relation(-1));
        assert_eq!(e.document().snapshot.parents(way).count(), 2);
        let after = text(&e)?;
        assert_eq!(&read(&after).map_err(|e| e.to_string())?, e.document());
        assert!(e.undo());
        assert_eq!(text(&e)?, before);
        assert!(e.redo());
        assert_eq!(text(&e)?, after);
        // Undone, and only the first tag left.
        assert!(e.undo() && e.undo() && !e.undo());
        assert_eq!(e.changes().len(), 0);
        Ok(())
    }

    #[test]
    fn move_shared_node_and_insert_reference() -> Result<(), String> {
        let doc = read(
            br#"<osm version="0.6">
          <node id="1" lat="1" lon="2"/><node id="2" lat="1" lon="2"/>
          <way id="1"><nd ref="1"/><nd ref="2"/></way>
          <way id="2"><nd ref="1"/><nd ref="2"/></way></osm>"#,
        )
        .map_err(|e| format!("{e:?}"))?;
        let original = write(&doc).map_err(|e| format!("{e:?}"))?;
        let mut editor = Editor::new(doc)?;
        let p = Position { lat_e7: 30_000_000, lon_e7: 40_000_000 };
        assert_eq!(editor.apply([Edit::Move(NodeId(1), p), Edit::InsertNode { way: 1, at: 2, node: NodeId(1) }])?, 2);
        let s = &editor.document().snapshot;
        assert_eq!(s.parents(ObjectId::Node(NodeId(1))).count(), 3);
        for id in [1, 2] {
            let Some(Geometry::Line(parts)) = s.inspect(ObjectId::Way(id)).geometry else { return Err("missing trace".into()) };
            assert_eq!(parts[0][0], rustgis_geom::Coord::new(4., 3.));
            assert_eq!(parts[0][1], rustgis_geom::Coord::new(2., 1.));
        }
        assert!(editor.undo());
        assert_eq!(write(editor.document()).map_err(|e| format!("{e:?}"))?, original);
        assert_eq!(editor.document().snapshot.parents(ObjectId::Node(NodeId(1))).count(), 2);
        Ok(())
    }

    #[test]
    fn a_closed_way_stays_closed() -> Result<(), String> {
        let doc = read(
            br#"<osm version="0.6"><node id="1" lat="1" lon="1"/><node id="2" lat="1" lon="2"/><node id="3" lat="2" lon="2"/>
            <node id="4" lat="2" lon="1"/><way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/><nd ref="1"/></way></osm>"#,
        )
        .map_err(|e| e.to_string())?;
        let mut e = Editor::new(doc)?;
        let put = |at| [Edit::InsertNode { way: 1, at, node: NodeId(4) }];
        for at in [0, 4] {
            assert!(e.apply(put(at)).is_err_and(|e| e.contains("closed way")), "{at}");
        }
        assert_eq!(e.changes().len(), 0);
        e.apply(put(3))?;
        let Some(Element::Way { nodes, .. }) = e.document().snapshot.get(ObjectId::Way(1)).map(|o| &o.element) else {
            return Err("no way".into());
        };
        assert_eq!(nodes[..], [1, 2, 3, 4, 1].map(NodeId));
        Ok(())
    }

    #[test]
    fn preview_and_rejected_edits_leave_history_untouched() -> Result<(), String> {
        let doc = read(include_bytes!("../../data/src/osm/partial.osm")).map_err(|e| format!("{e:?}"))?;
        let mut editor = Editor::new(doc)?;
        let way = ObjectId::Way(7);
        let tag = || Edit::Tag(way, "name".into(), Some("Local".into()));
        let preview = editor.preview([tag()])?;
        assert_eq!(preview[0].metadata.action, Some(Action::Create));
        assert!(!editor.undo());
        assert_eq!(editor.apply([tag()])?, 1);
        assert!(editor.undo());
        assert_eq!(editor.apply([Edit::Tag(way, "name".into(), None)])?, 0);
        assert!(editor.apply([Edit::Role { relation: 7, at: 0, role: Some("\0".into()) }]).is_err());
        assert!(editor.apply([Edit::InsertNode { way: 7, at: 0, node: NodeId(8) }]).is_err());
        assert!(editor.redo());
        assert!(editor.undo());
        editor.apply([Edit::InsertMember { relation: 7, at: 1, member: Member { target: way, role: None } }])?;
        assert!(!editor.redo());
        assert_eq!(editor.document().snapshot.parents(way).map(|p| p.position).collect::<Vec<_>>(), [0, 1, 3]);
        Ok(())
    }

    #[test]
    fn edit_one_occurrence_and_undo_across_xml() -> Result<(), String> {
        let source = || read(include_bytes!("../../data/src/osm/partial.osm")).map_err(|e| format!("{e:?}"));
        let mut editor = Editor::new(source()?)?;
        let id = ObjectId::Node(NodeId(-1));
        assert!(editor.apply([Edit::Tag(id, "name".into(), None)]).is_err());
        let edits = [
            Edit::ResolveDuplicates(id, "name".into(), Some("Gare".into())),
            Edit::RemoveMember { relation: 7, at: 2 },
            Edit::MoveMember { relation: 7, from: 1, to: 0 },
            Edit::Role { relation: 7, at: 0, role: Some("stop_entry_only".into()) },
        ];
        assert_eq!(editor.apply(edits)?, 2);
        let s = &editor.document().snapshot;
        let way = ObjectId::Way(7);
        assert_eq!(s.parents(way).map(|p| p.position).collect::<Vec<_>>(), [1]);
        assert_eq!(s.inspect(ObjectId::Relation(7)).children[0].role, Some("stop_entry_only"));
        let saved = write(editor.document()).map_err(|e| format!("{e:?}"))?;
        assert_eq!(&read(&saved).map_err(|e| format!("{e:?}"))?, editor.document());
        assert!(editor.undo());
        assert_eq!(editor.document(), &source()?);
        assert!(
            editor.apply([Edit::Tag(way, "foo".into(), Some("bar".into())), Edit::RemoveMember { relation: 7, at: usize::MAX }]).is_err()
        );
        assert_eq!(editor.document(), &source()?);
        assert!(editor.redo());
        assert_eq!(write(editor.document()).map_err(|e| format!("{e:?}"))?, saved);
        Ok(())
    }

    #[test]
    fn restoring_reviewed_split_is_undoable_after_diverging_from_save() -> Result<(), String> {
        let mut editor = Editor::new(read(include_bytes!("../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)?;
        let visits = editor.split_preview(-2, 1)?;
        let second = editor.geometry(Operation::RouteSplit { way: -2, at: 1, visits })?;
        assert_eq!(editor.changes().len(), 3);
        assert!(editor.changes().any(|(id, old, new)| id == second && old.is_none() && new.is_some()));
        let saved = write(editor.document()).map_err(|e| e.to_string())?;
        editor.mark_saved();
        assert_eq!(editor.changes().len(), 0);
        assert!(editor.undo());
        assert_eq!(editor.changes().len(), 3);
        assert!(editor.changes().any(|(id, old, new)| id == second && old.is_some() && new.is_none()));
        editor.apply([Edit::Tag(ObjectId::Node(NodeId(-3)), "name".into(), Some("Diverged".into()))])?;
        assert!(!editor.redo());
        let diverged = write(editor.document()).map_err(|e| e.to_string())?;
        assert_eq!(editor.restore_saved(), 4);
        assert_eq!(editor.changes().len(), 0);
        assert_eq!(write(editor.document()).map_err(|e| e.to_string())?, saved);
        assert_eq!(editor.document().snapshot.parents(second).count(), 2);
        assert!(editor.undo());
        assert_eq!(write(editor.document()).map_err(|e| e.to_string())?, diverged);
        assert_eq!(editor.changes().len(), 4);
        assert!(editor.redo());
        assert_eq!(editor.changes().len(), 0);
        Ok(())
    }

    #[test]
    fn unchanged_restore_preserves_redo() -> Result<(), String> {
        let mut editor = Editor::new(read(include_bytes!("../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)?;
        editor.geometry(Operation::Point(Position { lon_e7: 0, lat_e7: 0 }))?;
        assert!(editor.undo());
        assert_eq!(editor.restore_saved(), 0);
        assert!(editor.redo());
        assert_eq!(editor.changes().len(), 1);
        Ok(())
    }
}
