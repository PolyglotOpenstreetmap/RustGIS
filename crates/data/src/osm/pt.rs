//! Route-local public transport observations. See doc/PTSTOP.md.
//! All references borrow one snapshot. Re-derive after editing the route.
use super::{
    inspect::State,
    model::{Element, Member, ObjectId, Snapshot},
    topology::Occurrence,
};
use std::collections::BTreeMap;
mod pairing;
pub use pairing::Pairing;
mod bundle;
mod leg;
pub use bundle::{Break, BundleSegment, Direction, Network, Placement, Step, bundles};
pub use leg::{Edge, Legs, Unresolved, legs};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Both,
    EntryOnly,
    ExitOnly,
    Mixed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Stop,
    Platform,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Issue {
    DuplicateTag,
    ConflictingTag,
    NonNodeStop,
    UnsupportedRole,
    SameTarget,
    AccessMismatch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Source<'a> {
    pub occurrence: Occurrence,
    pub member: &'a Member,
    pub state: State,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Evidence<'a> {
    Stop(Source<'a>),
    Platform(Source<'a>),
    Pair { stop: Source<'a>, platform: Source<'a> },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PtStop<'a> {
    pub evidence: Evidence<'a>,
    pub access: Access,
    pub pairing: Option<Pairing>,
    pub inferred_from_tag: bool,
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct RouteStops<'a> {
    pub visits: Vec<PtStop<'a>>,
    pub other: Vec<Source<'a>>,
    pub issues: Vec<(Occurrence, Issue)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteError {
    Missing,
    Deleted,
    NotRoute,
    DuplicateType,
    /// Tracing the route's ways would take more memory than is left for it.
    TooLarge,
}

fn role(text: &str) -> Option<(Kind, Access)> {
    let (base, access) = if let Some(s) = text.strip_suffix("_entry_only") {
        (s, Access::EntryOnly)
    } else if let Some(s) = text.strip_suffix("_exit_only") {
        (s, Access::ExitOnly)
    } else {
        (text, Access::Both)
    };
    Some((
        match base {
            "stop" => Kind::Stop,
            "platform" => Kind::Platform,
            _ => return None,
        },
        access,
    ))
}

fn tag(tags: &[(String, String)]) -> Result<Option<&str>, Issue> {
    let mut values = tags.iter().filter(|(k, _)| k == "public_transport").map(|(_, v)| v.as_str());
    let first = values.next();
    if values.next().is_some() { Err(Issue::DuplicateTag) } else { Ok(first) }
}

/// Interpret direct members only, preserving every occurrence even if a target is missing.
pub fn route_stops(data: &Snapshot, relation: i64) -> Result<RouteStops<'_>, RouteError> {
    let parent = ObjectId::Relation(relation);
    let view = data.inspect(parent);
    let object = view.object.ok_or(RouteError::Missing)?;
    if view.state == State::Deleted {
        return Err(RouteError::Deleted);
    }
    let mut types = object.tags.iter().filter(|(k, _)| k == "type");
    let ty = types.next();
    if types.next().is_some() {
        return Err(RouteError::DuplicateType);
    }
    if ty.is_none_or(|(_, v)| v != "route") {
        return Err(RouteError::NotRoute);
    }
    let Element::Relation { members, .. } = &object.element else { return Err(RouteError::NotRoute) };
    let mut result = RouteStops::default();
    let mut tags = BTreeMap::new();
    let mut previous: Option<(Source<'_>, Kind)> = None;
    for child in view.children {
        let occurrence = Occurrence { parent, position: child.position };
        let source = Source { occurrence, member: &members[child.position], state: child.state };
        let last = previous.take();
        let text = child.role.unwrap_or_default();
        let explicit = role(text);
        let value = *tags.entry(child.target).or_insert_with(|| {
            if child.state == State::Deleted {
                return Ok(None);
            }
            data.get(child.target).map_or(Ok(None), |o| tag(&o.tags))
        });
        let before = result.issues.len();
        if let Err(issue) = value {
            result.issues.push((occurrence, issue));
        }
        let pt = value.ok().flatten();
        let tagged = match pt {
            Some("stop_position") => Some(Kind::Stop),
            Some("platform") => Some(Kind::Platform),
            _ => None,
        };
        let (kind, access) = if let Some((kind, access)) = explicit {
            if pt.is_some() && tagged != Some(kind) {
                result.issues.push((occurrence, Issue::ConflictingTag));
            }
            (tagged.unwrap_or(kind), access)
        } else if let Some(kind) = tagged.filter(|_| text.is_empty()) {
            (kind, Access::Both)
        } else {
            if tagged.is_some() || text.starts_with("stop_") || text.starts_with("platform_") {
                result.issues.push((occurrence, Issue::UnsupportedRole));
            }
            result.other.push(source);
            continue;
        };
        if kind == Kind::Stop && !matches!(child.target, ObjectId::Node(_)) {
            result.issues.push((occurrence, Issue::NonNodeStop));
        }
        let eligible = child.state != State::Deleted && before == result.issues.len();
        if eligible
            && let Some((prior, prior_kind)) = last
            && prior_kind != kind
        {
            let (stop, platform) = if kind == Kind::Stop { (source, prior) } else { (prior, source) };
            if stop.member.target == platform.member.target {
                result.issues.push((occurrence, Issue::SameTarget));
            } else if let Some(reason) = pairing::reason(data, stop, platform)
                && let Some(visit) = result.visits.last_mut()
            {
                if visit.access != access {
                    result.issues.push((occurrence, Issue::AccessMismatch));
                    visit.access = Access::Mixed;
                }
                visit.pairing = Some(reason);
                visit.inferred_from_tag |= explicit.is_none();
                visit.evidence = Evidence::Pair { stop, platform };
                continue;
            }
        }
        if eligible {
            previous = Some((source, kind));
        }
        result.visits.push(PtStop {
            evidence: match kind {
                Kind::Stop => Evidence::Stop(source),
                Kind::Platform => Evidence::Platform(source),
            },
            access,
            pairing: None,
            inferred_from_tag: explicit.is_none(),
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::{
        edit::{Edit, Editor},
        model::NodeId,
        xml,
    };
    use super::*;

    fn document(body: &str) -> Result<xml::Document, String> {
        xml::read(format!("<osm version='0.6'>{body}</osm>").as_bytes()).map_err(|e| e.to_string())
    }

    #[test]
    fn loop_preserves_source_slots_across_edit_and_undo() -> Result<(), String> {
        let mut editor = Editor::new(document(
            r#"
        <node id="7" lat="50" lon="4"><tag k="public_transport" v="stop_position"/><tag k="name" v="Station"/></node>
        <way id="7"><nd ref="99"/><tag k="public_transport" v="platform"/><tag k="name" v="Station"/></way>
        <relation id="-3">
          <member type="node" ref="7" role="stop_entry_only"/>
          <member type="way" ref="7" role="platform_entry_only"/>
          <member type="node" ref="8" role="stop"/>
          <member type="way" ref="40" role=""/>
          <member type="node" ref="7" role="stop_exit_only"/>
          <member type="way" ref="7" role="platform_exit_only"/>
          <tag k="type" v="route"/><tag k="route" v="bus"/>
        </relation>"#,
        )?)?;
        let original = xml::write(editor.document()).map_err(|e| e.to_string())?;
        let check = |data: &Snapshot| -> Result<(), String> {
            let stops = route_stops(data, -3).map_err(|e| format!("{e:?}"))?;
            assert!(stops.issues.is_empty());
            assert_eq!(stops.visits.len(), 3);
            for (i, pos, access) in [(0, 0, Access::EntryOnly), (2, 4, Access::ExitOnly)] {
                let v = stops.visits[i];
                let Evidence::Pair { stop, platform } = v.evidence else { return Err("Expected pair".into()) };
                assert_eq!(v.access, access);
                assert_eq!(stop.member.target, ObjectId::Node(NodeId(7)));
                assert_eq!(platform.member.target, ObjectId::Way(7));
                assert_eq!(stop.occurrence, Occurrence { parent: ObjectId::Relation(-3), position: pos });
                assert_eq!(platform.occurrence.position, pos + 1);
            }
            assert!(matches!(stops.visits[1].evidence, Evidence::Stop(Source { state: State::Missing, .. })));
            assert_eq!(stops.other[0].occurrence.position, 3);
            assert_eq!(stops.other[0].member.role.as_deref(), Some(""));
            Ok(())
        };
        check(&editor.document().snapshot)?;
        editor.apply([Edit::Role { relation: -3, at: 5, role: Some("platform_entry_only".into()) }])?;
        let changed = route_stops(&editor.document().snapshot, -3).map_err(|e| format!("{e:?}"))?;
        assert_eq!(changed.visits.len(), 3);
        assert_eq!(changed.visits[2].access, Access::Mixed);
        assert_eq!(changed.issues, [(Occurrence { parent: ObjectId::Relation(-3), position: 5 }, Issue::AccessMismatch)]);
        assert!(editor.undo());
        check(&editor.document().snapshot)?;
        assert_eq!(xml::write(editor.document()).map_err(|e| e.to_string())?, original);
        Ok(())
    }

    #[test]
    fn incomplete_and_ambiguous_evidence_stays_separate() -> Result<(), String> {
        let doc = document(
            r#"
        <node id="1" lat="1" lon="1"/>
        <node id="2" lat="1" lon="1"><tag k="public_transport" v="platform"/></node>
        <node id="3" lat="1" lon="1" action="delete"/>
        <way id="4"><tag k="public_transport" v="platform"/><tag k="public_transport" v="stop_position"/></way>
        <relation id="5">
          <member type="node" ref="1" role="stop"/>
          <member type="node" ref="1" role="platform"/>
          <member type="node" ref="2"/>
          <member type="node" ref="2" role="stop"/>
          <member type="node" ref="3" role="platform"/>
          <member type="way" ref="4" role="stop"/>
          <member type="relation" ref="5" role="stop_weird"/>
          <member type="node" ref="1" role="stop"/>
          <member type="way" ref="6" role=""/>
          <member type="node" ref="2" role="platform"/>
          <tag k="type" v="route"/>
        </relation>"#,
        )?;
        let stops = route_stops(&doc.snapshot, 5).map_err(|e| format!("{e:?}"))?;
        assert_eq!(stops.visits.len(), 8);
        assert_eq!(stops.other.len(), 2);
        assert!(stops.visits[2].inferred_from_tag);
        assert!(matches!(stops.visits[2].evidence,Evidence::Platform(s) if s.member.role.is_none()));
        assert!(matches!(stops.visits[4].evidence, Evidence::Platform(Source { state: State::Deleted, .. })));
        assert_eq!(
            stops.issues.iter().map(|(o, i)| (o.position, *i)).collect::<Vec<_>>(),
            [
                (1, Issue::SameTarget),
                (3, Issue::ConflictingTag),
                (5, Issue::DuplicateTag),
                (5, Issue::NonNodeStop),
                (6, Issue::UnsupportedRole)
            ]
        );
        Ok(())
    }

    #[test]
    fn distinguish_unavailable_and_empty_routes() -> Result<(), String> {
        let doc = document(
            r#"
        <relation id="1" action="delete"/>
        <relation id="2"><tag k="type" v="route_master"/></relation>
        <relation id="3"><tag k="type" v="route"/><tag k="type" v="route"/></relation>
        <relation id="4"><tag k="type" v="route"/></relation>"#,
        )?;
        for (id, err) in [(0, RouteError::Missing), (1, RouteError::Deleted), (2, RouteError::NotRoute), (3, RouteError::DuplicateType)] {
            assert_eq!(route_stops(&doc.snapshot, id), Err(err));
        }
        assert_eq!(route_stops(&doc.snapshot, 4), Ok(RouteStops::default()));
        Ok(())
    }
}
