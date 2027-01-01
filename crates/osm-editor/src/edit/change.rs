//! Local OSMChange 0.6 export. A saved working copy is not a server acknowledgement.
use super::{Action, Editor, Element, Object, ObjectId};
use rustgis_data::osm::xml;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};

fn dependencies(o: &Object) -> impl Iterator<Item = ObjectId> + '_ {
    let (nodes, members) = match &o.element {
        Element::Node { .. } => (&[][..], &[][..]),
        Element::Way { nodes, .. } => (nodes.as_slice(), &[][..]),
        Element::Relation { members, .. } => (&[][..], members.as_slice()),
    };
    nodes.iter().copied().map(ObjectId::Node).chain(members.iter().map(|m| m.target))
}

// Iterative dependency order, so deep relation nesting cannot overflow the stack.
fn ordered<'a>(items: &BTreeMap<ObjectId, &'a Object>) -> Result<Vec<&'a Object>, String> {
    let mut incoming = BTreeMap::new();
    let mut parents: BTreeMap<ObjectId, Vec<ObjectId>> = BTreeMap::new();
    let mut ready = BTreeSet::new();
    for (&id, o) in items {
        let mut count = 0usize;
        for child in dependencies(o).filter(|child| items.contains_key(child)) {
            parents.entry(child).or_default().push(id);
            count += 1;
        }
        incoming.insert(id, count);
        if count == 0 {
            ready.insert(id);
        }
    }
    let mut result = vec![];
    while let Some(id) = ready.pop_first() {
        result.push(*items.get(&id).ok_or("Missing change")?);
        for parent in parents.remove(&id).unwrap_or_default() {
            let count = incoming.get_mut(&parent).ok_or("Missing parent")?;
            *count -= 1;
            if *count == 0 {
                ready.insert(parent);
            }
        }
    }
    if result.len() != items.len() {
        return Err("Cyclic creation or deletion dependencies. Save an OSM copy instead.".into());
    }
    Ok(result)
}

impl Editor {
    pub fn osm_change(&self) -> Result<Vec<u8>, String> {
        self.osm_change_while(&AtomicBool::new(false))
    }

