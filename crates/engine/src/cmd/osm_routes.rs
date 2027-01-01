//! `osm.checkRoutes`: checks the public transport routes in an OSM file by PT Assistant's numbers,
//! as the OSM editor does with its copy (doc/PTCHECKS.md), for a script or the command line. It reads
//! the file and changes nothing: no layer, no Undo step, and never the file.
//!
//! The work grows with the file, so the app does it on a thread with progress and Cancel
//! ([`prepare`]); a script or the command line does it where the command runs.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use rustgis_data::loss::{LossCode, Note};
use rustgis_data::osm::model::{Element, Member, ObjectId, Snapshot};
use rustgis_data::osm::xml;
use rustgis_data::progress;
use rustgis_transit::check::{self, Finding, LeftOut, Level, Options};
use serde_json::{Value, json};

use super::ps;
use crate::{CmdResult, CommandSpec as C, Session};

/// The key the answer prepared on a thread is taken by.
const KEY: &str = "osm.checkRoutes";
/// The most findings listed, and how many are without `limit`.
const MOST_LISTED: u64 = 1_000_000;
const LISTED: u64 = 1000;

pub(super) fn command() -> C {
    C::new("osm.checkRoutes", "Check Public Transport Routes", "OSM › Check", run)
        .scoped_read(crate::ScopedRead::Native)
        .read_ahead("Check Public Transport Routes", true, prepare)
        .roles(&[])
        .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .view()
        .params(
            r#"{"path": "an OpenStreetMap XML file (.osm), as JOSM saves it, with the routes and all their members", "routes"?: [relation ids] (none: every route in the file), "ends"?: bool (true: checks 6 and 7, whether a route starts and ends at a stop position at the end of a way), "stopAreas"?: bool (false: checks 14 to 17, stop areas and the stops in none; not with routes), "leisure"?: bool (false: check 30, gaps in bicycle, foot and horse routes), "limit"?: 0 to 1000000 (the most findings listed; 1000)} → {"checked": number of routes, "counts": {"check number": findings}, "findings": [{"check": PT Assistant's number, "level": "error"|"warning"|"other", "route": relation id, or "object": {"type", "id"} of a stop area or stop, "name"?, "message", "detail"?, "members": [{"position": place in the member list from 1, "type", "id", "name"?}], "fix"?: what the OSM editor can do about it, "choices"?: how many corrections it has to choose from}], "truncated": bool (the list was cut at limit; counts has all), "incomplete": [routes left out as not all of them is in the file], "otherVersion": [routes left out without public_transport:version=2], "onDemand": [routes left out as they are bus=on_demand], "notSupported": [routes left out as there are no checks for a ferry, funicular, aerialway or minibus], "tooLarge": [routes left out as they pass their stops more than 16384 times], "notCompared": [routes that couldn't be read when looking for a way to close a gap in another], "leisureChecked", "stopAreasChecked": numbers, "incompleteStopAreas": [ids]}; the file is never changed"#,
        )
}

struct Job {
    path: PathBuf,
    routes: Option<BTreeSet<i64>>,
    options: Options,
    limit: usize,
}

struct Checked {
    answer: Result<Value, String>,
    said: Vec<Note>,
}

impl Job {
    fn of(p: &Value) -> Result<Self, String> {
        let path = ps(p, "path").filter(|path| !path.trim().is_empty()).ok_or("path is required (an .osm file)")?;
        let routes = match p.get("routes") {
            None | Some(Value::Null) => None,
            Some(Value::Array(ids)) if !ids.is_empty() => {
                let ids: Option<BTreeSet<i64>> = ids.iter().map(Value::as_i64).collect();
                Some(ids.ok_or("routes is a list of relation ids, such as [13508]")?)
            }
            Some(_) => return Err("routes is a list of relation ids, such as [13508]".into()),
        };
        let choice = |key: &str, unless: bool| match p.get(key) {
            None | Some(Value::Null) => Ok(unless),
            Some(Value::Bool(on)) => Ok(*on),
            Some(_) => Err(format!("{key} must be true or false")),
        };
        let usual = Options::default();
        let options = Options {
            ends: choice("ends", usual.ends)?,
            stop_areas: choice("stopAreas", usual.stop_areas)?,
            leisure: choice("leisure", usual.leisure)?,
        };
        if options.stop_areas && routes.is_some() {
            return Err("stopAreas looks at the whole file: leave out routes".into());
        }
        let limit = match p.get("limit") {
            None | Some(Value::Null) => LISTED,
            Some(v) => {
                v.as_u64().filter(|n| *n <= MOST_LISTED).ok_or_else(|| format!("limit must be a whole number from 0 to {MOST_LISTED}"))?
            }
        };
        Ok(Self { path: path.into(), routes, options, limit: limit as usize })
    }
}

