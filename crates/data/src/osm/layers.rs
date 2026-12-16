//! Detached map and table views for Add Data and Identify. The source XML stays untouched.
use super::inspect::State;
use super::model::{Action, Element, ObjectId, Snapshot};
use super::xml;
use crate::loss::{LossCode, Note};
use crate::{DataError, Dataset, Field, FieldType, GeometryType, ReadReport, Result, Value};

fn label(id: ObjectId) -> String {
    match id {
        ObjectId::Node(id) => format!("node {}", id.0),
        ObjectId::Way(id) => format!("way {id}"),
        ObjectId::Relation(id) => format!("relation {id}"),
    }
}

fn state(s: State) -> &'static str {
    match s {
        State::Present => "present",
        State::Missing => "missing",
        State::Deleted => "deleted",
        State::NoPosition => "no coordinates",
        State::InvalidPosition => "invalid coordinates",
    }
}

fn reference(id: ObjectId, position: usize, role: Option<&str>) -> String {
    let mut line = format!("#{} {}", position + 1, label(id));
    if let Some(role) = role {
        line.push_str(&format!(" role={role:?}"));
    }
    line
}

fn parents(data: &Snapshot, id: ObjectId) -> Value {
    lines(data.parents(id).map(|p| {
        let role = match data.get(p.parent).map(|o| &o.element) {
            Some(Element::Relation { members, .. }) => members.get(p.position).and_then(|m| m.role.as_deref()),
            _ => None,
        };
        reference(p.parent, p.position, role)
    }))
}

