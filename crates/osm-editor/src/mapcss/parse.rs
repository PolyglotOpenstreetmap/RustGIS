//! Single-pass parser. No imports, nested blocks, evaluation or external resources.
use super::{Comparison, Keys, Kind, Level, MAX_BYTES, Op, Property, Rule, Selector, Sheet, Symbol, Test};

/// Enough for a rule to name each kind of vehicle.
const MAX_TESTS: usize = 12;

pub(super) fn sheet(source: &str) -> Result<Sheet, String> {
    if source.len() > MAX_BYTES {
        return Err("MapCSS exceeds 64 KiB".into());
    }
    let mut p = Parser(source.strip_prefix('\u{feff}').unwrap_or(source));
    p.rules().map_err(|why| {
        let parsed = &source[..source.len() - p.0.len()];
        let line = parsed.bytes().filter(|b| *b == b'\n').count() + 1;
        format!("MapCSS line {line} — {why}")
    })
}

struct Parser<'a>(&'a str);

impl<'a> Parser<'a> {
    fn eat(&mut self, prefix: &str) -> bool {
        if let Some(after) = self.0.strip_prefix(prefix) {
            self.0 = after;
            return true;
        }
        false
    }

    fn space(&mut self) -> Result<(), String> {
        loop {
            self.0 = self.0.trim_start();
            if !self.eat("/*") {
                return Ok(());
            }
            self.0 = self.0.split_once("*/").ok_or("Unterminated comment")?.1;
        }
    }

