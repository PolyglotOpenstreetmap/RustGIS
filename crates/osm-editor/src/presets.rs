//! Tagging presets: which tags describe a common feature, and what applying one would do to an
//! object. The tags follow the conventions documented on the OpenStreetMap wiki.
use crate::edit::Edit;
use rustgis_data::osm::{
    closed_way_is_area,
    model::{Element, Object},
};

/// The shapes a preset describes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shape {
    Node,
    Line,
    Area,
    Relation,
}

#[derive(Debug)]
pub struct Preset {
    pub group: &'static str,
    pub name: &'static str,
    shapes: &'static [Shape],
    /// What makes the object this feature.
    pub tags: &'static [(&'static str, &'static str)],
    /// Keys worth filling in, in the order a form asks for them.
    pub fields: &'static [&'static str],
}

/// What applying a preset would do. Existing values are never replaced.
#[derive(Debug, Default, Eq, PartialEq)]
pub struct Plan {
    pub add: Vec<(&'static str, &'static str)>,
    /// Tags of the preset the object already has.
    pub present: Vec<&'static str>,
    /// Keys whose value differs, with the object's value.
    pub conflicts: Vec<(&'static str, String)>,
    /// Keys the object holds more than once.
    pub duplicates: Vec<&'static str>,
}

impl Plan {
    /// A conflict or a duplicate is the mapper's to settle first.
    pub fn ready(&self) -> bool {
        self.conflicts.is_empty() && self.duplicates.is_empty() && !self.add.is_empty()
    }
}

const fn preset(
    group: &'static str,
    name: &'static str,
    shapes: &'static [Shape],
    tags: &'static [(&'static str, &'static str)],
    fields: &'static [&'static str],
) -> Preset {
    Preset { group, name, shapes, tags, fields }
}

use Shape::{Area, Line, Node, Relation};
const PT: &str = "Public transport";
const ROADS: &str = "Roads and paths";
const PLACES: &str = "Buildings and places";
const STREET: &str = "Street furniture";
const NATURE: &str = "Nature and land use";
const ROAD: &[&str] = &["name", "ref", "surface", "maxspeed", "lanes", "oneway"];
const PATH: &[&str] = &["name", "surface", "width", "lit"];
const ROUTE: &[&str] = &["ref", "name", "from", "via", "to", "operator", "network", "colour"];
const LINE: &[&str] = &["ref", "name", "operator", "network", "colour"];
const STOP: &[&str] = &["name", "ref", "network", "operator"];
const PLATFORM: &[&str] = &["name", "ref", "shelter", "bench", "tactile_paving", "network", "operator"];
const SHOP: &[&str] = &["name", "opening_hours", "phone", "website", "wheelchair"];

