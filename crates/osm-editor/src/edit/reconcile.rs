//! Recheck the incoming snapshot at commit time. Never infer deletion from absence.
use super::{Editor, ObjectId};
use rustgis_data::osm::xml;
use std::collections::BTreeSet;

#[derive(Default)]
pub struct Review {
    pub added: usize,
    pub newer: usize,
    pub stale: usize,
    pub conflicts: BTreeSet<ObjectId>,
}

impl Editor {
    pub fn allow_download(&self) -> bool {
        self.document.header().get("download").is_none_or(|v| v == "true")
    }

    pub fn review(&self, remote: &xml::Document) -> Result<Review, String> {
        if !self.allow_download() || remote.lossy() || ["upload", "download", "locked"].iter().any(|k| remote.header().contains_key(*k)) {
            return Err("Restricted or incomplete document".into());
        }
        let mut r = Review::default();
        for obj in remote.snapshot.objects() {
            let id = obj.id();
            let version = obj.metadata.version;
            if xml::identity(id).1 <= 0
                || version.unwrap_or_default() == 0
                || obj.metadata.action.is_some()
                || obj.metadata.visible == Some(false)
            {
                return Err("Expected versioned server data".into());
            }
            match self.document.snapshot.get(id) {
                None => r.added += 1,
                Some(local) if local.metadata.version > version => r.stale += 1,
                Some(local)
                    if local.metadata.version == version
                        && local.element == obj.element
                        && local.tags == obj.tags
                        && local.metadata.visible != Some(false)
                        && local.metadata.action.is_none() => {}
                Some(local)
                    if local.metadata.version.is_some()
                        && local.metadata.version < version
                        && local.metadata.action.is_none()
                        && local.metadata.visible != Some(false) =>
                {
                    r.newer += 1
                }
                Some(_) => {
                    r.conflicts.insert(id);
                }
            }
        }
        Ok(r)
    }

    /// Keep disputed objects unless explicitly selected to take the server version.
    pub fn reconcile(&mut self, remote: &xml::Document, take: &BTreeSet<ObjectId>) -> Result<usize, String> {
        let r = self.review(remote)?;
        if !take.is_subset(&r.conflicts) {
            return Err("Review the current conflicts again".into());
        }
        let mut batch = vec![];
        for obj in remote.snapshot.objects() {
            let id = obj.id();
            let update = if r.conflicts.contains(&id) {
                take.contains(&id)
            } else {
                self.document.snapshot.get(id).is_none_or(|local| local.metadata.version < obj.metadata.version)
            };
            if update {
                batch.push((id, Some(obj.clone())));
            }
        }
        // Verify that the combined working copy can still be saved before altering history.
        for (id, o) in &mut batch {
            self.document.snapshot.exchange(*id, o);
        }
        let check = xml::write(&self.document);
        for (id, o) in &mut batch {
            self.document.snapshot.exchange(*id, o);
        }
        check.map_err(|e| e.to_string())?;
        Ok(self.commit(batch))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Edit;
    use super::*;
    #[test]
    fn merge_preserves_edits_and_is_reversible() -> Result<(), String> {
        let read = |s: &str| xml::read(s.as_bytes()).map_err(|e| e.to_string());
        let mut e =
            Editor::new(read("<osm version='0.6'><way id='1' version='2'/><way id='2' version='4'/><way id='3' version='1'/></osm>")?)?;
        let id = ObjectId::Way(1);
        e.apply([Edit::Tag(id, "name".into(), Some("local".into()))])?;
        let remote = read(
            "<osm version='0.6'><way id='1' version='3'/><way id='2' version='3'/><way id='3' version='2'/><relation id='1' version='1'/></osm>",
        )?;
        let r = e.review(&remote)?;
        assert_eq!((r.added, r.newer, r.stale), (1, 1, 1));
        assert_eq!(r.conflicts, BTreeSet::from([id]));
        assert_eq!(e.reconcile(&remote, &BTreeSet::new())?, 2);
        assert!(e.osm_change().is_ok());
        assert_eq!(e.reconcile(&remote, &r.conflicts)?, 1);
        assert!(e.osm_change().is_err());
        e.apply([Edit::Tag(id, "ref".into(), Some("new".into()))])?;
        assert!(String::from_utf8_lossy(&e.osm_change()?).contains("version=\"3\""));
        assert!(e.undo() && e.undo() && e.undo());
        assert!(e.document.snapshot.get(ObjectId::Relation(1)).is_none());
        assert_eq!(e.document.snapshot.get(id).ok_or("lost way")?.tags[0].1, "local");
        Ok(())
    }
}
