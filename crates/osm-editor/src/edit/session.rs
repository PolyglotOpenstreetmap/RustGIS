//! Versioned local recovery files. Each line contains a strict, compact OSM XML
//! document. Batch prefixes identify absent objects, which XML cannot represent.
use super::{Batch, Editor, NodeId, ObjectId};
use rustgis_data::osm::xml;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// A working copy at its largest, and half as much again of history (within a 32-bit size).
pub const MAX_SESSION_BYTES: usize = xml::MAX_COPY_BYTES / 2 * 3;
const MAGIC: &str = "RustGIS-OSM/1";
const MAX_STEPS: usize = 10000;
const MAX_ENTRIES: usize = 250000;

fn token(id: ObjectId) -> String {
    match id {
        ObjectId::Node(NodeId(i)) => format!("n{i}"),
        ObjectId::Way(i) => format!("w{i}"),
        ObjectId::Relation(i) => format!("r{i}"),
    }
}

fn parse_id(text: &str) -> Result<ObjectId, String> {
    let (kind, n) = text.split_at_checked(1).ok_or("Missing identity")?;
    let id = n.parse::<i64>().map_err(|_| "Invalid session ID")?;
    match kind {
        "n" => Ok(ObjectId::Node(NodeId(id))),
        "w" => Ok(ObjectId::Way(id)),
        "r" => Ok(ObjectId::Relation(id)),
        _ => Err("Invalid session object type".into()),
    }
}

/// The selection as the header names it. Older versions need an object there, so with nothing
/// selected it is the copy's first one, its ID written with a leading zero: they read the same
/// object, and [`parse_selected`] tells the two apart.
fn selected_token(selected: Option<ObjectId>, first: ObjectId) -> String {
    let text = token(selected.unwrap_or(first));
    if selected.is_some() {
        return text;
    }
    let digits = text.find(|c: char| c.is_ascii_digit()).unwrap_or(text.len());
    let (kind, id) = text.split_at(digits);
    format!("{kind}0{id}")
}

/// The object the header names, and whether it was selected.
fn parse_selected(text: &str) -> Result<(ObjectId, bool), String> {
    let id = parse_id(text)?;
    Ok((id, token(id) == text))
}

fn encode<'a>(out: &mut Vec<u8>, kind: char, entries: impl Iterator<Item = (ObjectId, Option<&'a super::Object>)>) -> Result<(), String> {
    let mut prefix = String::from(kind);
    let mut objects = String::from("<osm version=\"0.6\">");
    for (id, value) in entries {
        if let Some(o) = value {
            xml::write_object(&mut objects, o, true).map_err(|e| e.to_string())?;
        } else {
            prefix.push(' ');
            prefix.push_str(&token(id));
        }
    }
    out.extend_from_slice(prefix.as_bytes());
    out.push(b'\t');
    out.extend_from_slice(objects.as_bytes());
    out.extend_from_slice(b"</osm>\n");
    if out.len() > MAX_SESSION_BYTES {
        return Err("Session exceeds its size limit".into());
    }
    Ok(())
}

fn decode(line: &str, left: &mut usize) -> Result<Batch, String> {
    let (prefix, body) = line.split_once('\t').ok_or("Missing history record")?;
    let mut entries = BTreeMap::new();
    for text in prefix.split_ascii_whitespace().skip(1) {
        *left = left.checked_sub(1).ok_or("Too many history objects")?;
        if entries.insert(parse_id(text)?, None).is_some() {
            return Err("Duplicate absent ID".into());
        }
    }
    let doc = xml::read(body.as_bytes()).map_err(|e| e.to_string())?;
    for o in doc.snapshot.objects() {
        *left = left.checked_sub(1).ok_or("Too many history objects")?;
        if entries.insert(o.id(), Some(o.clone())).is_some() {
            return Err("Conflicting history entries".into());
        }
    }
    Ok(entries.into_iter().collect())
}

impl Editor {
    /// Contains no file paths, imagery credentials or commands. The digest detects
    /// accidental corruption. All records must still pass the ordinary XML reader.
    pub fn session_bytes(&self, selected: Option<ObjectId>) -> Result<Vec<u8>, String> {
        if selected.is_some_and(|id| self.document.snapshot.get(id).is_none()) {
            return Err("Select an existing object first".into());
        }
        let first = self.document.snapshot.objects().next().ok_or("The working copy holds no objects")?.id();
        if self.undo.len() + self.redo.len() > MAX_STEPS
            || self.undo.iter().chain(&self.redo).map(Vec::len).sum::<usize>() + self.baseline.len() > MAX_ENTRIES
        {
            return Err("Session history too large. Save an OSM copy instead.".into());
        }
        // The snapshot is written straight into the session's bytes: its text is held once.
        let mut out = format!("{MAGIC} {}\n", selected_token(selected, first)).into_bytes();
        xml::write_to(&self.document, &mut out).map_err(|e| e.to_string())?;
        out.push(b'\n');
        encode(&mut out, 'B', self.baseline.iter().map(|(id, o)| (*id, o.as_ref())))?;
        for (kind, batches) in [('U', &self.undo), ('R', &self.redo)] {
            for batch in batches {
                encode(&mut out, kind, batch.iter().map(|(id, o)| (*id, o.as_ref())))?;
            }
        }
        let mut bytes = out;
        bytes.extend_from_slice(&Sha256::digest(&bytes));
        if bytes.len() > MAX_SESSION_BYTES {
            return Err("Session exceeds its size limit".into());
        }
        Ok(bytes)
    }