/// A file that stops when its run is cancelled, and counts its bytes.
struct Counted<R>(R);

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.0.read(buf)?;
        progress::step(n).map_err(std::io::Error::other)?;
        Ok(n)
    }
}

/// Why a file that isn't OSM XML can't be read, by its name.
fn other_kind(path: &Path) -> Option<&'static str> {
    let is = |kind: &str| path.extension().is_some_and(|e| e.eq_ignore_ascii_case(kind));
    if is("pbf") {
        return Some("it is OSM PBF: convert it to OSM XML first, for example with osmium cat -o routes.osm routes.osm.pbf");
    }
    (is("gz") || is("bz2") || is("zip")).then_some("it is compressed: unpack it to an .osm file first")
}

fn load(path: &Path) -> Result<(Snapshot, xml::Lenient), String> {
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    if let Some(why) = other_kind(path) {
        return Err(at(&why));
    }
    // Before looking at it, so that a file out of reach isn't told apart from one that isn't there.
    rustgis_data::open_guard::check(path).map_err(|e| at(&e))?;
    if !path.is_file() {
        return Err(at(&"not a file (an .osm file is needed)"));
    }
    let file = rustgis_data::provenance::open(path).map_err(|e| at(&e))?;
    progress::begin(file.metadata().map_or(0, |m| m.len() as usize));
    let read = xml::read_objects_from(BufReader::with_capacity(1 << 16, Counted(file)), &AtomicBool::new(false));
    progress::check().map_err(|e| e.to_string())?;
    read.map_err(|e| at(&e))
}

fn name(data: &Snapshot, id: ObjectId) -> Option<&str> {
    let tags = &data.get(id)?.tags;
    ["name", "ref"].iter().find_map(|key| tags.iter().find(|(k, v)| k == key && !v.is_empty()).map(|(_, v)| v.as_str()))
}

fn told(data: &Snapshot, finding: &Finding) -> Value {
    let route = finding.about;
    let members: &[Member] = match data.get(route).map(|o| &o.element) {
        Some(Element::Relation { members, .. }) => members,
        _ => &[],
    };
    let member = |slot: &usize| {
        let (kind, id) = xml::identity(members.get(*slot)?.target);
        let mut told = json!({"position": slot + 1, "type": kind, "id": id});
        if let (Some(name), Some(told)) = (members.get(*slot).and_then(|m| name(data, m.target)), told.as_object_mut()) {
            told.insert("name".into(), name.into());
        }
        Some(told)
    };
    let mut told = json!({
        "check": finding.test,
        "level": match finding.level {
            Level::Error => "error",
            Level::Warning => "warning",
            Level::Other => "other",
        },
        "message": finding.text,
        "members": finding.slots.iter().filter_map(member).collect::<Vec<_>>(),
    });
    if let Some(told) = told.as_object_mut() {
        let (kind, id) = xml::identity(route);
        let is_route = kind == "relation" && data.get(route).is_some_and(|o| o.tags.iter().any(|(k, v)| k == "type" && v == "route"));
        let more = [
            ("route", is_route.then(|| id.into())),
            ("object", (!is_route).then(|| json!({"type": kind, "id": id}))),
            ("name", name(data, route).map(Value::from)),
            ("detail", (!finding.detail.is_empty()).then(|| finding.detail.as_str().into())),
            ("fix", finding.fix.as_ref().map(|fix| fix.what.into())),
            ("choices", (!finding.choices.is_empty()).then(|| finding.choices.len().into())),
        ];
        told.extend(more.into_iter().filter_map(|(key, value)| Some((key.to_owned(), value?))));
    }
    told
}

/// The first few of a list, for a notice.
fn few(ids: &[i64]) -> String {
    let shown = ids.iter().take(5).map(i64::to_string).collect::<Vec<_>>().join(", ");
    if ids.len() > 5 { format!("{shown} …") } else { shown }
}

