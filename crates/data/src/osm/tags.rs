//! Tag previews leave source objects and edit markers untouched until commit.
use super::model::Object;

/// Replace the unique occurrence in place, append a new key, or remove it with
/// `None`. An empty value is distinct from removal.
pub fn set_tag(object: &Object, key: &str, value: Option<&str>) -> Result<Object, String> {
    preview(object, key, value, false)
}

/// Explicitly collapse duplicate occurrences into a chosen value at the first
/// occurrence, or remove all occurrences with `None`. Reject non-duplicate keys.
pub fn resolve_duplicates(object: &Object, key: &str, value: Option<&str>) -> Result<Object, String> {
    preview(object, key, value, true)
}

/// Whether text contains only characters allowed in OSM XML.
pub fn valid_text(text: &str) -> bool {
    !text.chars().any(|c| matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}'))
}

fn preview(object: &Object, key: &str, value: Option<&str>, resolve: bool) -> Result<Object, String> {
    let count = object.tags.iter().filter(|(k, _)| k == key).count();
    match (count > 1, resolve) {
        (true, false) => return Err(format!("Tag {key:?} occurs {count} times. Resolve duplicates explicitly.")),
        (false, true) => return Err(format!("Tag {key:?} has no duplicates.")),
        _ => {}
    }
    if let Some(text) = value {
        if key.is_empty() {
            return Err("A tag needs a key.".into());
        }
        if !valid_text(key) || !valid_text(text) {
            return Err("The tag contains a character that OSM XML cannot represent.".into());
        }
    }
    let mut result = object.clone();
    let mut replacement = value;
    result.tags.retain_mut(|(k, v)| {
        if k != key {
            return true;
        }
        if let Some(text) = replacement.take() {
            *v = text.to_owned();
            return true;
        }
        false
    });
    if let Some(text) = replacement {
        result.tags.push((key.to_owned(), text.to_owned()));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::super::model::Element;
    use super::*;

    fn sample() -> Object {
        Object {
            element: Element::Way { id: 1, nodes: vec![] },
            tags: vec![("name".into(), "Liège".into()), ("x".into(), "a".into()), ("name".into(), "Luik".into())],
            metadata: Default::default(),
        }
    }

    #[test]
    fn ambiguous_edits_require_resolution() -> Result<(), String> {
        let obj = sample();
        assert!(set_tag(&obj, "name", Some("new")).is_err());
        assert!(set_tag(&obj, "name", None).is_err());
        assert!(resolve_duplicates(&obj, "x", None).is_err());
        let chosen = resolve_duplicates(&obj, "name", Some("Luik"))?;
        assert_eq!(chosen.tags, [("name".into(), "Luik".into()), ("x".into(), "a".into())]);
        assert_eq!(resolve_duplicates(&obj, "name", None)?.tags, [("x".into(), "a".into())]);
        assert_eq!(obj, sample());
        Ok(())
    }

    #[test]
    fn unique_edits_preserve_unrelated_duplicates() -> Result<(), String> {
        let obj = sample();
        let changed = set_tag(&obj, "x", Some(""))?;
        let mut expected = sample();
        expected.tags[1].1.clear();
        assert_eq!(changed, expected);
        let added = set_tag(&obj, "ref", Some("12"))?;
        assert_eq!(added.tags.last(), Some(&("ref".into(), "12".into())));
        assert_eq!(set_tag(&added, "ref", None)?, obj);
        assert!(set_tag(&obj, "", Some("bad")).is_err());
        assert!(set_tag(&obj, "x", Some("\0")).is_err());
        Ok(())
    }
}
