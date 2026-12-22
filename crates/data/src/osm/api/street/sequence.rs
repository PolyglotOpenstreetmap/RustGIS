//! Follow provider ordering without treating a gap in spatial search results as one step.
use super::{MAP_FIELDS, Photo, Provider, Value};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Earlier,
    Later,
}

/// The Mapillary sequence directory is shared with the worker, never persisted.
#[derive(Clone, Default)]
pub struct Sequence {
    group: String,
    ids: Arc<Vec<String>>,
}

fn valid(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn links(item: &Value) -> [Option<String>; 2] {
    ["prev", "next"].map(|rel| {
        let group = item["collection"].as_str()?;
        let prefix = format!("https://api.panoramax.xyz/api/collections/{group}/items/");
        let link = item["links"].as_array()?.iter().find(|l| l["rel"] == rel)?;
        let id = link["href"].as_str()?.strip_prefix(&prefix)?;
        (valid(group) && valid(id) && item["id"] != id).then(|| id.to_owned())
    })
}

impl Photo {
    pub fn can_step(&self, direction: Direction) -> bool {
        self.sequence.is_some() && (self.provider == Provider::Mapillary || self.adjacent[direction as usize].is_some())
    }
}

impl Sequence {
    fn directory(group: &str, root: &Value) -> Result<Self, String> {
        let rows = root["data"].as_array().ok_or("Missing sequence directory")?;
        if rows.len() > 50_000 || root["paging"]["next"].is_string() {
            return Err("Incomplete or oversized sequence directory".into());
        }
        let ids = rows
            .iter()
            .map(|row| row["id"].as_str().filter(|s| valid(s)).map(str::to_owned).ok_or("Invalid sequence entry"))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self { group: group.to_owned(), ids: Arc::new(ids) })
    }

    /// None means that the directory has to be loaded. An error leaves the current selection intact.
    fn target<'a>(&'a self, photo: &'a Photo, direction: Direction) -> Result<Option<&'a str>, String> {
        let (group, _) = photo.sequence.as_ref().ok_or("Missing sequence")?;
        if !valid(group) {
            return Err("Invalid sequence identifier".into());
        }
        let id = match photo.provider {
            Provider::Panoramax => photo.adjacent[direction as usize].as_deref(),
            Provider::Mapillary => {
                if group != &self.group {
                    return Ok(None);
                }
                let at = self.ids.iter().position(|id| id == &photo.id).ok_or("Photo missing from sequence")?;
                let index = match direction {
                    Direction::Earlier => at.checked_sub(1),
                    Direction::Later => Some(at + 1),
                };
                index.and_then(|i| self.ids.get(i)).map(String::as_str)
            }
        };
        id.filter(|id| *id != photo.id).map(Some).ok_or_else(|| "No further capture in this direction".into())
    }

    pub fn loaded(&self, photos: &[Photo], index: usize, direction: Direction) -> Option<usize> {
        let current = photos.get(index)?;
        let id = self.target(current, direction).ok()??;
        photos.iter().position(|p| p.id == id && current.same_sequence(p))
    }

    pub fn step(&mut self, photo: &Photo, direction: Direction) -> Result<Photo, String> {
        self.step_with(photo, direction, |path| photo.provider.get(path))
    }

    fn step_with(
        &mut self,
        photo: &Photo,
        direction: Direction,
        mut get: impl FnMut(&str) -> Result<Vec<u8>, String>,
    ) -> Result<Photo, String> {
        let (group, _) = photo.sequence.as_ref().ok_or("Missing sequence")?;
        let provider = photo.provider;
        let id = match self.target(photo, direction) {
            Ok(Some(id)) => id,
            // A cached boundary or missing capture may be stale. Refresh once, then trust the new lookup.
            Ok(None) | Err(_) if provider == Provider::Mapillary && valid(group) => {
                *self = Self::default();
                let bytes = get(&format!("image_ids?sequence_id={group}"))?;
                *self = Self::directory(group, &serde_json::from_slice(&bytes).map_err(|_| "Invalid sequence directory")?)?;
                self.target(photo, direction)?.ok_or("Missing sequence directory")?
            }
            Err(error) => return Err(error),
            Ok(None) => return Err("Missing sequence directory".into()),
        };
        let path = match provider {
            Provider::Panoramax => format!("collections/{group}/items/{id}"),
            Provider::Mapillary => format!("{id}?fields={MAP_FIELDS}"),
        };
        let item = serde_json::from_slice(&get(&path)?).map_err(|_| "Invalid sequence response")?;
        provider.photo(&item).filter(|p| p.id == id && photo.same_sequence(p)).ok_or_else(|| "Unexpected photo or sequence".into())
    }
}

