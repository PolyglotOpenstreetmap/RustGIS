//! MapCSS styling for the working copy. The parser runs once per stylesheet.
//! Matching borrows the current tags so editing and undo need no cache invalidation.
mod check;
mod parse;

pub use check::{Finding, Level, Report};

use rustgis_data::{
    color::Rgba,
    osm::{
        closed_way_is_area,
        model::{Action, Element, Object, ObjectId, Snapshot},
    },
};
use std::collections::BTreeMap;

/// A bound on the UTF-8 input, including comments.
pub const MAX_BYTES: usize = 64 * 1024;

/// A compiled stylesheet in source order. Empty sheets keep the editor defaults.
#[derive(Debug, Default)]
pub struct Sheet(Vec<Rule>, Keys);

/// A bit for each of the first 128 tag keys, and values of a key, that some selector can't match
/// without. The tags of an object are looked up once, and most selectors are then passed over
/// without comparing text.
#[derive(Debug, Default)]
struct Keys {
    keys: BTreeMap<String, Key>,
    bits: u32,
}

#[derive(Debug, Default)]
struct Key {
    /// Unset when there was no bit left.
    any: u128,
    values: BTreeMap<String, u128>,
}

impl Keys {
    /// Gives the keys and values their bits, and each selector the ones it needs. A test left
    /// without a bit still decides by itself.
    fn index(rules: &mut [Rule]) -> Self {
        let mut keys = Self::default();
        for selector in rules.iter_mut().flat_map(|rule| &mut rule.selectors) {
            for test in &selector.tests {
                let (name, value) = match test {
                    Test::Tag(key, Op::Equal, value) => (key, Some(value)),
                    Test::Tag(key, op, _) if !matches!(op, Op::Missing | Op::Different) => (key, None),
                    Test::Numeric(key, ..) => (key, None),
                    _ => continue,
                };
                let key = keys.keys.entry(name.clone()).or_default();
                let bit = match value {
                    Some(value) => key.values.entry(value.clone()).or_default(),
                    None => &mut key.any,
                };
                if *bit == 0 && keys.bits < u128::BITS {
                    *bit = 1 << keys.bits;
                    keys.bits += 1;
                }
                selector.needs |= *bit;
            }
        }
        keys
    }

    fn of(&self, object: &Object) -> u128 {
        let held = |(key, value): &(String, String)| self.keys.get(key).map(|k| k.any | k.values.get(value).copied().unwrap_or(0));
        object.tags.iter().filter_map(held).fold(0, |all, bits| all | bits)
    }
}

#[derive(Debug)]
struct Rule {
    selectors: Vec<Selector>,
    properties: Vec<Property>,
}

#[derive(Debug)]
struct Selector {
    parent: Option<Vec<Test>>,
    kind: Kind,
    zoom: std::ops::RangeInclusive<u8>,
    tests: Vec<Test>,
    /// The bits of the tags an object must have to match ([`Keys`]).
    needs: u128,
}

#[derive(Debug)]
enum Kind {
    Any,
    Node,
    Way,
    Line,
    Area,
    /// Checked, never drawn.
    Relation,
}

#[derive(Debug)]
enum Test {
    Closed,
    Selected,
    New,
    Modified,
    Tagged(bool),
    Numeric(String, Comparison, f64),
    Tag(String, Op, String),
}

#[derive(Debug)]
enum Comparison {
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Debug)]
enum Op {
    Has,
    Missing,
    Equal,
    Different,
    Starts,
    Ends,
    Contains,
    Word,
}

