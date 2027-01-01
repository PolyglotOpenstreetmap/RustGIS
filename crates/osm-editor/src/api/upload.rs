//! One immutable reviewed diff per changeset. Never retry a write after losing its response.
use super::Account;
use crate::edit::Editor;
use rustgis_data::osm::{
    model::{Element, Metadata, NodeId, Object, ObjectId, Snapshot},
    xml,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    sync::atomic::AtomicBool,
    time::Duration,
};

/// How long sending a diff and waiting for the answer may take. It can be 16 MiB, and the server
/// answers when it has saved all of it. Giving up sooner leaves it unknown whether it did.
const UPLOAD: Duration = Duration::from_secs(600);

/// An upload that wasn't confirmed.
#[derive(Debug)]
pub struct Failure {
    /// The changes may have been saved. Else the server saved none of them.
    pub uncertain: bool,
    pub why: String,
}

impl Failure {
    fn unknown(why: impl Into<String>) -> Self {
        Self { uncertain: true, why: why.into() }
    }
    fn refused(why: impl Into<String>) -> Self {
        Self { uncertain: false, why: why.into() }
    }
}

pub struct Preview {
    diff: String,
    comment: String,
    create: String,
    expected: BTreeMap<ObjectId, Option<u64>>,
    offsets: Vec<usize>,
}