    pub fn resume(bytes: &[u8]) -> Result<(Self, Option<ObjectId>), String> {
        if !(32..=MAX_SESSION_BYTES).contains(&bytes.len()) {
            return Err("Invalid session length".into());
        }
        let (payload, checksum) = bytes.split_at(bytes.len() - 32);
        if &Sha256::digest(payload)[..] != checksum {
            return Err("Damaged OSM session".into());
        }
        let mut lines = std::str::from_utf8(payload).map_err(|_| "Invalid session encoding")?.lines();
        let header = lines.next().ok_or("Missing session header")?;
        let (format, id) = header.split_once(' ').ok_or("Missing session version")?;
        if format != MAGIC {
            return Err("Unsupported OSM session version".into());
        }
        let (named, chosen) = parse_selected(id)?;
        let doc = xml::read(lines.next().ok_or("Missing snapshot")?.as_bytes()).map_err(|e| e.to_string())?;
        if doc.snapshot.get(named).is_none() {
            return Err("Session selection is missing".into());
        }
        let mut editor = Editor::new(doc)?;
        let mut left = MAX_ENTRIES;
        let baseline = lines.next().ok_or("Missing checkpoint")?;
        if baseline.split_ascii_whitespace().next() != Some("B") {
            return Err("Invalid checkpoint".into());
        }
        editor.baseline = decode(baseline, &mut left)?.into_iter().collect();
        for (index, line) in lines.enumerate() {
            if index >= MAX_STEPS {
                return Err("Too many history steps".into());
            }
            let batch = decode(line, &mut left)?;
            if batch.is_empty() {
                return Err("Empty history step".into());
            }
            match line.split_ascii_whitespace().next() {
                Some("U") if editor.redo.is_empty() => editor.undo.push(batch),
                Some("R") => editor.redo.push(batch),
                _ => return Err("Invalid history record".into()),
            }
        }
        Ok((editor, chosen.then_some(named)))
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Edit, Operation};
    use super::*;

    #[test]
    fn restart_preserves_history_checkpoint_and_route_order() -> Result<(), String> {
        let mut e = Editor::new(xml::read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)?;
        let initial = xml::write(e.document()).map_err(|e| e.to_string())?;
        let visits = e.split_preview(-2, 1)?;
        let id = e.geometry(Operation::RouteSplit { way: -2, at: 1, visits })?;
        let split = e.osm_change()?;
        e.mark_saved();
        e.apply([Edit::Tag(id, "note".into(), Some("test &\ncopy".into()))])?;
        e.apply([Edit::Tag(id, "ref".into(), Some("R1".into()))])?;
        assert!(e.undo());
        let bytes = e.session_bytes(Some(id))?;
        let (mut restored, selected) = Editor::resume(&bytes)?;
        assert_eq!(selected, Some(id));
        assert_eq!(restored.document(), e.document());
        assert_eq!(restored.changes().len(), 1);
        assert!(restored.redo() && e.redo());
        assert_eq!(restored.document(), e.document());
        assert_eq!(restored.restore_saved(), 1);
        assert_eq!(restored.osm_change()?, split);
        assert!(restored.undo() && restored.undo() && restored.undo() && restored.undo());
        assert_eq!(xml::write(restored.document()).map_err(|e| e.to_string())?, initial);
        assert!(restored.redo());
        assert_eq!(restored.document().snapshot.parents(id).count(), 2);
        Ok(())
    }

    /// Older versions read every header here, and what they wrote keeps its selection.
    #[test]
    fn a_first_object_selected_is_not_nothing_selected() -> Result<(), String> {
        for (id, chosen, none) in [("1", "n1", "n01"), ("-7", "n-7", "n-07"), ("0", "n0", "n00")] {
            let text = format!(r#"<osm version="0.6"><node id="{id}" lat="50" lon="4"/><node id="9" lat="50" lon="4"/></osm>"#);
            let e = Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)?;
            let first = parse_id(chosen)?;
            assert_eq!(e.document().snapshot.objects().next().map(|o| o.id()), Some(first));
            for (selected, header) in [(Some(first), chosen), (None, none), (Some(ObjectId::Node(NodeId(9))), "n9")] {
                let bytes = e.session_bytes(selected)?;
                assert!(bytes.starts_with(format!("{MAGIC} {header}\n").as_bytes()), "{header}");
                assert_eq!(Editor::resume(&bytes)?.1, selected);
                assert_eq!(parse_id(header)?, selected.unwrap_or(first), "as older versions read it");
            }
        }
        Ok(())
    }

    #[test]
    fn corrupt_unknown_and_conflicting_sessions_are_rejected() -> Result<(), String> {
        for body in [
            "RustGIS-OSM/2 n1\n",
            "RustGIS-OSM/1 n1\n<osm version='0.6'><node id='1'/></osm>\nB n1\t<osm version='0.6'><node id='1'/></osm>\n",
        ] {
            let mut bytes = body.as_bytes().to_vec();
            bytes.extend_from_slice(&Sha256::digest(&bytes));
            assert!(Editor::resume(&bytes).is_err());
        }
        let e = Editor::new(xml::read(include_bytes!("../../../data/src/osm/walk.osm")).map_err(|e| e.to_string())?)?;
        let mut bytes = e.session_bytes(Some(ObjectId::Way(-2)))?;
        bytes[20] ^= 1;
        assert!(Editor::resume(&bytes).is_err());
        assert!(Editor::resume(&bytes[..22]).is_err());
        Ok(())
    }
}
