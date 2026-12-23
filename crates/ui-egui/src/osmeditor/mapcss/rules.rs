//! A bounded, declarative subset of MapCSS. Parse once, cascade in source order.
use egui::Color32;

pub const LIMIT: usize = 64 * 1024;
type Tags = [(String, String)];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Node,
    Way,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    #[default]
    Circle,
    Square,
}

#[derive(Default)]
pub struct Paint<'a> {
    pub color: Option<Color32>,
    pub width: Option<f32>,
    pub fill: Option<Color32>,
    pub size: Option<f32>,
    pub shape: Shape,
    pub text: Option<&'a str>,
    pub text_color: Option<Color32>,
}

enum Property {
    Color(Color32),
    Width(f32),
    Fill(Color32),
    Size(f32),
    Symbol(Shape),
    Text(String),
    TextColor(Color32),
}

struct Condition {
    key: String,
    value: Option<String>,
    negated: bool,
}

fn matches(tags: &Tags, tests: &[Condition]) -> bool {
    tests.iter().all(|test| {
        let found = tags.iter().any(|(key, value)| key == &test.key && test.value.as_ref().is_none_or(|v| v == value));
        found != test.negated
    })
}

struct Selector {
    kind: Option<Kind>,
    zoom: std::ops::RangeInclusive<u8>,
    tests: Vec<Condition>,
    parent: Option<Vec<Condition>>,
}
struct Rule {
    selectors: Vec<Selector>,
    properties: Vec<Property>,
}

#[derive(Default)]
pub struct Sheet(Vec<Rule>);

impl Sheet {
    pub fn parse(source: &str) -> Result<Self, String> {
        if source.len() > LIMIT {
            return Err("MapCSS exceeds 64 KiB".into());
        }
        let mut parser = Parser { rest: source };
        parser.sheet().map_err(|why| {
            let line = source[..source.len() - parser.rest.len()].bytes().filter(|b| *b == b'\n').count() + 1;
            format!("Line {line} — {why}")
        })
    }

    pub fn paint<'a, 'b, I: Iterator<Item = &'b Tags>>(&self, kind: Kind, zoom: u8, tags: &'a Tags, parents: impl Fn() -> I) -> Paint<'a> {
        let parent_tags = std::cell::LazyCell::new(|| parents().collect::<Vec<_>>());
        let mut result = Paint::default();
        for rule in &self.0 {
            if !rule.selectors.iter().any(|s| {
                s.kind.is_none_or(|k| k == kind)
                    && s.zoom.contains(&zoom)
                    && matches(tags, &s.tests)
                    && s.parent.as_ref().is_none_or(|tests| parent_tags.iter().any(|t| matches(t, tests)))
            }) {
                continue;
            }
            for property in &rule.properties {
                match property {
                    Property::Color(c) => result.color = Some(*c),
                    Property::Width(w) => result.width = Some(*w),
                    Property::Fill(c) => result.fill = Some(*c),
                    Property::Size(w) => result.size = Some(*w),
                    Property::Symbol(shape) => result.shape = *shape,
                    Property::Text(key) => result.text = tags.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str()),
                    Property::TextColor(c) => result.text_color = Some(*c),
                }
            }
        }
        result
    }
}

struct Parser<'a> {
    rest: &'a str,
}
type Parsed<T> = Result<T, &'static str>;

impl<'a> Parser<'a> {
    fn space(&mut self) -> Parsed<()> {
        loop {
            self.rest = self.rest.trim_start();
            let Some(comment) = self.rest.strip_prefix("/*") else { return Ok(()) };
            self.rest = comment.split_once("*/").ok_or("Unclosed comment")?.1;
        }
    }

