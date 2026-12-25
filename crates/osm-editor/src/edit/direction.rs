//! What a tag says about the direction of its way, and how it reads once the way is reversed:
//! <https://wiki.openstreetmap.org/wiki/Forward_%26_backward,_left_%26_right>.
use super::{Batch, Editor, Element, NodeId, Object, ObjectId, Snapshot, active, complete, live, put, route};
use std::collections::BTreeSet;

/// A tag that is rewritten so that it goes on saying the same of the ground.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagChange {
    pub id: ObjectId,
    pub from: (String, String),
    pub to: (String, String),
}

/// What reversing a way does to tags, on the way and on its nodes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reversal {
    pub changes: Vec<TagChange>,
    /// Tags (`key=value`, as they will read) that depend on the direction and that nothing says
    /// how to rewrite: the mapper has to look at them.
    pub check: Vec<(ObjectId, String)>,
}

/// A tag after the reversal, and whether the mapper has to look at it.
type Turned = (String, String, bool);

fn opposite(word: &str) -> Option<&'static str> {
    Some(match word {
        "forward" => "backward",
        "backward" => "forward",
        "left" => "right",
        "right" => "left",
        _ => return None,
    })
}

/// The key with its side and its direction exchanged. Only the first side is the way's own: what
/// `left` means in `cycleway:right:separation:left` is not agreed on, which the flag says.
fn key(text: &str) -> (String, bool) {
    let (mut side, mut unsure) = (false, false);
    let parts: Vec<&str> = text
        .split(':')
        .enumerate()
        .map(|(i, part)| match part {
            "both" if i > 0 => {
                side = true;
                part
            }
            "left" | "right" if i > 0 => {
                if std::mem::replace(&mut side, true) {
                    unsure = true;
                    part
                } else {
                    opposite(part).unwrap_or(part)
                }
            }
            "forward" | "backward" if i > 0 => opposite(part).unwrap_or(part),
            _ => part,
        })
        .collect();
    (parts.join(":"), unsure)
}

/// The slope seen from the other end, or `None` when the value isn't understood.
fn incline(value: &str) -> Option<String> {
    let digits = value.trim_start_matches(['+', '-']);
    match value {
        "up" => Some("down".into()),
        "down" => Some("up".into()),
        _ if value.len() > digits.len() + 1 || !digits.starts_with(|c: char| c.is_ascii_digit()) => None,
        _ if !digits.contains(|c: char| matches!(c, '1'..='9')) => Some(value.into()),
        _ if value.starts_with('-') => Some(digits.into()),
        _ => Some(format!("-{digits}")),
    }
}

/// Text for people, in which a word such as `left` is no direction.
fn prose(first: &str) -> bool {
    matches!(
        first,
        "name"
            | "alt_name"
            | "old_name"
            | "official_name"
            | "short_name"
            | "loc_name"
            | "ref"
            | "note"
            | "fixme"
            | "description"
            | "source"
            | "comment"
            | "operator"
            | "brand"
    )
}

fn on_way(k: &str, v: &str, tags: &[(String, String)]) -> Turned {
    let (new, mut check) = key(k);
    let mut value = v.to_owned();
    let parts: Vec<&str> = k.split(':').collect();
    let first = parts.first().copied().unwrap_or_default();
    let sided = parts.iter().skip(1).any(|p| matches!(*p, "left" | "right" | "both"));
    let directed = parts.iter().skip(1).any(|p| matches!(*p, "forward" | "backward" | "both_ways"));
    if prose(first) {
        return (new, value, check);
    }
    match (first, v) {
        _ if k == "incline" => match incline(v) {
            Some(slope) => value = slope,
            None => check = true,
        },
        // On one side of the way (`cycleway:left:oneway`) it says which way that side runs.
        _ if sided && parts.last() == Some(&"oneway") => match v {
            "yes" => value = "-1".into(),
            "-1" => value = "yes".into(),
            "no" => {}
            _ => check = true,
        },
        // The way's own is often why it is reversed, so it stays, as in other editors.
        ("oneway", _) => check |= v != "no",
        // Relative to whoever travels, or to the country.
        ("turn" | "driving_side", _) if directed || first == "driving_side" => {}
        ("turn" | "change" | "placement" | "destination", _) => check |= !directed,
        _ if parts.iter().skip(1).any(|p| *p == "lanes") => check |= !directed,
        ("junction", "roundabout" | "circular")
        | ("waterway", _)
        | ("natural", "cliff" | "coastline" | "earth_bank")
        | ("barrier", "retaining_wall" | "kerb" | "city_wall" | "guard_rail")
        | ("man_made", "embankment")
        | ("incline", _) => check = true,
        ("highway", "motorway" | "motorway_link") => check |= !tags.iter().any(|(k, _)| k == "oneway"),
        (_, "forward" | "backward") => value = opposite(v).unwrap_or(v).into(),
        ("sidewalk" | "cycleway" | "shoulder" | "busway" | "verge" | "parking" | "embankment" | "side", "left" | "right") => {
            value = opposite(v).unwrap_or(v).into();
        }
        (_, "left" | "right") => check = true,
        _ => {}
    }
    (new, value, check)
}