fn work(job: &Job) -> Result<(Value, Vec<Note>), String> {
    let (data, lenient) = load(&job.path)?;
    let data = &data;
    let is_route = |id: i64| data.get(ObjectId::Relation(id)).is_some_and(|o| o.tags.iter().any(|(k, v)| k == "type" && v == "route"));
    if let Some(ids) = &job.routes {
        let missing: Vec<i64> = ids.iter().copied().filter(|id| !is_route(*id)).collect();
        if !missing.is_empty() {
            return Err(format!("{}: no route relation {} in this file", job.path.display(), few(&missing)));
        }
    }
    let routes = |o: &rustgis_data::osm::model::Object| matches!(o.element, Element::Relation { id, .. } if is_route(id));
    let extra = |o: &rustgis_data::osm::model::Object| job.options.stop_areas && rustgis_transit::extra::of_stop_areas(o);
    progress::begin(job.routes.as_ref().map_or_else(|| data.objects().filter(|o| routes(o) || extra(o)).count(), BTreeSet::len));
    let report = check::check_with(data, job.routes.as_ref(), job.options, &|| progress::step(1).is_ok(), &|| progress::check().is_ok())
        .ok_or("cancelled")?;
    let mut counts: BTreeMap<u8, usize> = BTreeMap::new();
    for finding in &report.findings {
        *counts.entry(finding.test).or_default() += 1;
    }
    let counts: serde_json::Map<String, Value> = counts.into_iter().map(|(test, n)| (test.to_string(), n.into())).collect();
    let mut said = vec![];
    if lenient.rounded > 0 {
        said.push(Note::loss(
            LossCode::ChangedRounded,
            format!("{} coordinate(s) were rounded to seven decimals to check the routes", lenient.rounded),
        ));
    }
    if lenient.elements + lenient.attributes + lenient.text > 0 {
        let left = format!(
            "{} XML elements, {} attributes and {} texts that are not OSM objects, tags or members were left out, such as an Overpass note",
            lenient.elements, lenient.attributes, lenient.text
        );
        said.push(Note::loss(LossCode::DroppedElement, left));
    }
    for (why, left) in &report.left_out {
        let why = match why {
            LeftOut::Incomplete => "not all of their members are in the file (download them in JOSM, or ask for relation/…/full)".into(),
            LeftOut::OtherVersion => "they don't have public_transport:version=2".into(),
            LeftOut::OnDemand => "they run on demand (bus=on_demand) and have no fixed way".into(),
            LeftOut::Unsupported => format!("there are no checks for their kind ({})", check::UNSUPPORTED.join(", ")),
            LeftOut::TooLarge => "they have their stops and ways too many times".into(),
        };
        said.push(Note::loss(LossCode::DroppedFeature, format!("{} route(s) were not checked, as {why}: {}", left.len(), few(left))));
    }
    let unread = report.unread();
    if !unread.is_empty() {
        let (n, few) = (unread.len(), few(&unread));
        said.push(Note::loss(
            LossCode::DroppedFeature,
            format!("{n} route(s) could not be read when looking for a way to close a gap in another route: {few}"),
        ));
    }
    if !report.incomplete_areas.is_empty() {
        let (n, few) = (report.incomplete_areas.len(), few(&report.incomplete_areas));
        said.push(Note::loss(
            LossCode::DroppedFeature,
            format!("{n} stop area(s) were not checked, as not all of their members are in the file: {few}"),
        ));
    }
    let looked_at = report.checked + report.leisure + report.left_out.values().map(Vec::len).sum::<usize>();
    let others = job.routes.as_ref().map_or(0, BTreeSet::len).saturating_sub(looked_at);
    if others > 0 {
        said.push(Note::plain(format!("{others} of the routes asked for are not public transport routes: only check 31 looks at them")));
    }
    let truncated = report.findings.len() > job.limit;
    if truncated {
        said.push(Note::loss(LossCode::ChangedCut, format!("{} of {} findings are listed (limit)", job.limit, report.findings.len())));
    }
    let answer = json!({
        "checked": report.checked,
        "counts": counts,
        "findings": report.findings.iter().take(job.limit).map(|f| told(data, f)).collect::<Vec<_>>(),
        "truncated": truncated,
        "incomplete": report.without(LeftOut::Incomplete),
        "otherVersion": report.without(LeftOut::OtherVersion),
        "onDemand": report.without(LeftOut::OnDemand),
        "notSupported": report.without(LeftOut::Unsupported),
        "tooLarge": report.without(LeftOut::TooLarge),
        "notCompared": unread,
        "leisureChecked": report.leisure,
        "stopAreasChecked": report.areas,
        "incompleteStopAreas": report.incomplete_areas,
    });
    Ok((answer, said))
}

fn made(job: &Job) -> Checked {
    match work(job) {
        Ok((answer, said)) => Checked { answer: Ok(answer), said },
        Err(why) => Checked { answer: Err(why), said: vec![] },
    }
}

fn prepare(_: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let job = Job::of(p)?;
    let work = super::reads::ahead("Check Public Transport Routes", KEY.into(), move || made(&job));
    Ok(super::reads::Preparation { work: Some(work), ..Default::default() })
}

fn run(s: &mut Session, p: &Value) -> CmdResult {
    let done = match super::reads::take::<Checked>(s, KEY) {
        Some(done) => done,
        // A script or the command line checks here.
        None => made(&Job::of(p)?),
    };
    for note in done.said {
        s.say_warning(note);
    }
    done.answer
}