/// Every preset, those of a group together.
pub const PRESETS: &[Preset] = &[
    preset(PT, "Bus stop", &[Node], &[("highway", "bus_stop"), ("public_transport", "platform"), ("bus", "yes")], PLATFORM),
    preset(PT, "Bus stop position", &[Node], &[("public_transport", "stop_position"), ("bus", "yes")], STOP),
    preset(PT, "Platform", &[Node, Line, Area], &[("public_transport", "platform")], PLATFORM),
    preset(PT, "Tram stop", &[Node], &[("railway", "tram_stop"), ("public_transport", "stop_position"), ("tram", "yes")], STOP),
    preset(PT, "Railway station", &[Node, Area], &[("railway", "station"), ("public_transport", "station")], STOP),
    preset(PT, "Stop area", &[Relation], &[("type", "public_transport"), ("public_transport", "stop_area")], STOP),
    preset(PT, "Bus route", &[Relation], &[("type", "route"), ("route", "bus"), ("public_transport:version", "2")], ROUTE),
    preset(PT, "Tram route", &[Relation], &[("type", "route"), ("route", "tram"), ("public_transport:version", "2")], ROUTE),
    preset(PT, "Train route", &[Relation], &[("type", "route"), ("route", "train"), ("public_transport:version", "2")], ROUTE),
    preset(PT, "Bus line", &[Relation], &[("type", "route_master"), ("route_master", "bus")], LINE),
    preset(PT, "Tram line", &[Relation], &[("type", "route_master"), ("route_master", "tram")], LINE),
    preset(ROADS, "Primary road", &[Line], &[("highway", "primary")], ROAD),
    preset(ROADS, "Secondary road", &[Line], &[("highway", "secondary")], ROAD),
    preset(ROADS, "Tertiary road", &[Line], &[("highway", "tertiary")], ROAD),
    preset(ROADS, "Residential street", &[Line], &[("highway", "residential")], ROAD),
    preset(ROADS, "Unclassified road", &[Line], &[("highway", "unclassified")], ROAD),
    preset(ROADS, "Service road", &[Line], &[("highway", "service")], &["name", "service", "surface", "access", "oneway"]),
    preset(ROADS, "Track", &[Line], &[("highway", "track")], &["name", "tracktype", "surface", "access"]),
    preset(ROADS, "Pedestrian street", &[Line, Area], &[("highway", "pedestrian")], PATH),
    preset(ROADS, "Footpath", &[Line], &[("highway", "footway")], PATH),
    preset(ROADS, "Cycle path", &[Line], &[("highway", "cycleway")], &["name", "surface", "width", "oneway", "foot", "lit"]),
    preset(ROADS, "Steps", &[Line], &[("highway", "steps")], &["step_count", "incline", "handrail", "surface"]),
    preset(ROADS, "Pedestrian crossing", &[Node], &[("highway", "crossing")], &["crossing", "crossing:markings", "tactile_paving", "kerb"]),
    preset(ROADS, "Traffic signals", &[Node], &[("highway", "traffic_signals")], &["traffic_signals:direction"]),
    preset(PLACES, "Building", &[Area], &[("building", "yes")], &["name", "building:levels", "addr:street", "addr:housenumber"]),
    preset(PLACES, "House", &[Area], &[("building", "house")], &["building:levels", "addr:street", "addr:housenumber", "addr:postcode"]),
    preset(PLACES, "School", &[Node, Area], &[("amenity", "school")], &["name", "operator", "website"]),
    preset(
        PLACES,
        "Restaurant",
        &[Node, Area],
        &[("amenity", "restaurant")],
        &["name", "cuisine", "opening_hours", "website", "wheelchair"],
    ),
    preset(PLACES, "Café", &[Node, Area], &[("amenity", "cafe")], SHOP),
    preset(PLACES, "Supermarket", &[Node, Area], &[("shop", "supermarket")], SHOP),
    preset(PLACES, "Bakery", &[Node, Area], &[("shop", "bakery")], SHOP),
    preset(PLACES, "Parking", &[Node, Area], &[("amenity", "parking")], &["name", "access", "fee", "capacity", "surface"]),
    preset(STREET, "Bench", &[Node], &[("amenity", "bench")], &["backrest", "material"]),
    preset(STREET, "Waste basket", &[Node], &[("amenity", "waste_basket")], &["waste"]),
    preset(STREET, "Bicycle parking", &[Node, Area], &[("amenity", "bicycle_parking")], &["bicycle_parking", "capacity", "covered"]),
    preset(STREET, "Street lamp", &[Node], &[("highway", "street_lamp")], &["ref", "support"]),
    preset(NATURE, "Tree", &[Node], &[("natural", "tree")], &["species", "leaf_type", "height"]),
    preset(NATURE, "Wood", &[Area], &[("natural", "wood")], &["name", "leaf_type"]),
    preset(NATURE, "Water", &[Area], &[("natural", "water")], &["name", "water"]),
    preset(NATURE, "Grass", &[Area], &[("landuse", "grass")], &[]),
    preset(NATURE, "Park", &[Area], &[("leisure", "park")], &["name", "operator", "opening_hours"]),
];

impl Preset {
    /// A closed way fits lines and areas while its tags leave that open.
    pub fn fits(&self, object: &Object) -> bool {
        let has = |shape| self.shapes.contains(&shape);
        match &object.element {
            Element::Node { .. } => has(Node),
            Element::Relation { .. } => has(Relation),
            Element::Way { nodes, .. } if nodes.len() >= 4 && nodes.first() == nodes.last() => {
                has(Area) || (has(Line) && (object.tags.is_empty() || !closed_way_is_area(&object.tags)))
            }
            Element::Way { .. } => has(Line),
        }
    }

    /// What applying this to `object` would change.
    pub fn plan(&self, object: &Object) -> Plan {
        let mut plan = Plan::default();
        for &(key, value) in self.tags {
            let mut held = object.tags.iter().filter(|(k, _)| k == key).map(|(_, v)| v);
            match (held.next(), held.next()) {
                (_, Some(_)) => plan.duplicates.push(key),
                (Some(own), None) if own == value => plan.present.push(key),
                (Some(own), None) => plan.conflicts.push((key, own.clone())),
                (None, None) => plan.add.push((key, value)),
            }
        }
        plan
    }

    /// The edits of a plan that is ready; none when a conflict or duplicate is in the way.
    pub fn edits(&self, object: &Object) -> Vec<Edit> {
        let plan = self.plan(object);
        if !plan.ready() {
            return Vec::new();
        }
        plan.add.into_iter().map(|(key, value)| Edit::Tag(object.id(), key.into(), Some(value.into()))).collect()
    }
}