/// A sign or signal on the way faces along it or against it.
fn on_node(k: &str, v: &str) -> Turned {
    let (new, check) = key(k);
    let parts: Vec<&str> = k.split(':').collect();
    let faces = !prose(parts.first().copied().unwrap_or_default())
        && match v {
            "forward" | "backward" => true,
            "left" | "right" => matches!(parts.last(), Some(&("side" | "position"))),
            _ => false,
        };
    (new, if faces { opposite(v).unwrap_or(v) } else { v }.into(), check)
}

fn turn(o: &mut Object, out: &mut Reversal, turned: impl Fn(&str, &str) -> Turned) -> Result<(), String> {
    let id = o.id();
    for (k, v) in &mut o.tags {
        let (key, value, check) = turned(k, v);
        if key.chars().count() > 255 {
            return Err("A tag key would become longer than the 255 characters OSM allows".into());
        }
        if check {
            out.check.push((id, format!("{key}={value}")));
        }
        if (&key, &value) != (&*k, &*v) {
            let from = (std::mem::replace(k, key.clone()), std::mem::replace(v, value.clone()));
            out.changes.push(TagChange { id, from, to: (key, value) });
        }
    }
    Ok(())
}

/// Stages the reversed way, the roles it has in routes, and the tags that turn with it.
pub(super) fn stage(data: &Snapshot, way: i64, batch: &mut Batch) -> Result<Reversal, String> {
    let (mut o, mut nodes) = complete(data, way)?;
    let mut out = Reversal::default();
    route::reverse(data, way, batch)?;
    let tags = o.tags.clone();
    turn(&mut o, &mut out, |k, v| on_way(k, v, &tags))?;
    for n in nodes.iter().copied().collect::<BTreeSet<NodeId>>() {
        let id = ObjectId::Node(n);
        let mut node = live(data, id)?.clone();
        let mut found = Reversal::default();
        turn(&mut node, &mut found, on_node)?;
        // Which of several ways the sign is for, the data doesn't say.
        let ways: BTreeSet<_> = data.parents(id).map(|p| p.parent).filter(|p| matches!(p, ObjectId::Way(_)) && active(data, *p)).collect();
        if ways.len() > 1 {
            out.check.extend(found.changes.into_iter().map(|c| (id, format!("{}={}", c.from.0, c.from.1))));
        } else {
            out.check.append(&mut found.check);
            if !found.changes.is_empty() {
                out.changes.append(&mut found.changes);
                put(batch, node);
            }
        }
    }
    nodes.reverse();
    o.element = Element::Way { id: way, nodes };
    put(batch, o);
    Ok(out)
}