pub struct Receipt {
    pub changeset: i64,
    pub closed: bool,
    /// What the upload made of the objects, for [`Editor::uploaded`].
    pub changed: Vec<(ObjectId, Option<Object>)>,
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
    /// Setting `cancel` stops looking for the changes. What follows is quick: there are at most 16 MiB
    /// of them.
    pub fn new(editor: &Editor, comment: &str, cancel: &AtomicBool) -> Result<Self, String> {
        let comment = comment.trim();
        if comment.is_empty() || comment.chars().count() > 255 || comment.chars().any(char::is_control) {
            return Err("Use a single-line changeset comment of 1–255 characters".into());
        }
        if editor.document().header().get("upload").is_some_and(|s| s != "true") {
            return Err("This document restricts upload".into());
        }
        let diff = String::from_utf8(editor.osm_change_while(cancel)?).map_err(|_| "Invalid OSMChange")?;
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
        Ok(Self { diff, comment: comment.into(), create, expected, offsets })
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

    /// Consume the exact preview the user approved, of `editor` as it still is. A failure says whether
    /// it may have been accepted.
    pub fn upload(self, editor: &Editor, account: &Account) -> Result<Receipt, Failure> {
        self.send(editor, super::client(), "https://api.openstreetmap.org/api/0.6/changeset", account)
    }

    fn send(self, editor: &Editor, agent: &ureq::Agent, base: &str, account: &Account) -> Result<Receipt, Failure> {
        if editor.osm_change().ok().as_deref() != Some(self.diff.as_bytes()) {
            return Err(Failure::refused("The changes are not those reviewed. Preview the changeset again."));
        }
        let put = |url: String| agent.put(url).header("Authorization", account.0.as_str()).header("Content-Type", "text/xml");
        // Without a changeset none of the changes is sent, whatever became of the request.
        let created = put(format!("{base}/create")).send(self.create.as_str());
        let id = created
            .map_err(|e| format!("No changeset could be opened: {e}."))
            .and_then(|r| body(r, 64).map_err(|e| e.why))
            .and_then(|id| id.trim().parse::<i64>().ok().filter(|v| *v > 0).ok_or("The server gave no changeset ID.".into()))
            .map_err(Failure::refused)?;
        let reply = agent
            .post(format!("{base}/{id}/upload"))
            .header("Authorization", account.0.as_str())
            .header("Content-Type", "text/xml")
            .config()
            .timeout_global(Some(UPLOAD))
            .timeout_connect(Some(Duration::from_secs(30)))
            .build()
            .send(self.payload(id).as_str());
        let closed = put(format!("{base}/{id}/close")).send_empty().is_ok_and(|r| r.status().as_u16() == 200);
        let result = reply
            .map_err(|_| Failure::unknown("No upload response."))
            .and_then(|r| body(r, 2 * 1024 * 1024))
            .and_then(|text| self.accept(&editor.document().snapshot, id, closed, &text).map_err(|e| Failure::unknown(format!("{e}."))));
        result.map_err(|mut e| {
            if e.uncertain {
                e.why = format!("Changeset {id} (close confirmed: {closed}). {} Check OSM before any retry.", e.why);
            }
            e
        })
    }

    fn accept(self, data: &Snapshot, changeset: i64, closed: bool, text: &str) -> Result<Receipt, String> {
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
        let mut assigned = BTreeSet::new();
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
                        if !assigned.insert(new) || data.get(new).is_some() || data.parents(new).next().is_some() {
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
        // Those with a local number or an edit, whether sent or not, and what refers to a new number.
        let edited = data.objects().filter(|o| o.metadata.action.is_some() || xml::identity(o.id()).1 < 0).map(Object::id);
        let parents = remapped.keys().flat_map(|id| data.parents(*id)).map(|p| p.parent);
        let touched: BTreeSet<ObjectId> = edited.chain(parents).collect();
        let now = |id: ObjectId| remapped.get(&id).copied().unwrap_or(id);
        // Everything out first, so that a new number is never one still in use.
        let mut changed = vec![];
        let mut kept = vec![];
        for &old in &touched {
            let gone = deleted.contains(&old) || (xml::identity(old).1 < 0 && !remapped.contains_key(&old));
            if gone || now(old) != old {
                changed.push((old, None));
            }
            let Some(mut o) = data.get(old).filter(|_| !gone).cloned() else { continue };
            if let Some(&v) = versions.get(&old) {
                o.metadata = Metadata { version: Some(v), changeset: Some(changeset), visible: Some(true), ..Default::default() };
            } else {
                o.metadata.action = None;
            }
            match (&mut o.element, now(old)) {
                (Element::Node { id, .. }, ObjectId::Node(n)) => *id = n,
                (Element::Way { id, nodes }, ObjectId::Way(w)) => {
                    *id = w;
                    for n in nodes {
                        if let ObjectId::Node(v) = now(ObjectId::Node(*n)) {
                            *n = v;
                        }
                    }
                }
                (Element::Relation { id, members }, ObjectId::Relation(r)) => {
                    *id = r;
                    for m in members {
                        m.target = now(m.target);
                    }
                }
                _ => return Err("Server changed object type".into()),
            }
            kept.push((o.id(), Some(o)));
        }
        changed.extend(kept);
        Ok(Receipt { changeset, closed, changed, remapped })
    }
}

/// The text of a good answer. OSM saves a diff whole or not at all, so a client error means that
/// nothing was saved. Not so one from the server's side, or a proxy that stopped waiting.
fn body(mut r: ureq::http::Response<ureq::Body>, limit: u64) -> Result<String, Failure> {
    let status = r.status().as_u16();
    if status != 200 {
        let why = match said(&mut r) {
            Some(text) => format!("OpenStreetMap answered (HTTP {status}): {text}"),
            None => format!("OpenStreetMap answered HTTP {status}."),
        };
        return Err(match status {
            409 | 412 => Failure::refused(format!("{why} Refresh what it names and choose which version to keep.")),
            408 => Failure::unknown(why),
            400..=499 => Failure::refused(why),
            _ => Failure::unknown(why),
        });
    }
    let mut text = String::new();
    r.body_mut().as_reader().take(limit + 1).read_to_string(&mut text).map_err(|_| Failure::unknown("Interrupted response."))?;
    if text.len() as u64 > limit {
        return Err(Failure::unknown("Response too large."));
    }
    Ok(text)
}

/// What the server says is wrong, in a line. A web page, as a proxy gives, says nothing here.
fn said(r: &mut ureq::http::Response<ureq::Body>) -> Option<String> {
    let mut bytes = vec![];
    r.body_mut().as_reader().take(4096).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut line = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if line.is_empty() || line.starts_with('<') {
        return None;
    }
    if let Some((at, _)) = line.char_indices().nth(400) {
        line.truncate(at);
        line.push('…');
    }
    if !line.ends_with(['.', '…']) {
        line.push('.');
    }
    Some(line)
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
    static GO: AtomicBool = AtomicBool::new(false);
    fn source() -> Result<Editor, String> {
        Editor::new(xml::read(SOURCE.as_bytes()).map_err(|e| e.to_string())?)
    }
    fn plan() -> Result<Preview, String> {
        Preview::new(&source()?, "Fix A & B", &GO)
    }

    #[test]
    fn refuses_restricted_and_unconfirmed_changes() -> Result<(), String> {
        let doc = xml::read(SOURCE.replace("<osm ", "<osm upload='never' ").as_bytes()).map_err(|e| e.to_string())?;
        assert!(Preview::new(&Editor::new(doc)?, "Testing", &GO).is_err());
        assert!(Preview::new(&source()?, "Testing", &AtomicBool::new(true)).is_err_and(|e| e == "Cancelled"));
        for text in [
            "<diffResult/>".to_string(),
            RESULT.replace("77", "-1"),
            RESULT.replace("42", "2"),
            RESULT.replace("new_version=\"4\"", "new_version=\"6\""),
            RESULT.replace("</diffResult>", "<node old_id='9'/></diffResult>"),
        ] {
            assert!(plan()?.accept(&source()?.document().snapshot, 5, true, &text).is_err());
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
            let mut editor = source()?;
            let result = plan()?.send(&editor, &client, &base, &account);
            if interrupt {
                assert!(result.is_err_and(|e| e.uncertain && e.why.contains("123") && e.why.contains("close confirmed: true")));
            } else {
                let r = result.map_err(|e| e.why)?;
                editor.uploaded(r.changed);
                assert!(r.closed && editor.osm_change().is_err() && !editor.undo() && editor.changes().len() == 0);
                let data = &editor.document().snapshot;
                assert_eq!(data.parents(ObjectId::Way(77)).count(), 2);
                assert_eq!(data.parents(ObjectId::Node(NodeId(42))).count(), 1);
                assert_eq!(data.get(ObjectId::Relation(8)).ok_or("lost relation")?.metadata.version, Some(4));
                assert!(data.get(ObjectId::Node(NodeId(9))).is_none());
                // The same as the copy read anew, indexes included.
                let text = xml::write(editor.document()).map_err(|e| e.to_string())?;
                assert_eq!(&xml::read(&text)?, editor.document());
            }
            server.join().map_err(|_| "mock failed")??;
        }
        Ok(())
    }

    /// Answers one request after another with a status, a text and a wait before it.
    fn answers(listener: TcpListener, replies: Vec<(&'static str, &'static str, u64)>) -> std::io::Result<Vec<String>> {
        let mut asked = vec![];
        for (status, reply, wait) in replies {
            let (mut socket, _) = listener.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(&socket);
            let (mut line, mut length) = (String::new(), 0);
            reader.read_line(&mut line)?;
            asked.push(line.clone());
            while line != "\r\n" {
                line.clear();
                reader.read_line(&mut line)?;
                if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse::<usize>().unwrap_or_default();
                }
            }
            reader.read_exact(&mut vec![0; length])?;
            std::thread::sleep(Duration::from_millis(wait)); // test-wait: a server slower than the other requests may take is what is tested
            write!(socket, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len())?;
        }
        Ok(asked)
    }

    #[test]
    fn a_refusal_is_told_from_an_answer_that_is_lost() -> Result<(), Box<dyn std::error::Error>> {
        let conflict = "Version mismatch: Provided 3, server had: 4 of Relation 8";
        let create = ("200 OK", "123", 0);
        let close = ("200 OK", "", 0);
        let editor = source()?;
        for (replies, uncertain, told) in [
            (vec![("401 Unauthorized", "Couldn't authenticate you", 0)], false, "Couldn't authenticate you."),
            (vec![("502 Bad Gateway", "<html>Bad</html>", 0)], false, "HTTP 502."),
            (vec![create, ("409 Conflict", conflict, 0), close], false, "server had: 4 of Relation 8. Refresh"),
            (
                vec![create, ("412 Precondition Failed", "Way 1 is still used\n by relation 2.", 0), close],
                false,
                "used by relation 2. Refresh",
            ),
            (vec![create, ("413 Payload Too Large", "", 0), close], false, "HTTP 413."),
            (vec![create, ("408 Request Timeout", "", 0), close], true, "Changeset 123"),
            (vec![create, ("500 Internal Server Error", "Oops", 0), close], true, "Oops. Check OSM"),
            (vec![create, ("200 OK", "<diffResult/>", 0), close], true, "Incomplete upload result."),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let base = format!("http://{}", listener.local_addr()?);
            let count = replies.len();
            let server = std::thread::Builder::new().spawn(move || answers(listener, replies))?;
            let client = ureq::Agent::config_builder()
                .proxy(None)
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(5)))
                .build()
                .into();
            let failure = plan()?.send(&editor, &client, &base, &Account("Bearer fake".into())).err().ok_or("accepted")?;
            assert!(failure.uncertain == uncertain && failure.why.contains(told), "{told}: {failure:?}");
            assert_eq!(server.join().map_err(|_| "mock failed")??.len(), count);
        }
        Ok(())
    }

    #[test]
    fn a_slow_upload_is_waited_for() -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let base = format!("http://{}", listener.local_addr()?);
        let replies = vec![("200 OK", "123", 0), ("200 OK", RESULT, 1500), ("200 OK", "", 0)];
        let server = std::thread::Builder::new().spawn(move || answers(listener, replies))?;
        let editor = source()?;
        // Other requests have a second.
        let client = ureq::Agent::config_builder().proxy(None).timeout_global(Some(Duration::from_secs(1))).build().into();
        let receipt = plan()?.send(&editor, &client, &base, &Account("Bearer fake".into())).map_err(|e| e.why)?;
        assert!(receipt.closed && receipt.changeset == 123);
        server.join().map_err(|_| "mock failed")??;
        Ok(())
    }

    /// What wasn't uploaded stays as it is, and is not copied; what was edited since isn't sent.
    #[test]
    fn an_upload_replaces_only_what_it_changed() -> Result<(), String> {
        let text = r#"<osm version="0.6"><node id="-1" lat="50" lon="4"/><node id="2" lat="51" lon="4" version="3"/>
            <node id="3" lat="52" lon="4" version="1"/><node id="-5" action="delete" lat="1" lon="1"/>
            <way id="7" version="2"><nd ref="-1"/><nd ref="3"/></way><way id="8" version="2"><nd ref="2"/><nd ref="3"/></way></osm>"#;
        let mut editor = Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)?;
        let plan = || Preview::new(&editor, "Testing", &GO);
        let result = r#"<diffResult><node old_id="-1" new_id="42" new_version="1"/></diffResult>"#;
        let receipt = plan()?.accept(&editor.document().snapshot, 5, true, result)?;
        let node = |id| ObjectId::Node(NodeId(id));
        let changed: Vec<_> = receipt.changed.iter().map(|(id, o)| (*id, o.is_some())).collect();
        assert_eq!(changed, [(node(-5), false), (node(-1), false), (node(42), true), (ObjectId::Way(7), true)]);
        let stale = plan()?;
        editor.apply([crate::edit::Edit::Tag(node(2), "name".into(), Some("Later".into()))])?;
        let client = super::super::client();
        let refused = stale.send(&editor, client, "http://127.0.0.1:1", &Account("Bearer fake".into())).err().ok_or("sent")?;
        assert!(!refused.uncertain && refused.why.contains("Preview the changeset again"), "{refused:?}");
        editor.undo();
        editor.uploaded(receipt.changed);
        let data = &editor.document().snapshot;
        assert_eq!(data.parents(node(42)).map(|p| p.parent).collect::<Vec<_>>(), [ObjectId::Way(7)]);
        assert_eq!(data.get(ObjectId::Way(7)).and_then(|o| o.metadata.version), Some(2));
        assert_eq!(data.objects().len(), 5);
        assert!(data.spatial_index_is_current());
        assert!(data.way_area(7).is_some_and(|a| a.north - a.south == 20_000_000), "{:?}", data.way_area(7));
        // One number for two new objects is no answer to go by.
        let two = text.replace(r#"<node id="2""#, r#"<node id="-3""#).replace(r#"ref="2""#, r#"ref="-3""#);
        let editor = Editor::new(xml::read(two.as_bytes()).map_err(|e| e.to_string())?)?;
        let result =
            r#"<diffResult><node old_id="-1" new_id="42" new_version="1"/><node old_id="-3" new_id="42" new_version="1"/></diffResult>"#;
        assert!(Preview::new(&editor, "Testing", &GO)?.accept(&editor.document().snapshot, 5, true, result).is_err());
        Ok(())
    }
}
