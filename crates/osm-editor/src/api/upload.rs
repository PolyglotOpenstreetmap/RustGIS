//! One immutable reviewed diff per changeset. Never retry a write after losing its response.
use super::Account;
use crate::edit::Editor;
use rustgis_data::osm::{
    model::{Element, Metadata, NodeId, ObjectId, Snapshot},
    xml,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
};

pub struct Preview {
    diff: String,
    comment: String,
    create: String,
    snapshot: Vec<u8>,
    expected: BTreeMap<ObjectId, Option<u64>>,
    offsets: Vec<usize>,
}

pub struct Receipt {
    pub changeset: i64,
    pub closed: bool,
    pub editor: Editor,
    pub remapped: BTreeMap<ObjectId, ObjectId>,
}

fn typed(kind: &str, value: Option<&str>) -> Result<ObjectId, String> {
    let id = value.and_then(|v| v.parse::<i64>().ok()).ok_or("Missing OSM identity")?;
    match kind {
        "node" => Ok(ObjectId::Node(NodeId(id))),
        "way" => Ok(ObjectId::Way(id)),
        "relation" => Ok(ObjectId::Relation(id)),
        _ => Err("Unknown OSM element".into()),
    }
}

impl Preview {
    pub fn new(editor: &Editor, comment: &str) -> Result<Self, String> {
        let comment = comment.trim();
        if comment.is_empty() || comment.chars().count() > 255 || comment.chars().any(char::is_control) {
            return Err("Use a single-line changeset comment of 1–255 characters".into());
        }
        let doc = editor.document();
        if doc.header().get("upload").is_some_and(|s| s != "true") {
            return Err("This document restricts upload".into());
        }
        let snapshot = xml::write(doc).map_err(|e| e.to_string())?;
        let diff = String::from_utf8(editor.osm_change()?).map_err(|_| "Invalid OSMChange")?;
        let tree = roxmltree::Document::parse(&diff).map_err(|_| "Invalid OSMChange")?;
        let mut offsets = vec![];
        let mut expected = BTreeMap::new();
        for section in tree.root_element().children().filter(|n| n.is_element()) {
            for obj in section.children().filter(|n| n.is_element()) {
                let kind = obj.tag_name().name();
                let id = typed(kind, obj.attribute("id"))?;
                let version = obj.attribute("version").and_then(|v| v.parse::<u64>().ok()).ok_or("Missing version")?;
                let next = if section.has_tag_name("delete") { None } else { Some(version.checked_add(1).ok_or("Version overflow")?) };
                expected.insert(id, next);
                offsets.push(obj.range().start + 1 + kind.len());
            }
        }
        if expected.is_empty() || expected.len() > 10000 {
            return Err("Review a changeset with 1–10,000 objects".into());
        }
        let mut create = String::from("<osm version=\"0.6\"><changeset><tag k=\"created_by\" v=\"RustGIS\"/><tag k=\"comment\"");
        xml::attr(&mut create, "v", comment).map_err(|e| e.to_string())?;
        create.push_str("/></changeset></osm>");
        Ok(Self { diff, comment: comment.into(), create, snapshot, expected, offsets })
    }

    pub fn diff(&self) -> &str {
        &self.diff
    }
    pub fn comment(&self) -> &str {
        &self.comment
    }
    pub fn count(&self) -> usize {
        self.expected.len()
    }

    fn payload(&self, id: i64) -> String {
        let attr = format!(" changeset=\"{id}\"");
        let mut out = String::new();
        let mut start = 0;
        for &offset in &self.offsets {
            out.push_str(&self.diff[start..offset]);
            out.push_str(&attr);
            start = offset;
        }
        out.push_str(&self.diff[start..]);
        out
    }

    /// Consume the exact preview the user approved. Failure after POST may mean it was accepted.
    pub fn upload(self, account: &Account) -> Result<Receipt, String> {
        self.send(super::client(), "https://api.openstreetmap.org/api/0.6/changeset", account)
    }

    fn send(self, agent: &ureq::Agent, base: &str, account: &Account) -> Result<Receipt, String> {
        let put = |url: String| agent.put(url).header("Authorization", account.0.as_str()).header("Content-Type", "text/xml");
        let created = put(format!("{base}/create"))
            .send(self.create.as_str())
            .map_err(|_| "Changeset creation uncertain. Check your OSM account.")?;
        let id = body(created, 64)?.trim().parse::<i64>().ok().filter(|v| *v > 0).ok_or("Invalid changeset ID. Check your account.")?;
        let reply = agent
            .post(format!("{base}/{id}/upload"))
            .header("Authorization", account.0.as_str())
            .header("Content-Type", "text/xml")
            .send(self.payload(id).as_str());
        let closed = put(format!("{base}/{id}/close")).send_empty().is_ok_and(|r| r.status().as_u16() == 200);
        let result = reply
            .map_err(|_| "No upload response".to_string())
            .and_then(|r| body(r, 2 * 1024 * 1024))
            .and_then(|text| self.accept(id, closed, &text));
        result.map_err(|e| format!("Changeset {id} (close confirmed: {closed}). {e}. Check OSM before any retry."))
    }

