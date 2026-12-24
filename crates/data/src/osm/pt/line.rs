//! Route variants grouped by their route masters. See doc/LINE.md.
use super::pairing::{live, unique};
use super::*;

/// One live `type=route_master` relation and its members in member order.
#[derive(Debug)]
pub struct Line<'a> {
    pub master: i64,
    pub variants: Vec<Variant<'a>>,
}

#[derive(Debug)]
pub struct Variant<'a> {
    pub source: Source<'a>,
    /// A route relation of this copy, or why the member is not one.
    pub route: Result<i64, RouteError>,
    pub issues: Vec<LineIssue>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LineIssue {
    /// The route is a member of this master more than once.
    Repeated,
    /// The route also belongs to another route master.
    SharedRoute,
    /// `route` differs from the master's `route_master`.
    ModeDiffers,
    /// `ref` differs from the master's.
    RefDiffers,
}

#[derive(Debug, Default)]
pub struct Lines<'a> {
    pub lines: Vec<Line<'a>>,
    /// Live route relations that no live route master of the copy lists, in ID order.
    pub unassigned: Vec<i64>,
}

fn is_type(data: &Snapshot, id: i64, kind: &str) -> bool {
    live(data, ObjectId::Relation(id)).and_then(|o| unique(o, "type")) == Some(kind)
}

/// The live route masters listing `route`, each once.
pub fn masters(data: &Snapshot, route: i64) -> Vec<i64> {
    let mut found: Vec<i64> = data
        .parents(ObjectId::Relation(route))
        .filter_map(|p| match p.parent {
            ObjectId::Relation(id) if is_type(data, id, "route_master") => Some(id),
            _ => None,
        })
        .collect();
    found.dedup();
    found
}

/// Reads one route master; `None` when the relation is not a live one.
pub fn line(data: &Snapshot, master: i64) -> Option<Line<'_>> {
    if !is_type(data, master, "route_master") {
        return None;
    }
    let parent = ObjectId::Relation(master);
    let object = data.get(parent)?;
    let Element::Relation { members, .. } = &object.element else { return None };
    let differs = |route: &super::super::model::Object, key: &str, own: &str| match (unique(object, key), unique(route, own)) {
        (Some(a), Some(b)) => a != b,
        // One side without the tag is incomplete, not contradictory.
        _ => false,
    };
    let mut seen = std::collections::BTreeSet::new();
    let variants = data
        .inspect(parent)
        .children
        .into_iter()
        .filter_map(|child| {
            let member = members.get(child.position)?;
            let source = Source { occurrence: Occurrence { parent, position: child.position }, member, state: child.state };
            let mut issues = Vec::new();
            let route = match (child.target, data.get(child.target)) {
                (ObjectId::Relation(_), None) => Err(RouteError::Missing),
                (_, _) if child.state == State::Deleted => Err(RouteError::Deleted),
                (ObjectId::Relation(id), Some(o)) if is_type(data, id, "route") => {
                    if !seen.insert(id) {
                        issues.push(LineIssue::Repeated);
                    }
                    if masters(data, id).len() > 1 {
                        issues.push(LineIssue::SharedRoute);
                    }
                    if differs(o, "route_master", "route") {
                        issues.push(LineIssue::ModeDiffers);
                    }
                    if differs(o, "ref", "ref") {
                        issues.push(LineIssue::RefDiffers);
                    }
                    Ok(id)
                }
                _ => Err(RouteError::NotRoute),
            };
            Some(Variant { source, route, issues })
        })
        .collect();
    Some(Line { master, variants })
}

/// Every line of the copy, and the routes left without one. `go` is asked between objects, and
/// `None` is the answer when it says stop.
pub fn lines<'a>(data: &'a Snapshot, go: &dyn Fn() -> bool) -> Option<Lines<'a>> {
    let mut found = Lines::default();
    for object in data.objects() {
        if !go() {
            return None;
        }
        let ObjectId::Relation(id) = object.id() else { continue };
        if let Some(line) = line(data, id) {
            found.lines.push(line);
        } else if is_type(data, id, "route") && masters(data, id).is_empty() {
            found.unassigned.push(id);
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::super::super::xml;
    use super::*;

    fn doc() -> Result<xml::Document, String> {
        let route = |id: i64, mode: &str, number: &str| {
            format!("<relation id='{id}'><tag k='type' v='route'/><tag k='route' v='{mode}'/><tag k='ref' v='{number}'/></relation>")
        };
        let master = |id: i64, members: &[i64]| {
            let members: String = members.iter().map(|m| format!("<member type='relation' ref='{m}' role=''/>")).collect();
            format!(
                "<relation id='{id}'>{members}<tag k='type' v='route_master'/><tag k='route_master' v='bus'/><tag k='ref' v='12'/></relation>"
            )
        };
        let text = [
            "<osm version='0.6'>".to_owned(),
            route(1, "bus", "12"),
            route(2, "tram", "13"),
            // The same number and mode as the line, in no master.
            route(3, "bus", "12"),
            master(10, &[1, 2, 1, 77]),
            master(11, &[1]),
            master(12, &[11]),
            "</osm>".to_owned(),
        ]
        .concat();
        xml::read(text.as_bytes()).map_err(|e| e.to_string())
    }

    #[test]
    fn only_membership_groups_routes() -> Result<(), String> {
        let doc = doc()?;
        let all = lines(&doc.snapshot, &|| true).ok_or("stopped")?;
        assert_eq!(all.lines.iter().map(|l| l.master).collect::<Vec<_>>(), [10, 11, 12]);
        assert_eq!(all.unassigned, [3]);
        assert!(lines(&doc.snapshot, &|| false).is_none());
        Ok(())
    }

    #[test]
    fn variants_keep_their_slots_and_say_what_disagrees() -> Result<(), String> {
        use LineIssue::*;
        let doc = doc()?;
        let line = line(&doc.snapshot, 10).ok_or("no line")?;
        let rows: Vec<_> = line.variants.iter().map(|v| (v.source.occurrence.position, v.route, v.issues.clone())).collect();
        assert_eq!(
            rows,
            [
                (0, Ok(1), vec![SharedRoute]),
                (1, Ok(2), vec![ModeDiffers, RefDiffers]),
                (2, Ok(1), vec![Repeated, SharedRoute]),
                (3, Err(RouteError::Missing), vec![]),
            ]
        );
        assert_eq!(masters(&doc.snapshot, 1), [10, 11]);
        // A route master is not a variant of another, and a route is not a line.
        let nested = super::line(&doc.snapshot, 12).ok_or("no line")?;
        assert_eq!(nested.variants[0].route, Err(RouteError::NotRoute));
        assert!(super::line(&doc.snapshot, 1).is_none());
        Ok(())
    }
}
