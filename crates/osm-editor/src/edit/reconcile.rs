//! Recheck the incoming snapshot at commit time. Never infer deletion from absence.
use super::{Action, Editor, ObjectId};
use rustgis_data::osm::xml;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Review {
    pub added: usize,
    pub newer: usize,
    pub stale: usize,
    pub conflicts: BTreeSet<ObjectId>,
}

/// What to do with an object that was edited here and that the server has otherwise. Without a
/// choice it stays as it is, with its old version: the server refuses an upload of that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The server's object, and the edits here go.
    Server,
    /// The object as it is here, as an edit of the server's version: uploading it replaces that.
    Mine,
}

/// Reviewed server data, ready to be taken over by the copy it was made for.
pub struct Merge(super::Batch);

fn carry_on(i: usize, go: &dyn Fn() -> bool) -> Result<(), String> {
    if i.is_multiple_of(1024) && !go() { Err("Cancelled".into()) } else { Ok(()) }
}

impl Editor {
    pub fn allow_download(&self) -> bool {
        self.document.header().get("download").is_none_or(|v| v == "true")
    }

    /// Asks `go` whether to carry on while it goes through the server's data.
    pub fn review(&self, remote: &xml::Document, go: &dyn Fn() -> bool) -> Result<Review, String> {
        if !self.allow_download() || remote.lossy() || ["upload", "download", "locked"].iter().any(|k| remote.header().contains_key(*k)) {
            return Err("Restricted or incomplete document".into());
        }
        let mut r = Review::default();
        for (i, obj) in remote.snapshot.objects().enumerate() {
            carry_on(i, go)?;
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

    /// What [`Self::merge`] takes over. Disputed objects stay as they are unless chosen otherwise. It goes
    /// through the whole copy to see that the result can still be saved, and asks `go` whether to carry on.
    pub fn reconcile(&self, remote: &xml::Document, choices: &BTreeMap<ObjectId, Choice>, go: &dyn Fn() -> bool) -> Result<Merge, String> {
        let r = self.review(remote, go)?;
        if !choices.keys().all(|id| r.conflicts.contains(id)) {
            return Err("Review the current conflicts again".into());
        }
        let mut batch = BTreeMap::new();
        for (i, obj) in remote.snapshot.objects().enumerate() {
            carry_on(i, go)?;
            let id = obj.id();
            let local = self.document.snapshot.get(id);
            let new = match (choices.get(&id), local) {
                (Some(Choice::Mine), Some(local)) => {
                    let mut mine = local.clone();
                    // It would be uploaded as an object that is there, which nobody made of it.
                    if local.metadata.visible == Some(false) && local.metadata.action != Some(Action::Delete) {
                        let (kind, number) = xml::identity(id);
                        return Err(format!(
                            "Your version of {kind} {number} is hidden, so it can't replace the server's. Choose another version."
                        ));
                    }
                    mine.metadata = obj.metadata.clone();
                    mine.metadata.action = local.metadata.action.or(Some(Action::Modify));
                    mine
                }
                (Some(_), _) => obj.clone(),
                (None, _) if r.conflicts.contains(&id) => continue,
                (None, Some(local)) if local.metadata.version >= obj.metadata.version => continue,
                (None, _) => obj.clone(),
            };
            batch.insert(id, Some(new));
        }
        let old = self.document.snapshot.objects().filter(|o| !batch.contains_key(&o.id()));
        let (mut text, mut size) = (String::new(), xml::envelope(&self.document).map_err(|e| e.to_string())?);
        for (i, object) in old.chain(batch.values().flatten()).enumerate() {
            carry_on(i, go)?;
            text.clear();
            xml::write_object(&mut text, object, true).map_err(|e| e.to_string())?;
            size = size.saturating_add(text.len());
        }
        if size > xml::MAX_COPY_BYTES {
            return Err(format!("With this data the copy exceeds {} MiB and can't be saved", xml::MAX_COPY_BYTES >> 20));
        }
        Ok(Merge(batch.into_iter().collect()))
    }

    /// Takes over what [`Self::reconcile`] found for this copy, in one undo step. Gives how many objects.
    pub fn merge(&mut self, merge: Merge) -> usize {
        self.commit(merge.0)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Edit;
    use super::*;

    fn merge(e: &mut Editor, remote: &xml::Document, choices: &BTreeMap<ObjectId, Choice>) -> Result<usize, String> {
        let found = e.reconcile(remote, choices, &|| true)?;
        Ok(e.merge(found))
    }

    #[test]
    fn a_merge_can_be_cancelled_and_leaves_the_copy() -> Result<(), String> {
        let read = |s: &str| xml::read(s.as_bytes()).map_err(|e| e.to_string());
        let e = Editor::new(read("<osm version='0.6'><way id='1' version='2'/></osm>")?)?;
        let remote = read("<osm version='0.6'><way id='1' version='3'/></osm>")?;
        // In the review, in choosing what to take over and in the check that it can be saved.
        for asked in 0..3 {
            let left = std::cell::Cell::new(asked);
            let stopped = e.reconcile(&remote, &BTreeMap::new(), &|| left.replace(left.get() - 1) > 0);
            assert!(stopped.is_err_and(|e| e == "Cancelled") && left.get() == -1, "{asked}");
        }
        assert_eq!(e.changes().len(), 0);
        Ok(())
    }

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
        let r = e.review(&remote, &|| true)?;
        assert_eq!((r.added, r.newer, r.stale), (1, 1, 1));
        assert_eq!(r.conflicts, BTreeSet::from([id]));
        assert_eq!(merge(&mut e, &remote, &BTreeMap::new())?, 2);
        assert!(e.osm_change().is_ok());
        assert_eq!(merge(&mut e, &remote, &BTreeMap::from([(id, Choice::Server)]))?, 1);
        assert!(e.osm_change().is_err());
        e.apply([Edit::Tag(id, "ref".into(), Some("new".into()))])?;
        assert!(String::from_utf8_lossy(&e.osm_change()?).contains("version=\"3\""));
        assert!(e.undo() && e.undo() && e.undo());
        assert!(e.document.snapshot.get(ObjectId::Relation(1)).is_none());
        assert_eq!(e.document.snapshot.get(id).ok_or("lost way")?.tags[0].1, "local");
        Ok(())
    }

    #[test]
    fn an_edit_can_be_kept_on_the_version_of_the_server() -> Result<(), String> {
        let read = |s: &str| xml::read(s.as_bytes()).map_err(|e| e.to_string());
        let tag = |v: &str| format!("<tag k='name' v='{v}'/>");
        let mut e = Editor::new(read(&format!(
            "<osm version='0.6'><way id='1' version='2'>{}</way><way id='2' version='2' action='delete'/><way id='3' version='2'/></osm>",
            tag("old")
        ))?)?;
        let ids = [1, 2, 3].map(ObjectId::Way);
        e.apply([Edit::Tag(ids[0], "name".into(), Some("mine".into())), Edit::Tag(ids[2], "ref".into(), Some("3".into()))])?;
        let remote = read(&format!(
            "<osm version='0.6'><way id='1' version='5'>{}</way><way id='2' version='3'/><way id='3' version='3'/></osm>",
            tag("theirs")
        ))?;
        let mine = BTreeMap::from([(ids[0], Choice::Mine), (ids[1], Choice::Mine)]);
        assert_eq!(merge(&mut e, &remote, &mine)?, 2);
        let change = String::from_utf8_lossy(&e.osm_change()?).into_owned();
        assert!(
            change.contains("<modify><way id=\"1\" version=\"5\"") && change.contains("mine") && !change.contains("theirs"),
            "{change}"
        );
        assert!(change.contains("<delete><way id=\"2\" version=\"3\""), "{change}");
        assert!(change.contains("<way id=\"3\" version=\"2\""), "without a choice it stays as it is: {change}");
        // Asked again there is nothing newer, only what differs here.
        assert!(e.review(&remote, &|| true)?.conflicts.contains(&ids[0]) && e.undo());
        assert!(String::from_utf8_lossy(&e.osm_change()?).contains("<way id=\"1\" version=\"2\""));
        assert!(merge(&mut e, &remote, &BTreeMap::from([(ObjectId::Way(9), Choice::Mine)])).is_err());
        Ok(())
    }

    #[test]
    fn a_hidden_object_does_not_replace_the_one_of_the_server() -> Result<(), String> {
        let read = |s: &str| xml::read(s.as_bytes()).map_err(|e| e.to_string());
        let remote = read("<osm version='0.6'><way id='1' version='3'/><way id='2' version='3'/></osm>")?;
        let mine = BTreeMap::from([(ObjectId::Way(1), Choice::Mine)]);
        for (action, fine) in [("", false), ("action='modify'", false), ("action='delete'", true)] {
            let text = format!("<osm version='0.6'><way id='1' version='2' visible='false' {action}><tag k='a' v='b'/></way></osm>");
            let mut e = Editor::new(read(&text)?)?;
            let before = xml::write(e.document()).map_err(|e| e.to_string())?;
            assert_eq!(merge(&mut e, &remote, &mine).is_ok(), fine, "{action}");
            assert_eq!(xml::write(e.document()).map_err(|e| e.to_string())? == before, !fine, "{action}");
        }
        Ok(())
    }
}