    fn accept(self, changeset: i64, closed: bool, text: &str) -> Result<Receipt, String> {
        if text.matches('<').count() > 20010 || text.matches('=').count() > 50000 {
            return Err("Oversized upload result".into());
        }
        let tree = roxmltree::Document::parse(text).map_err(|_| "Unreadable upload result")?;
        let root = tree.root_element();
        if !root.has_tag_name("diffResult") {
            return Err("Missing diffResult".into());
        }
        let mut pending = self.expected;
        let mut versions = BTreeMap::new();
        let mut remapped = BTreeMap::new();
        let mut deleted = BTreeSet::new();
        let mut doc = xml::read(&self.snapshot).map_err(|e| e.to_string())?;
        for n in root.children().filter(|n| n.is_element()) {
            let kind = n.tag_name().name();
            let old = typed(kind, n.attribute("old_id"))?;
            match pending.remove(&old).ok_or("Unknown or duplicate result")? {
                None => {
                    if n.attribute("new_id").is_some() || n.attribute("new_version").is_some() {
                        return Err("Deletion not confirmed".into());
                    }
                    deleted.insert(old);
                }
                Some(version) => {
                    let new = typed(kind, n.attribute("new_id"))?;
                    if xml::identity(new).1 <= 0
                        || (xml::identity(old).1 > 0 && old != new)
                        || n.attribute("new_version").and_then(|x| x.parse::<u64>().ok()) != Some(version)
                    {
                        return Err("Unexpected server identity or version".into());
                    }
                    if old != new {
                        if doc.snapshot.get(new).is_some() || doc.snapshot.parents(new).next().is_some() {
                            return Err("Server ID collision".into());
                        }
                        remapped.insert(old, new);
                    }
                    versions.insert(old, version);
                }
            }
        }
        if !pending.is_empty() {
            return Err("Incomplete upload result".into());
        }
        let mut updated = Snapshot::default();
        let map = |id: ObjectId| remapped.get(&id).copied().unwrap_or(id);
        for source in doc.snapshot.objects() {
            let old = source.id();
            if deleted.contains(&old) || (xml::identity(old).1 < 0 && !remapped.contains_key(&old)) {
                continue;
            }
            let mut o = source.clone();
            if let Some(&v) = versions.get(&old) {
                o.metadata = Metadata { version: Some(v), changeset: Some(changeset), visible: Some(true), ..Default::default() };
            } else {
                o.metadata.action = None;
            }
            match (&mut o.element, map(old)) {
                (Element::Node { id, .. }, ObjectId::Node(n)) => *id = n,
                (Element::Way { id, nodes }, ObjectId::Way(w)) => {
                    *id = w;
                    for n in nodes {
                        if let ObjectId::Node(v) = map(ObjectId::Node(*n)) {
                            *n = v;
                        }
                    }
                }
                (Element::Relation { id, members }, ObjectId::Relation(r)) => {
                    *id = r;
                    for m in members {
                        m.target = map(m.target);
                    }
                }
                _ => return Err("Server changed object type".into()),
            }
            updated.insert(o).map_err(|_| "Duplicate assigned ID")?;
        }
        doc.snapshot = updated;
        xml::write(&doc).map_err(|e| e.to_string())?;
        Ok(Receipt { changeset, closed, editor: Editor::new(doc)?, remapped })
    }
}

