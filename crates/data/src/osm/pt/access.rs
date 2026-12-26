//! Which ways a route's vehicles may use, and in which direction. See doc/PTROADS.md.
use super::super::model::Object;
use super::pairing::unique;

/// What a route relation's `route=*` runs with.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Mode {
    Bus,
    Coach,
    Trolleybus,
    ShareTaxi,
    Tram,
    LightRail,
    Subway,
    Train,
    Monorail,
    Bicycle,
    Foot,
    Horse,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Passage {
    Yes,
    /// Open to some only, such as `private`: an operator may have the permission.
    Limited,
    No(Refusal),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Refusal {
    /// Not a kind of way the mode runs on.
    Kind,
    Construction,
    Access,
    Oneway,
}

/// Along the stored node order, and against it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Directions {
    pub forward: Passage,
    pub backward: Passage,
}

impl Passage {
    pub fn open(self) -> bool {
        !matches!(self, Self::No(_))
    }
}

impl Directions {
    pub fn get(self, direction: super::Direction) -> Passage {
        match direction {
            super::Direction::Forward => self.forward,
            super::Direction::Backward => self.backward,
        }
    }

    /// The better of the two.
    pub fn any(self) -> Passage {
        self.forward.min(self.backward)
    }
}

impl Mode {
    pub fn of_route(value: &str) -> Option<Self> {
        Some(match value {
            "bus" => Self::Bus,
            "coach" => Self::Coach,
            "trolleybus" => Self::Trolleybus,
            "share_taxi" => Self::ShareTaxi,
            "tram" => Self::Tram,
            "light_rail" => Self::LightRail,
            "subway" => Self::Subway,
            "train" => Self::Train,
            "monorail" => Self::Monorail,
            "bicycle" | "mtb" => Self::Bicycle,
            "foot" | "walking" | "hiking" => Self::Foot,
            "horse" => Self::Horse,
            _ => return None,
        })
    }

    pub fn public_transport(self) -> bool {
        !matches!(self, Self::Bicycle | Self::Foot | Self::Horse)
    }

    pub fn rail(self) -> bool {
        matches!(self, Self::Tram | Self::LightRail | Self::Subway | Self::Train | Self::Monorail)
    }

    /// Access keys, the most specific first.
    pub fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Bus => &["bus", "psv", "motor_vehicle", "vehicle", "access"],
            Self::Coach => &["coach", "tourist_bus", "bus", "psv", "motor_vehicle", "vehicle", "access"],
            Self::Trolleybus => &["trolleybus", "bus", "psv", "motor_vehicle", "vehicle", "access"],
            Self::ShareTaxi => &["share_taxi", "minibus", "psv", "motor_vehicle", "vehicle", "access"],
            // The road under a tram's track may be closed to everyone else.
            Self::Tram => &["tram"],
            Self::LightRail => &["light_rail"],
            Self::Subway => &["subway"],
            Self::Train => &["train"],
            Self::Monorail => &["monorail"],
            Self::Bicycle => &["bicycle", "vehicle", "access"],
            Self::Foot => &["foot", "access"],
            Self::Horse => &["horse", "access"],
        }
    }

    fn tracks(self) -> &'static [&'static str] {
        match self {
            Self::Tram => &["tram", "light_rail"],
            Self::LightRail => &["light_rail", "tram", "subway", "rail", "narrow_gauge"],
            Self::Subway => &["subway", "light_rail", "rail"],
            Self::Train => &["rail", "light_rail", "narrow_gauge", "subway", "preserved"],
            Self::Monorail => &["monorail"],
            _ => &[],
        }
    }
}

const ROADS: &[&str] = &[
    "motorway",
    "motorway_link",
    "trunk",
    "trunk_link",
    "primary",
    "primary_link",
    "secondary",
    "secondary_link",
    "tertiary",
    "tertiary_link",
    "unclassified",
    "residential",
    "living_street",
    "service",
    "services",
    "road",
    "track",
    "busway",
    "bus_guideway",
];
const PATHS: &[&str] = &["pedestrian", "footway", "cycleway", "path", "bridleway", "steps", "platform", "corridor", "elevator"];

/// One access value, or a list of them: `None` when it says nothing about the mode.
fn permission(mode: Mode, value: &str) -> Option<Passage> {
    value
        .split(';')
        .filter_map(|v| {
            let v = v.trim();
            if mode.keys().contains(&v) && v != "access" {
                return Some(Passage::Yes);
            }
            match v {
                "yes" | "designated" | "permissive" | "official" | "public" => Some(Passage::Yes),
                "private" | "destination" | "delivery" | "customers" | "permit" | "residents" => Some(Passage::Limited),
                // Cyclists must dismount, which still gets a route along.
                "dismount" if mode == Mode::Bicycle => Some(Passage::Limited),
                "no"
                | "agricultural"
                | "forestry"
                | "agricultural_forestry"
                | "use_sidepath"
                | "psv"
                | "bus"
                | "bicycle"
                | "foot"
                | "emergency"
                | "hov"
                | "military" => Some(Passage::No(Refusal::Access)),
                _ => None,
            }
        })
        .min()
}