    fn word(&mut self, extra: &str) -> Result<&'a str, String> {
        let end = self.0.find(|c: char| !c.is_alphanumeric() && !extra.contains(c)).unwrap_or(self.0.len());
        if end == 0 {
            return Err("Expected a name or value".into());
        }
        let (word, rest) = self.0.split_at(end);
        self.0 = rest;
        Ok(word)
    }

    fn value(&mut self) -> Result<String, String> {
        self.space()?;
        let quote = if self.eat("\"") {
            '"'
        } else if self.eat("'") {
            '\''
        } else {
            return Ok(self.word("_:-.+")?.to_owned());
        };
        let mut text = String::new();
        let mut chars = self.0.char_indices();
        while let Some((at, c)) = chars.next() {
            if c == quote {
                self.0 = &self.0[at + 1..];
                return Ok(text);
            }
            text.push(if c == '\\' { chars.next().ok_or("Incomplete escape")?.1 } else { c });
        }
        Err("Unterminated quoted value".into())
    }

    fn rules(&mut self) -> Result<Sheet, String> {
        let mut rules = Vec::new();
        let mut count = 0;
        loop {
            self.space()?;
            if self.0.is_empty() {
                let keys = Keys::index(&mut rules);
                return Ok(Sheet(rules, keys));
            }
            let mut selectors = Vec::new();
            loop {
                count += 1;
                if count > 256 {
                    return Err("At most 256 selectors are supported".into());
                }
                selectors.push(self.selector()?);
                self.space()?;
                if !self.eat(",") {
                    break;
                }
                self.space()?;
            }
            if !self.eat("{") {
                return Err("Expected a comma or opening brace after the selector".into());
            }
            let mut properties = Vec::new();
            loop {
                self.space()?;
                if self.eat("}") {
                    break;
                }
                if properties.len() >= 32 {
                    return Err("At most 32 declarations per rule".into());
                }
                properties.push(self.property()?);
                self.space()?;
                if !self.eat(";") && !self.0.starts_with('}') {
                    return Err("Expected a semicolon or closing brace".into());
                }
            }
            let drawn = properties.iter().any(|p| !matches!(p, Property::Throw(..)));
            if drawn && selectors.iter().any(|s| matches!(s.kind, Kind::Relation)) {
                return Err("A relation can be checked, not drawn. Style its members with >".into());
            }
            rules.push(Rule { selectors, properties });
        }
    }

    fn selector(&mut self) -> Result<Selector, String> {
        let mut tests = Vec::new();
        let mut parent = None;
        let mut relation = self.eat("relation");
        if relation {
            self.space()?;
            while self.eat("[") {
                if tests.len() >= MAX_TESTS {
                    return Err("At most twelve tests per selector".into());
                }
                tests.push(self.condition()?);
                self.space()?;
            }
            if self.eat(">") {
                self.space()?;
                parent = Some(std::mem::take(&mut tests));
                relation = false;
            }
        }
        let kind = if relation {
            Kind::Relation
        } else {
            match self.word("*_")? {
                "*" => Kind::Any,
                "node" => Kind::Node,
                "way" => Kind::Way,
                "line" => Kind::Line,
                "area" => Kind::Area,
                other => return Err(format!("Unsupported selector {other}")),
            }
        };
        let mut zoom = None;
        loop {
            self.space()?;
            if self.eat("|z") {
                if zoom.is_some() {
                    return Err("Duplicate zoom range".into());
                }
                let range = self.word("-")?;
                let (lo, hi) = range.split_once('-').unwrap_or((range, range));
                let number = |s: &str, fallback| if s.is_empty() { Ok(fallback) } else { s.parse::<u8>().map_err(|_| "Invalid zoom") };
                let (start, end) = (number(lo, 0)?, number(hi, u8::MAX)?);
                if range == "-" || start > end {
                    return Err("Invalid zoom range".into());
                }
                zoom = Some(start..=end);
            } else if self.eat("[") {
                tests.push(self.condition()?);
            } else if self.eat(":") {
                tests.push(match self.word("_-")? {
                    "selected" => Test::Selected,
                    "closed" => Test::Closed,
                    "tagged" => Test::Tagged(true),
                    "untagged" => Test::Tagged(false),
                    "new" => Test::New,
                    "modified" => Test::Modified,
                    other => return Err(format!("Unsupported pseudo-class :{other}")),
                });
            } else {
                break;
            }
            if tests.len() > MAX_TESTS {
                return Err("At most twelve tests per selector".into());
            }
        }
        Ok(Selector { parent, kind, zoom: zoom.unwrap_or(0..=u8::MAX), tests, needs: 0 })
    }

    fn condition(&mut self) -> Result<Test, String> {
        self.space()?;
        let missing = self.eat("!");
        let key = self.value()?;
        if key.is_empty() {
            return Err("Empty tag key".into());
        }
        self.space()?;
        if self.eat("]") {
            return Ok(Test::Tag(key, if missing { Op::Missing } else { Op::Has }, String::new()));
        }
        if missing {
            return Err("Expected ] after a missing tag test".into());
        }
        let comparison = [("<=", Comparison::Le), (">=", Comparison::Ge), ("<", Comparison::Lt), (">", Comparison::Gt)]
            .into_iter()
            .find(|(token, _)| self.eat(token));
        let test = if let Some((_, op)) = comparison {
            let value = self.value()?.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or("Expected a finite number")?;
            Test::Numeric(key, op, value)
        } else {
            let op =
                [("=", Op::Equal), ("!=", Op::Different), ("^=", Op::Starts), ("$=", Op::Ends), ("*=", Op::Contains), ("~=", Op::Word)]
                    .into_iter()
                    .find(|(token, _)| self.eat(token))
                    .ok_or("Unsupported tag operator")?
                    .1;
            Test::Tag(key, op, self.value()?)
        };
        self.space()?;
        if !self.eat("]") {
            return Err("Expected ] after tag value".into());
        }
        Ok(test)
    }

    fn property(&mut self) -> Result<Property, String> {
        use Property::*;
        let key = self.word("-")?;
        self.space()?;
        if !self.eat(":") {
            return Err(format!("Expected ':' after {key}"));
        }
        self.space()?;
        if key == "text" {
            let function = self.eat("tag(");
            let name = self.value()?;
            if function {
                self.space()?;
                if !self.eat(")") {
                    return Err("Expected ) after tag name".into());
                }
            }
            if name.is_empty() {
                return Err("Empty label tag".into());
            }
            return Ok(Text(name));
        }
        let level = match key {
            "throwError" => Some(Level::Error),
            "throwWarning" => Some(Level::Warning),
            "throwOther" => Some(Level::Other),
            _ => None,
        };
        if let Some(level) = level {
            let translated = self.eat("tr(");
            let message = self.value()?;
            if translated {
                self.space()?;
                if !self.eat(")") {
                    return Err("Expected ) after the message".into());
                }
            }
            if message.trim().is_empty() {
                return Err("Empty message".into());
            }
            if message.contains('{') {
                return Err("Placeholders in a message are unsupported".into());
            }
            return Ok(Throw(level, message));
        }
        let end = self.0.find([';', '}']).ok_or("Missing closing brace")?;
        let end = self.0[..end].find("/*").unwrap_or(end);
        let value = self.0[..end].trim();
        let color = || rustgis_data::color::parse(value).ok_or_else(|| format!("Invalid colour for {key}"));
        let number = |min: f32, max: f32| {
            if value.starts_with('+') {
                return Err("Relative sizes are unsupported".into());
            }
            let raw = if max > 1. { value.strip_suffix("px").unwrap_or(value) } else { value };
            raw.parse::<f32>().ok().filter(|v| (min..=max).contains(v)).ok_or_else(|| format!("Expected {key} between {min} and {max}"))
        };
        let prop = match key {
            "color" => Color(color()?),
            "width" => Width(number(0., 64.)?),
            "opacity" => Opacity(number(0., 1.)?),
            "casing-color" => CasingColor(color()?),
            "casing-width" => CasingWidth(number(0., 32.)?),
            "dashes" => Dashes(dashes(value)?),
            "z-index" => ZIndex(value.parse().ok().filter(|v| (-100.0..=100.).contains(v)).ok_or("Expected z-index between -100 and 100")?),
            "fill-color" => FillColor(color()?),
            "fill-opacity" => FillOpacity(number(0., 1.)?),
            "symbol-fill-color" => SymbolColor(color()?),
            "symbol-size" => SymbolSize(number(1., 64.)?),
            "symbol-stroke-color" => SymbolStroke(color()?),
            "symbol-stroke-width" => SymbolWidth(number(0., 16.)?),
            "symbol-shape" => SymbolShape(match value {
                "circle" => Symbol::Circle,
                "square" => Symbol::Square,
                "triangle" => Symbol::Triangle,
                _ => return Err("Expected circle, square or triangle".into()),
            }),
            "text-color" => TextColor(color()?),
            "text-halo-color" => HaloColor(color()?),
            "text-halo-radius" => HaloRadius(number(0., 8.)?),
            "font-size" => FontSize(number(6., 48.)?),
            _ => return Err(format!("Unsupported property {key}")),
        };
        self.0 = &self.0[end..];
        Ok(prop)
    }
}

/// `none`, or up to eight lengths separated by commas. An odd count is used twice over, as CSS
/// does, so what is drawn and what is left out alternate.
fn dashes(value: &str) -> Result<Vec<f32>, String> {
    const WRONG: &str = "Expected dashes: none, or up to 8 lengths between 1 and 64";
    if value == "none" {
        return Ok(Vec::new());
    }
    let mut lengths = Vec::new();
    for part in value.split(',') {
        let length = part.trim().parse::<f32>().ok().filter(|v| (1. ..=64.).contains(v)).ok_or(WRONG)?;
        if lengths.len() >= 8 {
            return Err(WRONG.into());
        }
        lengths.push(length);
    }
    if lengths.len() % 2 == 1 {
        lengths.extend_from_within(..);
    }
    Ok(lengths)
}
