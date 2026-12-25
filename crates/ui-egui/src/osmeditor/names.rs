//! What an object is called: its own name before its kind, and its kind before its ID. The ID is
//! never far: beside the name where an edit depends on it, otherwise in the hint.
//!
//! The words are in logical order, for [`crate::i18n::fmt`]; [`line`] puts a plain row in display
//! order. A kind is translated, so only the UI thread may ask for one.
use super::*;
use rustgis_engine::data::osm::model::Object;
use rustgis_osm_editor::presets;

/// Keys that say what an object is, the most telling first.
const KINDS: &[&str] = &[
    "restriction",
    "route",
    "route_master",
    "highway",
    "railway",
    "aeroway",
    "aerialway",
    "waterway",
    "public_transport",
    "amenity",
    "shop",
    "office",
    "craft",
    "tourism",
    "historic",
    "leisure",
    "emergency",
    "healthcare",
    "man_made",
    "power",
    "barrier",
    "traffic_sign",
    "traffic_calming",
    "building",
    "building:part",
    "natural",
    "landuse",
    "place",
    "boundary",
    "entrance",
    "type",
];

fn tag<'a>(object: &'a Object, key: &str) -> Option<&'a str> {
    object.tags.iter().find(|(k, v)| k == key && !v.trim().is_empty()).map(|(_, v)| v.trim())
}

/// The object's name, number or address. A relation's number goes first: it tells lines apart.
pub(super) fn own_of(object: &Object) -> Option<String> {
    let text = match (tag(object, "name"), tag(object, "ref")) {
        (Some(name), Some(number)) if matches!(object.element, Element::Relation { .. }) && !name.contains(number) => {
            format!("{number} · {name}")
        }
        (Some(name), _) => name.to_owned(),
        (None, Some(number)) => number.to_owned(),
        (None, None) => match (tag(object, "addr:street").or_else(|| tag(object, "addr:place")), tag(object, "addr:housenumber")) {
            (Some(street), Some(number)) => format!("{street} {number}"),
            (None, Some(number)) => number.to_owned(),
            _ => return None,
        },
    };
    Some(text.chars().take(120).collect())
}

/// What the object is: a preset's name, or else the tag that says it.
fn kind_of(object: &Object) -> Option<String> {
    if let Some(preset) = presets::describing(object) {
        return Some(tl_raw!(preset.name).to_owned());
    }
    let (key, value) = KINDS.iter().find_map(|key| Some((key, tag(object, key)?)))?;
    Some(format!("{key}={value}").chars().take(60).collect())
}

/// The name, else the kind, else the ID.
pub(super) fn short_of(object: &Object) -> String {
    own_of(object).or_else(|| kind_of(object)).unwrap_or_else(|| label(object.id()))
}

pub(super) fn own(data: &Snapshot, id: ObjectId) -> Option<String> {
    data.get(id).and_then(own_of)
}

/// [`short_of`]; an object this copy doesn't hold has only its ID.
pub(super) fn short(data: &Snapshot, id: ObjectId) -> String {
    data.get(id).map_or_else(|| label(id), short_of)
}

/// The short name with the ID, for a question whose answer depends on which object it is.
pub(super) fn full(data: &Snapshot, id: ObjectId) -> String {
    let (name, id) = (short(data, id), label(id));
    if name == id { id } else { format!("{name} ({id})") }
}

/// What stands under or behind the short name: the kind, unless that is the name, and the ID.
pub(super) fn detail(data: &Snapshot, id: ObjectId) -> String {
    let kind = data.get(id).filter(|o| own_of(o).is_some()).and_then(kind_of).unwrap_or_default();
    line(&[&kind, &label(id)])
}

/// The parts that aren't empty in one row, in display order.
pub(super) fn line(parts: &[&str]) -> String {
    let text = parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" · ");
    crate::i18n::fmt("{text}", &[("text", &text)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_goes_before_a_kind_and_a_kind_before_an_id() -> Result<(), String> {
        let doc = xml::read(
            br#"<osm version="0.6"><node id="1" lat="50" lon="4"/><node id="2" lat="50" lon="4"><tag k="highway" v="bus_stop"/></node>
            <node id="3" lat="50" lon="4"><tag k="addr:street" v="Dorp"/><tag k="addr:housenumber" v="7"/></node>
            <node id="4" lat="50" lon="4"><tag k="source" v="survey"/><tag k="name" v=" "/></node>
            <way id="5"><nd ref="1"/><nd ref="2"/><tag k="highway" v="secondary"/><tag k="name" v="Haachtsebaan"/><tag k="ref" v="N21"/></way>
            <way id="6"><nd ref="1"/><nd ref="2"/><tag k="highway" v="motorway_link"/></way>
            <relation id="7"><tag k="type" v="route"/><tag k="route" v="bus"/><tag k="ref" v="284"/><tag k="name" v="Leuven"/></relation>
            <relation id="8"><tag k="type" v="restriction"/><tag k="restriction" v="no_left_turn"/></relation></osm>"#,
        )
        .map_err(|e| e.to_string())?;
        let data = &doc.snapshot;
        let node = |n| ObjectId::Node(NodeId(n));
        for (id, name, under) in [
            (node(1), "node 1", "node 1"),
            (node(2), "Bus stop", "node 2"),
            (node(3), "Dorp 7", "node 3"),
            (node(4), "node 4", "node 4"),
            (ObjectId::Way(5), "Haachtsebaan", "Secondary road · way 5"),
            (ObjectId::Way(6), "highway=motorway_link", "way 6"),
            (ObjectId::Relation(7), "284 · Leuven", "Bus route · relation 7"),
            (ObjectId::Relation(8), "restriction=no_left_turn", "relation 8"),
            (ObjectId::Way(99), "way 99", "way 99"),
        ] {
            assert_eq!((short(data, id).as_str(), detail(data, id).as_str()), (name, under));
        }
        assert_eq!((full(data, ObjectId::Way(5)), full(data, node(1))), ("Haachtsebaan (way 5)".into(), "node 1".into()));
        Ok(())
    }
}