/// The permission in one direction, and whether a key of the mode itself or its group gives it.
fn access(way: &Object, mode: Mode, side: &str) -> Option<(Passage, bool)> {
    let general = ["access", "vehicle", "motor_vehicle"];
    mode.keys().iter().find_map(|key| {
        let value = unique(way, &format!("{key}:{side}")).or_else(|| unique(way, key))?;
        Some((permission(mode, value)?, !general.contains(key)))
    })
}

/// `Some(true)` for open along the way, `Some(false)` for open against it, `None` for both.
fn oneway(way: &Object, mode: Mode) -> Option<bool> {
    let read = |value: &str| match value {
        "yes" | "true" | "1" => Some(Some(true)),
        "-1" | "reverse" => Some(Some(false)),
        "no" | "false" | "0" | "reversible" | "alternating" => Some(None),
        _ => None,
    };
    for key in mode.keys().iter().filter(|k| **k != "access") {
        if let Some(found) = unique(way, &format!("oneway:{key}")).and_then(read) {
            return found;
        }
    }
    if matches!(mode, Mode::Foot | Mode::Horse) {
        return None;
    }
    let tagged = unique(way, "oneway").and_then(read);
    let implied = || {
        let round = matches!(unique(way, "junction"), Some("roundabout" | "circular"));
        (!mode.rail() && (round || matches!(unique(way, "highway"), Some("motorway")))).then_some(true)
    };
    let direction = tagged.unwrap_or_else(implied)?;
    // A lane against the traffic opens the other direction.
    let lane: &[&str] = match mode {
        Mode::Bicycle => &["cycleway", "cycleway:left", "cycleway:right", "cycleway:both"],
        _ if !mode.rail() => &["busway", "busway:left", "busway:right", "busway:both"],
        _ => &[],
    };
    let opposite = lane.iter().any(|k| unique(way, k).is_some_and(|v| v.starts_with("opposite")));
    let side = if direction { "backward" } else { "forward" };
    // General keys don't: `access:backward=yes` says who, not that the oneway is lifted.
    let permitted = mode
        .keys()
        .iter()
        .filter(|k| !["access", "vehicle", "motor_vehicle"].contains(*k))
        .any(|k| matches!(unique(way, &format!("{k}:{side}")), Some("yes" | "designated")));
    (!opposite && !permitted).then_some(direction)
}

/// Whether `mode` may use `way`, in each direction. Anything but a way is refused.
pub fn passage(way: &Object, mode: Mode) -> Directions {
    let both = |p| Directions { forward: p, backward: p };
    let refused = |why| both(Passage::No(why));
    if !matches!(way.element, super::Element::Way { .. }) {
        return refused(Refusal::Kind);
    }
    let (highway, railway) = (unique(way, "highway"), unique(way, "railway"));
    let main = if mode.rail() { railway } else { highway };
    if main == Some("construction") {
        return refused(Refusal::Construction);
    }
    let sides = ["forward", "backward"].map(|side| access(way, mode, side));
    let ferry = unique(way, "route") == Some("ferry");
    // Without an explicit permission the kind of way decides.
    let suits = if mode.rail() {
        railway.is_some_and(|v| mode.tracks().contains(&v))
    } else if ferry {
        true
    } else {
        match (highway, mode) {
            (Some(v), Mode::Bicycle) => ROADS.contains(&v) && !v.starts_with("motorway") || matches!(v, "cycleway" | "path"),
            (Some(v), Mode::Foot) => !v.starts_with("motorway") && (ROADS.contains(&v) || PATHS.contains(&v)),
            (Some(v), Mode::Horse) => ROADS.contains(&v) && !v.starts_with("motorway") || matches!(v, "bridleway" | "path"),
            (Some(v), _) => ROADS.contains(&v),
            (None, _) => false,
        }
    };
    let way_there = suits || highway.is_some_and(|v| PATHS.contains(&v) || ROADS.contains(&v)) && !mode.rail();
    if !way_there {
        return refused(Refusal::Kind);
    }
    let direction = oneway(way, mode);
    let one = |side: usize, along: bool| match sides[side] {
        Some((Passage::No(why), _)) => Passage::No(why),
        Some((_, false)) | None if !suits => Passage::No(Refusal::Kind),
        found => {
            if direction.is_some_and(|open| open != along) {
                Passage::No(Refusal::Oneway)
            } else {
                found.map_or(Passage::Yes, |(p, _)| p)
            }
        }
    };
    Directions { forward: one(0, true), backward: one(1, false) }
}

#[cfg(test)]
mod tests {
    use super::super::super::model::{Element, Metadata};
    use super::*;

    fn way(tags: &str) -> Object {
        let tags = tags.split_whitespace().filter_map(|t| t.split_once('=')).map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        Object { element: Element::Way { id: 1, nodes: vec![] }, tags, metadata: Metadata::default() }
    }