impl Editor {
    /// What [`super::Operation::Reverse`] would do to tags, or why it would be refused.
    pub fn reverse_preview(&self, way: i64) -> Result<Reversal, String> {
        stage(&self.document.snapshot, way, &mut Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::super::Operation;
    use super::*;
    use rustgis_data::osm::xml::{read, write};

    fn editor(tags: &[(&str, &str)], more: &str) -> Result<Editor, String> {
        let tags: String = tags.iter().map(|(k, v)| format!(r#"<tag k="{k}" v="{v}"/>"#)).collect();
        let text = format!(
            r#"<osm version="0.6"><node id="1" lat="1" lon="1"/><node id="2" lat="2" lon="2"><tag k="highway" v="give_way"/><tag k="direction" v="forward"/></node>
            <node id="3" lat="3" lon="3"/><node id="4" lat="4" lon="4"/>
            <way id="1"><nd ref="1"/><nd ref="2"/><nd ref="3"/>{tags}</way>{more}</osm>"#
        );
        Editor::new(read(text.as_bytes()).map_err(|e| e.to_string())?)
    }

    fn turned(k: &str, v: &str) -> (String, bool) {
        let (key, value, check) = on_way(k, v, &[]);
        (format!("{key}={value}"), check)
    }

    #[test]
    fn tags_turn_with_the_way() {
        for (k, v, to) in [
            ("maxspeed:forward", "50", "maxspeed:backward=50"),
            ("lanes:psv:backward", "1", "lanes:psv:forward=1"),
            ("cycleway:right", "track", "cycleway:left=track"),
            ("cycleway:both", "lane", "cycleway:both=lane"),
            ("cycleway:left:oneway", "-1", "cycleway:right:oneway=yes"),
            ("cycleway:right:oneway", "yes", "cycleway:left:oneway=-1"),
            ("cycleway:right:oneway", "no", "cycleway:left:oneway=no"),
            ("sidewalk", "right", "sidewalk=left"),
            ("sidewalk", "both", "sidewalk=both"),
            ("turn:lanes:forward", "left|right", "turn:lanes:backward=left|right"),
            ("turn:forward", "left", "turn:backward=left"),
            ("incline", "up", "incline=down"),
            ("incline", "10%", "incline=-10%"),
            ("incline", "-4.5%", "incline=4.5%"),
            ("incline", "0%", "incline=0%"),
            ("name:left", "Haacht", "name:right=Haacht"),
            ("name", "left", "name=left"),
            ("driving_side", "right", "driving_side=right"),
            ("oneway", "no", "oneway=no"),
            ("left", "x", "left=x"),
            ("maxspeed", "70", "maxspeed=70"),
        ] {
            assert_eq!(turned(k, v), (to.to_owned(), false), "{k}={v}");
        }
        for (k, v, to) in [
            ("oneway", "yes", "oneway=yes"),
            ("oneway:bicycle", "-1", "oneway:bicycle=-1"),
            ("waterway", "stream", "waterway=stream"),
            ("junction", "roundabout", "junction=roundabout"),
            ("highway", "motorway", "highway=motorway"),
            ("turn:lanes", "left|through", "turn:lanes=left|through"),
            ("incline", "steep", "incline=steep"),
            ("incline", "--4%", "incline=--4%"),
            ("something", "left", "something=left"),
            ("cycleway:right:separation:left", "bump", "cycleway:left:separation:left=bump"),
        ] {
            assert_eq!(turned(k, v), (to.to_owned(), true), "{k}={v}");
        }
        assert!(!on_way("highway", "motorway", &[("oneway".into(), "yes".into())]).2);
    }

    #[test]
    fn reversing_twice_and_undoing_give_the_way_back() -> Result<(), String> {
        let tags = [("highway", "secondary"), ("cycleway:right", "track"), ("maxspeed:forward", "50"), ("incline", "3%")];
        let mut e = editor(&tags, "")?;
        let text = |e: &Editor| write(e.document()).map_err(|e| e.to_string());
        let before = text(&e)?;
        let seen = e.reverse_preview(1)?;
        assert_eq!(text(&e)?, before, "a preview changes nothing");
        assert_eq!((seen.changes.len(), seen.check.len()), (4, 0), "{seen:?}");
        e.geometry(Operation::Reverse(1))?;
        let tag = |e: &Editor, id, k: &str| {
            e.document().snapshot.get(id).and_then(|o| o.tags.iter().find(|(key, _)| key == k)).map(|(_, v)| v.clone())
        };
        let (way, sign) = (ObjectId::Way(1), ObjectId::Node(NodeId(2)));
        assert_eq!(tag(&e, way, "cycleway:left").as_deref(), Some("track"));
        assert_eq!(tag(&e, way, "cycleway:right"), None);
        assert_eq!(tag(&e, sign, "direction").as_deref(), Some("backward"));
        assert!(e.undo());
        assert_eq!(text(&e)?, before, "one step back");
        e.geometry(Operation::Reverse(1))?;
        e.geometry(Operation::Reverse(1))?;
        for (k, v) in tags {
            assert_eq!(tag(&e, way, k).as_deref(), Some(v));
        }
        assert_eq!(tag(&e, sign, "direction").as_deref(), Some("forward"));
        Ok(())
    }

    /// A sign where ways meet can be for either: it is left, and named.
    #[test]
    fn a_sign_on_two_ways_is_left_to_the_mapper() -> Result<(), String> {
        let mut e = editor(&[], r#"<way id="2"><nd ref="2"/><nd ref="4"/></way>"#)?;
        let seen = e.reverse_preview(1)?;
        let sign = ObjectId::Node(NodeId(2));
        assert_eq!((seen.changes.len(), seen.check), (0, vec![(sign, "direction=forward".to_owned())]));
        let before = e.document().snapshot.get(sign).cloned();
        e.geometry(Operation::Reverse(1))?;
        assert_eq!(e.document().snapshot.get(sign), before.as_ref());
        Ok(())
    }

    /// Refused when asked, not once it is answered.
    #[test]
    fn a_preview_refuses_what_the_edit_would() -> Result<(), String> {
        let platform = r#"<relation id="3"><member type="way" ref="1" role="platform"/><tag k="type" v="route"/></relation>"#;
        let mut e = editor(&[], platform)?;
        let why = e.reverse_preview(1).err().ok_or("Accepted")?;
        assert_eq!(e.geometry(Operation::Reverse(1)), Err(why));
        assert!(e.reverse_preview(99).is_err());
        Ok(())
    }
}