    fn eat(&mut self, token: &str) -> Parsed<bool> {
        self.space()?;
        if let Some(tail) = self.rest.strip_prefix(token) {
            self.rest = tail;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    fn word(&mut self, extra: &str) -> Parsed<&'a str> {
        self.space()?;
        if let Some(q @ ('"' | '\'')) = self.rest.chars().next() {
            let (value, tail) = self.rest[1..].split_once(q).ok_or("Unclosed string")?;
            if value.contains('\\') {
                return Err("Escapes are unsupported");
            }
            self.rest = tail;
            return Ok(value);
        }
        let end = self.rest.find(|c: char| !(c.is_alphanumeric() || "-_".contains(c) || extra.contains(c))).unwrap_or(self.rest.len());
        if end == 0 {
            return Err("Expected a name or value");
        }
        let (word, tail) = self.rest.split_at(end);
        self.rest = tail;
        Ok(word)
    }

    fn tests(&mut self) -> Parsed<Vec<Condition>> {
        let mut tests = Vec::new();
        while self.eat("[")? {
            if tests.len() >= 8 {
                return Err("At most eight filters per selector part");
            }
            let absent = self.eat("!")?;
            let key = self.word(":")?.to_owned();
            if key.is_empty() {
                return Err("Empty tag key");
            }
            let unequal = !absent && self.eat("!=")?;
            let value = if unequal || (!absent && self.eat("=")?) { Some(self.word(":./")?.to_owned()) } else { None };
            if !self.eat("]")? {
                return Err("Expected ] or unsupported tag operator");
            }
            tests.push(Condition { key, value, negated: absent || unequal });
        }
        Ok(tests)
    }

    fn selector(&mut self) -> Parsed<Selector> {
        let parent = if self.eat("relation")? {
            let tests = self.tests()?;
            if !self.eat(">")? {
                return Err("Use relation[...] > node or way");
            }
            Some(tests)
        } else {
            None
        };
        let kind = if self.eat("node")? {
            Some(Kind::Node)
        } else if self.eat("way")? {
            Some(Kind::Way)
        } else if self.eat("*")? {
            None
        } else {
            return Err("Expected node, way, * or relation[...] > ...");
        };
        let zoom = if self.eat("|z")? {
            let range = self.word("")?;
            let level = |s: &str| s.parse::<u8>().map_err(|_| "Invalid zoom level");
            let (lo, hi) = match range.split_once('-') {
                Some(("", "")) => return Err("Missing zoom level"),
                Some((lo, hi)) => (if lo.is_empty() { 0 } else { level(lo)? }, if hi.is_empty() { u8::MAX } else { level(hi)? }),
                None => (level(range)?, level(range)?),
            };
            if lo > hi {
                return Err("Reversed zoom range");
            }
            lo..=hi
        } else {
            0..=u8::MAX
        };
        Ok(Selector { kind, zoom, tests: self.tests()?, parent })
    }

    fn sheet(&mut self) -> Parsed<Sheet> {
        let mut rules = Vec::new();
        let mut count = 0;
        loop {
            self.space()?;
            if self.rest.is_empty() {
                return Ok(Sheet(rules));
            }
            let mut selectors = Vec::new();
            loop {
                count += 1;
                if count > 128 {
                    return Err("At most 128 selectors");
                }
                selectors.push(self.selector()?);
                if !self.eat(",")? {
                    break;
                }
            }
            if !self.eat("{")? {
                return Err("Expected { or unsupported selector");
            }
            let mut properties = Vec::new();
            while !self.eat("}")? {
                if properties.len() >= 24 {
                    return Err("At most 24 properties per rule");
                }
                let name = self.word("")?;
                if !self.eat(":")? {
                    return Err("Expected :");
                }
                let value = self.word("#.:")?;
                let size = || value.parse::<f32>().ok().filter(|v| (0.5..=32.).contains(v)).ok_or("Expected a size from 0.5 to 32");
                properties.push(match name {
                    "color" => Property::Color(color(value)?),
                    "width" => Property::Width(size()?),
                    "symbol-fill-color" => Property::Fill(color(value)?),
                    "symbol-size" => Property::Size(size()?),
                    "symbol-shape" => Property::Symbol(match value {
                        "circle" => Shape::Circle,
                        "square" => Shape::Square,
                        _ => return Err("Expected circle or square"),
                    }),
                    "text" if !value.is_empty() => Property::Text(value.into()),
                    "text-color" => Property::TextColor(color(value)?),
                    _ => return Err("Unsupported MapCSS property"),
                });
                if !self.eat(";")? {
                    if self.eat("}")? {
                        break;
                    }
                    return Err("Expected ; or }");
                }
            }
            rules.push(Rule { selectors, properties });
        }
    }
}

fn color(value: &str) -> Parsed<Color32> {
    match value {
        "red" => Ok(Color32::RED),
        "blue" => Ok(Color32::BLUE),
        "green" => Ok(Color32::from_rgb(0, 128, 0)),
        "white" => Ok(Color32::WHITE),
        "black" => Ok(Color32::BLACK),
        "yellow" => Ok(Color32::YELLOW),
        _ if value.starts_with('#') && matches!(value.len(), 4 | 7) && value[1..].bytes().all(|b| b.is_ascii_hexdigit()) => {
            Color32::from_hex(value).map_err(|_| "Invalid hex colour")
        }
        _ => Err("Use #RGB or #RRGGBB for colours"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cascade_only_overrides_declared_properties() -> Result<(), String> {
        let sheet = Sheet::parse(
            r#"
            /* service roads */
            way[highway] {color: #f00; width: 3}
            way[highway=service][!access], way[railway] {width: 4.5;}
            way[highway!=service] { color: blue; }
        "#,
        )?;
        let tags = [("highway".into(), "service".into())];
        let style = sheet.paint(Kind::Way, 16, &tags, std::iter::empty);
        assert_eq!(style.width, Some(4.5));
        assert_eq!(style.color, Some(Color32::RED));
        assert_eq!(sheet.paint(Kind::Node, 16, &tags, std::iter::empty).width, None);
        Ok(())
    }

    #[test]
    fn quoted_values_and_namespaced_keys_are_literal() -> Result<(), String> {
        let sheet = Sheet::parse(r#"node["name:fr"="École; [A] /*plein*/"] {text: name:fr; symbol-fill-color: #123456;}"#)?;
        let tags = [("name:fr".into(), "École; [A] /*plein*/".into())];
        let style = sheet.paint(Kind::Node, 16, &tags, std::iter::empty);
        assert_eq!(style.text, Some("École; [A] /*plein*/"));
        assert_eq!(style.fill, Some(Color32::from_rgb(18, 52, 86)));
        Ok(())
    }

    #[test]
    fn transit_example_uses_actual_parent_tags() -> Result<(), String> {
        let sheet = Sheet::parse(include_str!("transit.mapcss"))?;
        let route = [("type".into(), "route".into()), ("route".into(), "bus".into())];
        assert_eq!(sheet.paint(Kind::Way, 16, &[], || std::iter::once(route.as_slice())).width, Some(4.));
        assert_eq!(sheet.paint(Kind::Way, 16, &route, std::iter::empty).width, None);
        let stop = [("highway".into(), "bus_stop".into()), ("name".into(), "Market".into())];
        let style = sheet.paint(Kind::Node, 16, &stop, std::iter::empty);
        assert!(style.shape == Shape::Square);
        assert_eq!(style.text, Some("Market"));
        Ok(())
    }

    #[test]
    fn zoom_limits_are_inclusive() -> Result<(), String> {
        let sheet = Sheet::parse("way|z-10 {width:1} way|z11-14 {width:2} way|z15- {width:3} way|z17 {width:4}")?;
        for (z, w) in [(10, 1.), (11, 2.), (14, 2.), (15, 3.), (17, 4.), (18, 3.)] {
            assert_eq!(sheet.paint(Kind::Way, z, &[], std::iter::empty).width, Some(w));
        }
        assert!(Sheet::parse("way|z15-12 {}").is_err());
        Ok(())
    }

    #[test]
    fn rejects_invalid_and_unsupported_styles() {
        for source in [
            "/*",
            "node[",
            "way { width: NaN }",
            "way { width: 0 }",
            "way {color:#🌐}",
            "way {color: #12}",
            "node {text: \"x}",
            "node {icon-image: url(test)}",
            "@import 'x';",
            "relation {color:red}",
            "way {width:3;",
        ] {
            assert!(Sheet::parse(source).is_err(), "{source}");
        }
        assert!(Sheet::parse(&"node{}".repeat(129)).is_err());
        assert!(Sheet::parse(&" ".repeat(LIMIT + 1)).is_err());
    }

    #[test]
    fn parent_lookup_is_lazy_and_shared_across_selectors() -> Result<(), String> {
        let sheet = Sheet::parse("relation[route=bus] > way {width: 2;} relation[route=tram] > way {width: 4;}")?;
        let calls = std::cell::Cell::new(0);
        let tags = [("route".into(), "tram".into())];
        let parents = || {
            calls.set(calls.get() + 1);
            std::iter::once(tags.as_slice())
        };
        sheet.paint(Kind::Node, 12, &[], parents);
        assert_eq!(calls.get(), 0);
        assert_eq!(sheet.paint(Kind::Way, 12, &[], parents).width, Some(4.));
        assert_eq!(calls.get(), 1);
        Ok(())
    }
}