#[derive(Debug)]
enum Property {
    Color(Rgba),
    Width(f32),
    Opacity(f32),
    CasingColor(Rgba),
    CasingWidth(f32),
    /// Lengths drawn and left out in turn, in screen points. Empty draws a solid line.
    Dashes(Vec<f32>),
    ZIndex(f32),
    FillColor(Rgba),
    FillOpacity(f32),
    SymbolColor(Rgba),
    SymbolSize(f32),
    SymbolShape(Symbol),
    SymbolStroke(Rgba),
    SymbolWidth(f32),
    Text(String),
    TextColor(Rgba),
    HaloColor(Rgba),
    HaloRadius(f32),
    FontSize(f32),
    /// A finding of the validation, with its message.
    Throw(Level, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Symbol {
    Circle,
    Square,
    Triangle,
}

/// Only assigned properties are set, borrowed from the object (`'a`) or the sheet (`'s`). Colours use straight RGBA and sizes are in screen pixels.
#[derive(Debug, Default, PartialEq)]
pub struct Style<'a, 's> {
    pub color: Option<Rgba>,
    pub width: Option<f32>,
    pub opacity: Option<f32>,
    pub casing_color: Option<Rgba>,
    pub casing_width: Option<f32>,
    /// Lengths drawn and left out in turn: an even count, or none for a solid line.
    pub dashes: Option<&'s [f32]>,
    /// Ways with a higher value are drawn over the others.
    pub z_index: Option<f32>,
    pub fill_color: Option<Rgba>,
    pub fill_opacity: Option<f32>,
    pub symbol_fill_color: Option<Rgba>,
    pub symbol_size: Option<f32>,
    pub symbol_shape: Option<Symbol>,
    pub symbol_stroke_color: Option<Rgba>,
    pub symbol_stroke_width: Option<f32>,
    pub text: Option<&'a str>,
    pub text_color: Option<Rgba>,
    pub halo_color: Option<Rgba>,
    pub halo_radius: Option<f32>,
    pub font_size: Option<f32>,
}

struct Feature<'a> {
    object: &'a Object,
    selected: bool,
    closed: bool,
    area: bool,
    /// Unset, every zoom range fits.
    zoom: Option<u8>,
}

impl<'a> Feature<'a> {
    fn new(object: &'a Object, zoom: Option<u8>, selected: bool) -> Self {
        let closed = matches!(&object.element, Element::Way {nodes, ..} if nodes.len() >= 4 && nodes.first() == nodes.last());
        Self { object, zoom, selected, closed, area: closed && closed_way_is_area(&object.tags) }
    }

    /// The loaded, visible relations that hold the object directly.
    fn parents(&self, data: &'a Snapshot) -> Vec<Self> {
        data.parents(self.object.id())
            .filter(|edge| matches!(edge.parent, ObjectId::Relation(_)))
            .filter_map(|edge| data.get(edge.parent))
            .filter(|parent| check::live(parent))
            .map(|parent| Self::new(parent, self.zoom, false))
            .collect()
    }
}

impl Selector {
    fn matches(&self, f: &Feature<'_>) -> bool {
        if f.zoom.is_some_and(|zoom| !self.zoom.contains(&zoom)) {
            return false;
        }
        let kind = match self.kind {
            Kind::Any => true,
            Kind::Node => matches!(f.object.element, Element::Node { .. }),
            Kind::Way => matches!(f.object.element, Element::Way { .. }),
            Kind::Line => !f.area && matches!(f.object.element, Element::Way { .. }),
            Kind::Area => f.area,
            Kind::Relation => matches!(f.object.element, Element::Relation { .. }),
        };
        kind && matches_tests(&self.tests, f)
    }
}

fn matches_tests(tests: &[Test], f: &Feature<'_>) -> bool {
    tests.iter().all(|test| match test {
        Test::Closed => f.closed,
        Test::Selected => f.selected,
        Test::New => {
            f.object.metadata.action == Some(Action::Create)
                || match &f.object.element {
                    Element::Node { id, .. } => id.0 < 0,
                    Element::Way { id, .. } | Element::Relation { id, .. } => *id < 0,
                }
        }
        Test::Modified => f.object.metadata.action == Some(Action::Modify),
        Test::Tagged(tagged) => f.object.tags.is_empty() != *tagged,
        Test::Numeric(key, op, rhs) => f.object.tags.iter().any(|(k, value)| {
            k == key
                && value.trim().parse::<f64>().is_ok_and(|v| {
                    v.is_finite()
                        && match op {
                            Comparison::Lt => v < *rhs,
                            Comparison::Le => v <= *rhs,
                            Comparison::Gt => v > *rhs,
                            Comparison::Ge => v >= *rhs,
                        }
                })
        }),
        Test::Tag(key, op, rhs) => {
            let mut values = f.object.tags.iter().filter(|(k, _)| k == key).map(|(_, v)| v);
            match op {
                Op::Has => values.next().is_some(),
                Op::Missing => values.next().is_none(),
                Op::Equal => values.any(|v| v == rhs),
                Op::Different => !values.any(|v| v == rhs),
                Op::Starts => values.any(|v| v.starts_with(rhs)),
                Op::Ends => values.any(|v| v.ends_with(rhs)),
                Op::Contains => values.any(|v| v.contains(rhs)),
                Op::Word => values.any(|v| v.split(';').any(|item| item.trim() == rhs)),
            }
        }
    })
}

impl Sheet {
    /// Reject the whole sheet on a syntax error or unsupported construct.
    pub fn parse(source: &str) -> Result<Self, String> {
        parse::sheet(source)
    }