    /// [`Self::osm_change`] that setting `cancel` stops with an error, as it looks at every object.
    pub fn osm_change_while(&self, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        let data = &self.document.snapshot;
        let mut original = BTreeMap::new();
        for (id, o) in self.undo.iter().flatten() {
            if let Some(o) = o {
                original.entry((*id, o.metadata.version)).or_insert(o);
            }
        }
        let mut create = BTreeMap::new();
        let mut modify = vec![];
        let mut delete = BTreeMap::new();
        for (n, o) in data.objects().enumerate() {
            if n.is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let id = o.id();
            let raw = xml::identity(id).1;
            let action = o.metadata.action;
            if raw < 0 {
                if action != Some(Action::Delete) && o.metadata.visible != Some(false) {
                    create.insert(id, o);
                }
                continue;
            }
            if action.is_none() {
                continue;
            }
            if raw == 0 || action == Some(Action::Create) {
                return Err(format!("Invalid ID for {id:?}"));
            }
            let version = o.metadata.version.filter(|v| *v > 0).ok_or_else(|| format!("{id:?} needs its original version"))?;
            if let Some(old) = original.get(&(id, Some(version)))
                && old.metadata.action.is_none()
                && action == Some(Action::Modify)
                && old.element == o.element
                && old.tags == o.tags
            {
                continue;
            }
            if action == Some(Action::Delete) {
                delete.insert(id, o);
            } else if o.metadata.visible == Some(false) {
                return Err(format!("Invisible modified object {id:?}"));
            } else {
                modify.push(o);
            }
        }
        if create.is_empty() && modify.is_empty() && delete.is_empty() {
            return Err("No pending OSM changes".into());
        }
        for o in create.values().copied().chain(modify.iter().copied()) {
            if matches!(o.element, Element::Node { position: None, .. }) {
                return Err(format!("Missing coordinates on {:?}", o.id()));
            }
            for child in dependencies(o) {
                let raw = xml::identity(child).1;
                if raw == 0 || (raw < 0 && !create.contains_key(&child)) || delete.contains_key(&child) {
                    return Err(format!("Unresolved or deleted reference {child:?}"));
                }
            }
        }
        for id in delete.keys() {
            if data.parents(*id).any(|p| !delete.contains_key(&p.parent)) {
                return Err(format!("Cannot delete referenced {id:?}"));
            }
        }
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><osmChange version=\"0.6\" generator=\"RustGIS\"");
        if let Some(policy) = self.document.header().get("upload") {
            xml::attr(&mut out, "upload", policy).map_err(|e| e.to_string())?;
        }
        out.push('>');
        let mut deleted = ordered(&delete)?;
        deleted.reverse();
        for (name, objects) in [("create", ordered(&create)?), ("modify", modify), ("delete", deleted)] {
            if objects.is_empty() {
                continue;
            }
            out.push_str(&format!("<{name}>"));
            for o in objects {
                xml::write_object(&mut out, o, false).map_err(|e| e.to_string())?;
                // Stopped where the limit is passed, not after the whole of it is built.
                if out.len() > xml::MAX_BYTES {
                    return Err("Change file exceeds 16 MiB".into());
                }
            }
            out.push_str(&format!("</{name}>"));
        }
        out.push_str("</osmChange>");
        if out.len() > xml::MAX_BYTES {
            return Err("Change file exceeds 16 MiB".into());
        }
        Ok(out.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::super::Edit;
    use super::*;

    #[test]
    fn versioned_changes_survive_local_save_and_preserve_order() -> Result<(), String> {
        let mut e = Editor::new(
            xml::read(
                br#"<osm version="0.6" upload="never">
        <node id="10" version="4" user="private" changeset="555" lat="1" lon="2"/>
        <node id="-1" lat="3" lon="4"/><way id="-1"><nd ref="10"/><nd ref="-1"/></way>
        <relation id="-2"><member type="relation" ref="-1" role=""/></relation>
        <relation id="-1"><member type="way" ref="-1" role="forward"/><member type="way" ref="-1" role="backward"/></relation>
        <node id="5" version="3" action="delete"/><way id="6" version="9" action="delete"><nd ref="5"/></way></osm>"#,
            )
            .map_err(|e| e.to_string())?,
        )?;
        e.apply([Edit::Tag(ObjectId::Node(super::super::NodeId(10)), "name".into(), Some("A & B".into()))])?;
        e.mark_saved();
        let out = e.osm_change()?;
        let text = std::str::from_utf8(&out).map_err(|e| e.to_string())?;
        assert!(!text.contains("private") && !text.contains("changeset=") && !text.contains("action="));
        let doc = roxmltree::Document::parse(text).map_err(|e| e.to_string())?;
        let root = doc.root_element();
        assert_eq!(root.tag_name().name(), "osmChange");
        assert_eq!(root.attribute("upload"), Some("never"));
        let ids = |section: &str| {
            root.children()
                .filter(|n| n.has_tag_name(section))
                .flat_map(|n| n.children())
                .filter_map(|n| n.attribute("id"))
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("create"), ["-1", "-1", "-1", "-2"]);
        assert_eq!(ids("modify"), ["10"]);
        assert_eq!(ids("delete"), ["6", "5"]);
        assert!(text.contains("id=\"10\" version=\"4\"") && text.contains("A &amp; B"));
        assert_eq!(root.descendants().filter_map(|n| n.attribute("role")).collect::<Vec<_>>(), ["forward", "backward", ""]);
        assert_eq!(e.changes().len(), 0);
        Ok(())
    }

    #[test]
    fn refuse_unversioned_unresolved_and_cyclic_changes() -> Result<(), String> {
        for data in [
            r#"<node id="2" action="modify" lat="1" lon="2"/>"#,
            r#"<way id="-1"><nd ref="-99"/></way>"#,
            r#"<relation id="-1"><member type="relation" ref="-1"/></relation>"#,
        ] {
            let doc = xml::read(format!("<osm version='0.6'>{data}</osm>").as_bytes()).map_err(|e| e.to_string())?;
            assert!(Editor::new(doc)?.osm_change().is_err());
        }
        Ok(())
    }
}