fn lines(values: impl Iterator<Item = String>) -> Value {
    let mut text = String::new();
    for line in values {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    if text.is_empty() { Value::Null } else { Value::Text(text) }
}

pub(crate) fn read(stem: &str, bytes: &[u8]) -> Result<Vec<(Dataset, ReadReport)>> {
    // Lenient: these are inspection copies, never written back, so a file JOSM or Overpass wrote
    // opens with what it loses counted below.
    let (doc, lenient) = xml::read_lenient(bytes)?;
    let data = &doc.snapshot;
    let layer = |name: &str, kind| {
        let fields = ["name", "osm_object", "status", "tags", "parents", "members", "action", "version"]
            .into_iter()
            .map(|k| Field::new(k, FieldType::Text))
            .collect();
        Dataset::new(format!("{stem} {name}"), kind, fields)
    };
    let mut nodes = layer("nodes", GeometryType::Point);
    let mut ways = layer("ways", GeometryType::Polyline);
    let mut relations = layer("relations", GeometryType::None);
    let mut incomplete = 0usize;
    // Node and way rows kept without any geometry, by layer ([`ReadReport::skipped`]).
    let (mut pointless, mut traceless) = (0usize, 0usize);
    for object in data.objects() {
        let id = object.id();
        let view = data.inspect(id);
        let mut status = state(view.state);
        let target = match id {
            ObjectId::Node(_) => &mut nodes,
            ObjectId::Way(_) => &mut ways,
            ObjectId::Relation(_) => &mut relations,
        };
        if view.state != State::Deleted
            && !matches!(id, ObjectId::Relation(_))
            && (view.geometry.is_none() || view.children.iter().any(|c| c.state != State::Present))
        {
            incomplete += 1;
            if view.geometry.is_none() {
                match id {
                    ObjectId::Node(_) => pointless += 1,
                    _ => traceless += 1,
                }
            }
            if view.state == State::Present {
                status = if view.geometry.is_some() { "partial trace" } else { "no trace" };
            }
        }
        let title = object.tags.iter().find(|(k, _)| k == "name").map(|(_, v)| v.clone()).unwrap_or_else(|| label(id));
        let tags = lines(object.tags.iter().map(|(k, v)| format!("{k}={v:?}")));
        let members = lines(view.children.iter().map(|c| {
            let mut line = reference(c.target, c.position, c.role);
            if c.state != State::Present {
                line.push_str(&format!(" ({})", state(c.state)));
            }
            line
        }));
        let action = match object.metadata.action {
            Some(Action::Create) => "create",
            Some(Action::Delete) => "delete",
            Some(Action::Modify) => "modify",
            None => "unchanged",
        };
        target.push_next(
            view.geometry,
            vec![
                Value::Text(title),
                Value::Text(label(id)),
                Value::Text(status.into()),
                tags,
                parents(data, id),
                members,
                Value::Text(action.into()),
                object.metadata.version.map(|n| Value::Text(n.to_string())).unwrap_or_default(),
            ],
        );
    }
    let mut layers: Vec<_> = [(nodes, pointless), (ways, traceless), (relations, 0)]
        .into_iter()
        .filter(|(d, _)| !d.features.is_empty())
        .map(|(d, skipped)| (d, ReadReport { skipped, ..Default::default() }))
        .collect();
    let Some((_, report)) = layers.first_mut() else {
        return Err(DataError::Format(format!("{stem}: no OSM objects")));
    };
    report.messages.push(Note::plain(format!(
        "{stem}: OSM inspection copies. GIS edits do not update the OSM file. Relations are tables. Closed ways are lines."
    )));
    if lenient.rounded > 0 {
        report.messages.push(Note::loss(
            LossCode::ChangedRounded,
            format!("{stem}: {} OSM node coordinates rounded to seven decimal places, the precision OSM stores.", lenient.rounded),
        ));
    }
    if lenient.elements + lenient.attributes + lenient.text > 0 {
        report.messages.push(Note::loss(
            LossCode::DroppedElement,
            format!(
                "{stem}: {} XML elements, {} attributes and {} texts that are not OSM objects, tags or members were left out, \
                 such as an Overpass note or a JOSM changeset.",
                lenient.elements, lenient.attributes, lenient.text
            ),
        ));
    }
    if incomplete > 0 {
        report.messages.push(Note::loss(
            LossCode::DroppedGeometry,
            format!("{stem}: {incomplete} OSM nodes or ways with missing or partial geometry. Inspect the status and members fields."),
        ));
    }
    Ok(layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn add_data_preserves_occurrences_and_gaps() -> Result<()> {
        let layers = crate::io::read_layers("route.osm", include_bytes!("partial.osm"))?;
        assert_eq!(layers.len(), 3);
        let nodes = &layers[0].dataset;
        assert_eq!(nodes.features.len(), 2);
        assert!(nodes.features.geometry(0).is_some());
        assert!(nodes.features.geometry(1).is_none());
        let ways = &layers[1].dataset;
        assert!(ways.features.geometry(0).is_none());
        assert_eq!(ways.value(0, 4), &Value::Text("#1 relation 7 role=\"\"\n#3 relation 7".into()));
        let table = &layers[2].dataset;
        assert_eq!(table.geometry_type, GeometryType::None);
        assert_eq!(table.value(0, 1), &Value::Text("relation 7".into()));
        assert!(layers[0].report.messages.texts().any(|s| s.contains("partial geometry")));
        // The deleted node and the relation table aren't counted: only the way without a trace.
        assert_eq!(layers.iter().map(|l| l.report.skipped).collect::<Vec<_>>(), [0, 1, 0]);
        Ok(())
    }

    #[test]
    fn josm_and_overpass_extras_are_said_not_refused() -> Result<()> {
        let layers = crate::io::read_layers(
            "export.osm",
            br#"<osm version="0.6" generator="Overpass API"><note>From OSM.</note><meta osm_base="2026"/>
            <node id="1" lat="50.84780123456" lon="4.35030987654"/></osm>"#,
        )?;
        let notes = &layers[0].report.messages;
        let said = |code| notes.iter().filter(|n| n.loss == Some(code)).map(|n| n.text.clone()).collect::<Vec<_>>();
        assert_eq!(
            said(LossCode::ChangedRounded),
            ["export: 2 OSM node coordinates rounded to seven decimal places, the precision OSM stores."]
        );
        assert_eq!(said(LossCode::DroppedElement).len(), 1);
        assert!(said(LossCode::DroppedElement)[0].starts_with("export: 2 XML elements, 0 attributes and 0 texts"));
        assert!(layers[0].dataset.features.geometry(0).is_some());
        Ok(())
    }

    #[test]
    fn complete_extract_has_no_geometry_warning() -> Result<()> {
        let layers = crate::io::read_layers("walk.OSM", include_bytes!("walk.osm"))?;
        assert_eq!(layers.len(), 3);
        assert!(layers[1].dataset.features.geometry(0).is_some());
        assert_eq!(layers[0].report.messages.texts().count(), 1);
        assert!(layers.iter().all(|l| l.report.skipped == 0));
        assert!(crate::io::read_layers("empty.osm", br#"<osm version="0.6"/>"#).is_err());
        Ok(())
    }
}