    /// Whether any rule draws, rather than only checking.
    pub fn draws(&self) -> bool {
        self.0.iter().any(|rule| rule.properties.iter().any(|p| !matches!(p, Property::Throw(..))))
    }

    /// Later matching declarations replace earlier ones for that property only.
    pub fn style<'a, 's>(&'s self, object: &'a Object, zoom: u8, selected: bool) -> Style<'a, 's> {
        self.evaluate(None, object, zoom, selected)
    }

    /// Resolve direct relation membership against the current working copy.
    pub fn style_in<'a, 's>(&'s self, data: &Snapshot, object: &'a Object, zoom: u8, selected: bool) -> Style<'a, 's> {
        self.evaluate(Some(data), object, zoom, selected)
    }

    fn evaluate<'a, 's>(&'s self, data: Option<&Snapshot>, object: &'a Object, zoom: u8, selected: bool) -> Style<'a, 's> {
        let mut style = Style::default();
        if self.0.is_empty() || matches!(object.element, Element::Relation { .. }) {
            return style;
        }
        let feature = Feature::new(object, Some(zoom), selected);
        // Avoid traversing the parent index for sheets without matching membership rules.
        let parents = std::cell::LazyCell::new(|| data.map(|data| feature.parents(data)).unwrap_or_default());
        let held = self.1.of(object);
        let mut text = None;
        for rule in &self.0 {
            if !rule.selectors.iter().any(|s| {
                s.needs & !held == 0
                    && s.matches(&feature)
                    && s.parent.as_ref().is_none_or(|tests| parents.iter().any(|parent| matches_tests(tests, parent)))
            }) {
                continue;
            }
            for property in &rule.properties {
                use Property::*;
                match *property {
                    Color(v) => style.color = Some(v),
                    Width(v) => style.width = Some(v),
                    Opacity(v) => style.opacity = Some(v),
                    CasingColor(v) => style.casing_color = Some(v),
                    CasingWidth(v) => style.casing_width = Some(v),
                    Dashes(ref v) => style.dashes = Some(v),
                    ZIndex(v) => style.z_index = Some(v),
                    FillColor(v) if feature.closed => style.fill_color = Some(v),
                    FillColor(_) => {}
                    FillOpacity(v) => style.fill_opacity = Some(v),
                    SymbolColor(v) => style.symbol_fill_color = Some(v),
                    SymbolSize(v) => style.symbol_size = Some(v),
                    SymbolShape(v) => style.symbol_shape = Some(v),
                    SymbolStroke(v) => style.symbol_stroke_color = Some(v),
                    SymbolWidth(v) => style.symbol_stroke_width = Some(v),
                    Text(ref k) => text = Some(k),
                    TextColor(v) => style.text_color = Some(v),
                    HaloColor(v) => style.halo_color = Some(v),
                    HaloRadius(v) => style.halo_radius = Some(v),
                    FontSize(v) => style.font_size = Some(v),
                    Throw(..) => {}
                }
            }
        }
        style.text = text.and_then(|key| object.tags.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()));
        style
    }
}

/// What a working copy is drawn with until the mapper chooses another sheet: the usual kinds of
/// roads, railways, areas and stops told apart, in the hues OSM editors have long used for them.
pub const STANDARD: &str = include_str!("../examples/standard.mapcss");

/// Editable starting point for the desktop style window.
pub const EXAMPLE: &str = include_str!("../examples/streets.mapcss");

/// Editable starting point for the validation: what the working copy is checked for.
pub const CHECKS: &str = include_str!("../examples/checks.mapcss");

/// Example for direct route members and boarding points.
pub const TRANSIT: &str = include_str!("../examples/transit.mapcss");
