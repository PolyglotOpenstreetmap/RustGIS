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
        let (group, _) = photo.sequence.as_ref().ok_or("Missing sequence")?;
        let provider = photo.provider;
        if self.target(photo, direction)?.is_none() {
            let bytes = provider.get(&format!("image_ids?sequence_id={group}"))?;
            *self = Self::directory(group, &serde_json::from_slice(&bytes).map_err(|_| "Invalid sequence directory")?)?;
        }
        let id = self.target(photo, direction)?.ok_or("Missing sequence directory")?;
        let path = match provider {
            Provider::Panoramax => format!("collections/{group}/items/{id}"),
            Provider::Mapillary => format!("{id}?fields={MAP_FIELDS}"),
        };
        let item = serde_json::from_slice(&provider.get(&path)?).map_err(|_| "Invalid sequence response")?;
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
}