/// The preset `object` already is: the one with the most tags, all of them held.
pub fn matching(object: &Object) -> Option<&'static Preset> {
    let held = |p: &&Preset| p.tags.iter().all(|(key, value)| object.tags.iter().any(|(k, v)| k == key && v == value));
    // The first of equals: the list goes from the usual to the special.
    PRESETS.iter().filter(|p| p.fits(object)).filter(held).rev().max_by_key(|p| p.tags.len())
}

/// The preset that says what `object` is, for a name to show: [`matching`], or one whose telling
/// tags are held while the rest, such as which vehicles stop here, are left out.
pub fn describing(object: &Object) -> Option<&'static Preset> {
    const REST: &[&str] = &["public_transport", "public_transport:version", "bus", "tram"];
    let value = |key: &str| object.tags.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let holds = |p: &&Preset| {
        p.tags.iter().any(|(key, _)| *key != "type" && !REST.contains(key))
            && p.tags.iter().all(|(key, own)| value(key).map_or(REST.contains(key), |v| v == *own))
    };
    matching(object).or_else(|| PRESETS.iter().filter(|p| p.fits(object)).find(holds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Editor;
    use rustgis_data::osm::{
        model::{NodeId, ObjectId},
        xml,
    };

    fn node(tags: &str) -> Result<Object, String> {
        let text = format!("<osm version='0.6'><node id='1' lat='1' lon='1'>{tags}</node></osm>");
        let doc = xml::read(text.as_bytes()).map_err(|e| e.to_string())?;
        doc.snapshot.get(ObjectId::Node(NodeId(1))).cloned().ok_or("Missing node".into())
    }

    fn named(name: &str) -> &'static Preset {
        PRESETS.iter().find(|p| p.name == name).expect("a preset")
    }

    #[test]
    fn existing_tags_stay_and_the_missing_ones_are_added() -> Result<(), String> {
        let text = "<osm version='0.6'><node id='1' lat='1' lon='1'><tag k='name' v='Centre'/><tag k='highway' v='bus_stop'/></node></osm>";
        let mut editor = Editor::new(xml::read(text.as_bytes()).map_err(|e| e.to_string())?)?;
        let id = ObjectId::Node(NodeId(1));
        let object = editor.document().snapshot.get(id).ok_or("Missing")?;
        let stop = named("Bus stop");
        let plan = stop.plan(object);
        assert_eq!(plan.present, ["highway"]);
        assert_eq!(plan.add, [("public_transport", "platform"), ("bus", "yes")]);
        let edits = stop.edits(object);
        assert_eq!(editor.apply(edits)?, 1);
        let object = editor.document().snapshot.get(id).ok_or("Missing")?;
        assert_eq!(object.tags.len(), 4);
        assert_eq!(matching(object).map(|p| p.name), Some("Bus stop"));
        assert!(!stop.plan(object).ready(), "nothing left to add");
        assert!(editor.undo());
        assert_eq!(editor.document().snapshot.get(id).map(|o| o.tags.len()), Some(2));
        Ok(())
    }

    #[test]
    fn conflicts_and_duplicate_keys_block_the_whole_preset() -> Result<(), String> {
        let bench = node("<tag k='highway' v='street_lamp'/>")?;
        let plan = named("Bus stop").plan(&bench);
        assert_eq!(plan.conflicts, [("highway", "street_lamp".to_owned())]);
        assert!(!plan.ready() && named("Bus stop").edits(&bench).is_empty());
        let twice = node("<tag k='bus' v='yes'/><tag k='bus' v='yes'/>")?;
        assert_eq!(named("Bus stop").plan(&twice).duplicates, ["bus"]);
        assert!(named("Bus stop").edits(&twice).is_empty());
        Ok(())
    }

    #[test]
    fn the_list_is_well_formed_and_grouped() {
        let mut groups: Vec<&str> = Vec::new();
        for (i, p) in PRESETS.iter().enumerate() {
            assert!(!p.tags.is_empty() && !p.shapes.is_empty(), "{}", p.name);
            assert!(!PRESETS[..i].iter().any(|q| q.name == p.name), "{} twice", p.name);
            assert!(!p.fields.iter().any(|f| p.tags.iter().any(|(k, _)| k == f)), "{} asks for a tag it sets", p.name);
            if groups.last() != Some(&p.group) {
                assert!(!groups.contains(&p.group), "{} is split", p.group);
                groups.push(p.group);
            }
        }
    }
}
