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
mod access;
mod bundle;
mod leg;
mod line;
mod near;
mod path;
mod placement;
mod trip;
pub use access::{Directions, Mode, Passage, Refusal, passage};
pub use bundle::{Break, BundleSegment, Direction, Network, Placement, Step, bundles};
pub use leg::{Edge, Legs, Unresolved, legs};
pub use line::{Line, LineIssue, Lines, Variant, line, lines, masters};
pub use near::{Spot, along, metres};
pub use path::{Hop, Limits, NoPath, Path, path};
pub use placement::{Place, Placed, Why, places, places_within, roads_near};
pub use trip::{Shape, Trip, trip};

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
    /// Tracing the route's ways, or placing its stops on them, would take more memory than is left for it.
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
    use super::super::xml;
    use super::*;

    fn document(body: &str) -> Result<xml::Document, String> {
        xml::read(format!("<osm version='0.6'>{body}</osm>").as_bytes()).map_err(|e| e.to_string())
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