impl Photo {
    fn same_sequence(&self, other: &Photo) -> bool {
        self.provider == other.provider && self.sequence.as_ref().zip(other.sequence.as_ref()).is_some_and(|(a, b)| a.0 == b.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_panorama_links_for_the_current_collection_are_accepted() {
        let mut item = json!({"id":"b","collection":"route","links":[
            {"rel":"prev","href":"https://api.panoramax.xyz/api/collections/route/items/a"},
            {"rel":"next","href":"https://api.panoramax.xyz/api/collections/other/items/c"}
        ]});
        assert_eq!(links(&item), [Some("a".into()), None]);
        for bad in [
            "https://example.org/a",
            "https://api.panoramax.xyz/api/collections/route/items/b",
            "https://api.panoramax.xyz/api/collections/route/items/a?query",
        ] {
            item["links"][0]["href"] = json!(bad);
            assert_eq!(links(&item), [None, None]);
        }
    }

    #[test]
    fn directory_order_beats_distance_and_skips_no_missing_frame() -> Result<(), String> {
        let photos = Provider::Mapillary.parse(
            br#"{"data":[
          {"id":"3","sequence":"s","captured_at":33,"geometry":{"coordinates":[0,0]},"thumb_1024_url":"https://example.org/a"},
          {"id":"1","sequence":"s","captured_at":11,"geometry":{"coordinates":[1,1]},"thumb_1024_url":"https://example.org/b"}
        ]}"#,
            0.,
            0.,
        )?;
        let seq = Sequence::directory("s", &json!({"data":[{"id":"1"},{"id":"2"},{"id":"3"}]}))?;
        assert_eq!(seq.target(&photos[0], Direction::Earlier)?, Some("2"));
        assert_eq!(seq.loaded(&photos, 0, Direction::Earlier), None);
        assert!(seq.target(&photos[0], Direction::Later).is_err());
        assert!(seq.target(&photos[1], Direction::Earlier).is_err());
        let seq = Sequence::directory("s", &json!({"data":[{"id":"1"},{"id":"3"}]}))?;
        assert_eq!(seq.loaded(&photos, 1, Direction::Later), Some(0));
        assert_eq!(seq.loaded(&photos, 0, Direction::Earlier), Some(1));
        assert!(Sequence::directory("s", &json!({"data":[{"id":"../x"}]})).is_err());
        assert!(Sequence::directory("s", &json!({"data":[],"paging":{"next":"more"}})).is_err());
        Ok(())
    }
    #[test]
    fn refreshes_stale_mapillary_directory_once_before_reporting_a_boundary() -> Result<(), String> {
        let item = |id: &str| json!({"id":id,"sequence":"s","captured_at":11,"geometry":{"coordinates":[1,1]},"thumb_1024_url":"https://example.org/a"});
        let photo = Provider::Mapillary.photo(&item("2")).ok_or("Invalid fixture")?;
        for (ids, expected) in [(vec!["1"], 1), (vec!["1", "2"], 1), (vec!["2", "3"], 0)] {
            let rows: Vec<_> = ids.iter().map(|id| json!({"id":id})).collect();
            let mut seq = Sequence::directory("s", &json!({"data":rows}))?;
            let mut refreshes = 0;
            let next = seq.step_with(&photo, Direction::Later, |path| {
                if path == "image_ids?sequence_id=s" {
                    refreshes += 1;
                    Ok(br#"{"data":[{"id":"2"},{"id":"3"}]}"#.to_vec())
                } else {
                    assert!(path.starts_with("3?fields="));
                    Ok(item("3").to_string().into_bytes())
                }
            })?;
            assert_eq!(next.id, "3");
            assert_eq!(refreshes, expected);
        }
        let mut seq = Sequence::directory("s", &json!({"data":[{"id":"2"}]}))?;
        let mut requests = 0;
        let result = seq.step_with(&photo, Direction::Earlier, |path| {
            assert_eq!(path, "image_ids?sequence_id=s");
            requests += 1;
            Ok(br#"{"data":[{"id":"2"}]}"#.to_vec())
        });
        assert_eq!(requests, 1);
        assert_eq!(result.err().as_deref(), Some("No further capture in this direction"));
        Ok(())
    }
}