fn body(mut r: ureq::http::Response<ureq::Body>, limit: u64) -> Result<String, String> {
    match r.status().as_u16() {
        200 => {}
        409 | 412 => return Err("OSM conflict. Refresh the affected objects and review their versions".into()),
        status => return Err(format!("OSM returned HTTP {status}")),
    }
    let mut text = String::new();
    r.body_mut().as_reader().take(limit + 1).read_to_string(&mut text).map_err(|_| "Interrupted response")?;
    if text.len() as u64 > limit {
        return Err("Response too large".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Authorization;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        time::Duration,
    };

    const SOURCE: &str = r#"<osm version="0.6"><node id="-1" lat="50" lon="4"/><node id="2" lat="51" lon="4" version="3"/>
        <way id="-1"><nd ref="-1"/><nd ref="2"/></way>
        <relation id="8" version="3" action="modify"><member type="way" ref="-1" role="out"/><member type="way" ref="-1" role="back"/></relation>
        <node id="9" action="delete" version="4" lat="50" lon="5"/></osm>"#;
    const RESULT: &str = r#"<diffResult version="0.6"><node old_id="-1" new_id="42" new_version="1"/><way old_id="-1" new_id="77" new_version="1"/><relation old_id="8" new_id="8" new_version="4"/><node old_id="9"/></diffResult>"#;
    fn plan() -> Result<Preview, String> {
        Preview::new(&Editor::new(xml::read(SOURCE.as_bytes()).map_err(|e| e.to_string())?)?, "Fix A & B")
    }

    #[test]
    fn refuses_restricted_and_unconfirmed_changes() -> Result<(), String> {
        let doc = xml::read(SOURCE.replace("<osm ", "<osm upload='never' ").as_bytes()).map_err(|e| e.to_string())?;
        assert!(Preview::new(&Editor::new(doc)?, "Testing").is_err());
        for text in [
            "<diffResult/>".to_string(),
            RESULT.replace("77", "-1"),
            RESULT.replace("42", "2"),
            RESULT.replace("new_version=\"4\"", "new_version=\"6\""),
            RESULT.replace("</diffResult>", "<node old_id='9'/></diffResult>"),
        ] {
            assert!(plan()?.accept(5, true, &text).is_err());
        }
        Ok(())
    }

    fn serve(listener: TcpListener, interrupt: bool) -> std::io::Result<()> {
        for (i, (request, reply)) in [
            ("POST /token", r#"{"access_token":"fake","token_type":"Bearer","scope":"write_api"}"#),
            ("PUT /create", "123"),
            ("POST /123/upload", RESULT),
            ("PUT /123/close", ""),
        ]
        .into_iter()
        .enumerate()
        {
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(&socket);
            let mut line = String::new();
            reader.read_line(&mut line)?;
            assert_eq!(line, format!("{request} HTTP/1.1\r\n"));
            let mut length = 0;
            let mut authorized = false;
            loop {
                line.clear();
                if reader.read_line(&mut line)? == 0 || line == "\r\n" {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(len) = lower.strip_prefix("content-length: ") {
                    length = len.trim().parse::<usize>().unwrap_or_default();
                }
                authorized |= lower.trim() == "authorization: bearer fake";
            }
            assert_eq!(authorized, i > 0);
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes)?;
            let s = String::from_utf8_lossy(&bytes);
            match i {
                0 => assert!(s.contains("code_verifier=") && s.contains("code=abc") && !s.contains("client_secret")),
                1 => assert!(s.contains("Fix A &amp; B")),
                2 => {
                    assert_eq!(s.matches("changeset=\"123\"").count(), 4);
                    assert!(roxmltree::Document::parse(&s).is_ok());
                    if interrupt {
                        write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: 80\r\nConnection: close\r\n\r\n<diff")?;
                        continue;
                    }
                }
                _ => {}
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len())?;
        }
        Ok(())
    }

    #[test]
    fn oauth_upload_remap_and_close_even_after_interruption() -> Result<(), Box<dyn std::error::Error>> {
        for interrupt in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let base = format!("http://{}", listener.local_addr()?);
            let server = std::thread::Builder::new().spawn(move || serve(listener, interrupt))?;
            let client = ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(5))).build().into();
            let (auth, url) = Authorization::begin("client")?;
            assert!(url.contains("code_challenge_method=S256") && !url.contains("code_verifier"));
            let account = auth.exchange_at(&client, &format!("{base}/token"), "abc")?;
            let result = plan()?.send(&client, &base, &account);
            if interrupt {
                assert!(result.is_err_and(|e| e.contains("123") && e.contains("close confirmed: true")));
            } else {
                let r = result?;
                assert!(r.closed && r.editor.osm_change().is_err());
                let data = &r.editor.document().snapshot;
                assert_eq!(data.parents(ObjectId::Way(77)).count(), 2);
                assert_eq!(data.parents(ObjectId::Node(NodeId(42))).count(), 1);
                assert_eq!(data.get(ObjectId::Relation(8)).ok_or("lost relation")?.metadata.version, Some(4));
                assert!(data.get(ObjectId::Node(NodeId(9))).is_none());
            }
            server.join().map_err(|_| "mock failed")??;
        }
        Ok(())
    }
}