    const YES: Passage = Passage::Yes;
    const LIMITED: Passage = Passage::Limited;
    const fn no(why: Refusal) -> Passage {
        Passage::No(why)
    }

    #[test]
    fn buses_follow_the_most_specific_key() {
        let (kind, closed, oneway, works) = (no(Refusal::Kind), no(Refusal::Access), no(Refusal::Oneway), no(Refusal::Construction));
        for (tags, forward, backward) in [
            ("highway=residential", YES, YES),
            ("highway=residential oneway=yes", YES, oneway),
            ("highway=residential oneway=-1", oneway, YES),
            ("highway=residential oneway=yes oneway:bus=no", YES, YES),
            ("highway=residential oneway=yes oneway:psv=no", YES, YES),
            ("highway=residential oneway=yes oneway:psv=no oneway:bus=yes", YES, oneway),
            ("highway=residential oneway=yes oneway:bicycle=no", YES, oneway),
            ("highway=residential oneway=yes busway=opposite_lane", YES, YES),
            ("highway=residential oneway=yes bus:backward=yes", YES, YES),
            ("highway=residential oneway=yes access:backward=yes", YES, oneway),
            ("highway=residential oneway=reversible", YES, YES),
            ("highway=tertiary junction=roundabout", YES, oneway),
            ("highway=tertiary junction=circular oneway=no", YES, YES),
            ("highway=motorway", YES, oneway),
            ("highway=motorway_link", YES, YES),
            ("highway=pedestrian", kind, kind),
            ("highway=pedestrian access=yes", kind, kind),
            ("highway=pedestrian bus=yes", YES, YES),
            ("highway=footway psv=designated", YES, YES),
            ("highway=service access=no", closed, closed),
            ("highway=service access=no motor_vehicle=yes", YES, YES),
            ("highway=service motor_vehicle=no psv=yes", YES, YES),
            ("highway=service psv=yes bus=no", closed, closed),
            ("highway=service motor_vehicle=agricultural;psv", YES, YES),
            ("highway=service motor_vehicle=agricultural", closed, closed),
            ("highway=service access=private", LIMITED, LIMITED),
            ("highway=service access=private bus=yes", YES, YES),
            ("highway=service motor_vehicle:forward=no", closed, YES),
            ("highway=service access=no;yes", YES, YES),
            ("highway=service access=sometimes", YES, YES),
            ("highway=service access=no access=yes", YES, YES),
            ("highway=construction construction=primary", works, works),
            ("highway=primary construction=minor", YES, YES),
            ("highway=proposed", kind, kind),
            ("route=ferry", YES, YES),
            ("route=ferry motor_vehicle=no", closed, closed),
            ("railway=tram", kind, kind),
            ("building=yes bus=yes", kind, kind),
            ("", kind, kind),
        ] {
            assert_eq!(passage(&way(tags), Mode::Bus), Directions { forward, backward }, "{tags}");
        }
    }

    #[test]
    fn other_modes_have_their_own_ways() {
        let kind = no(Refusal::Kind);
        for (tags, mode, forward, backward) in [
            ("railway=tram", Mode::Tram, YES, YES),
            ("railway=tram oneway=yes", Mode::Tram, YES, no(Refusal::Oneway)),
            ("railway=tram highway=residential access=no", Mode::Tram, YES, YES),
            ("railway=rail", Mode::Tram, kind, kind),
            ("railway=rail", Mode::Train, YES, YES),
            ("railway=construction", Mode::Train, no(Refusal::Construction), no(Refusal::Construction)),
            ("railway=platform", Mode::Train, kind, kind),
            ("highway=residential", Mode::Train, kind, kind),
            ("highway=cycleway", Mode::Bicycle, YES, YES),
            ("highway=footway", Mode::Bicycle, kind, kind),
            ("highway=footway bicycle=dismount", Mode::Bicycle, LIMITED, LIMITED),
            ("highway=residential oneway=yes cycleway=opposite", Mode::Bicycle, YES, YES),
            ("highway=residential oneway=yes", Mode::Foot, YES, YES),
            ("highway=footway oneway:foot=yes", Mode::Foot, YES, no(Refusal::Oneway)),
            ("highway=steps", Mode::Foot, YES, YES),
            ("highway=motorway", Mode::Foot, kind, kind),
            ("highway=service bus=no", Mode::Trolleybus, no(Refusal::Access), no(Refusal::Access)),
            ("highway=service bus=no trolleybus=yes", Mode::Trolleybus, YES, YES),
        ] {
            assert_eq!(passage(&way(tags), mode), Directions { forward, backward }, "{tags} {mode:?}");
        }
        assert_eq!(Mode::of_route("hiking"), Some(Mode::Foot));
        assert_eq!(Mode::of_route("ferry"), None);
        let node = Object { element: Element::Relation { id: 1, members: vec![] }, ..way("highway=primary") };
        assert_eq!(passage(&node, Mode::Bus).any(), kind);
    }
}
