//! Optional native cache for the anonymous raster requests of one render.
//! Bounded direct-mapped slots, no raw URLs or credentials on disk.
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    collections::HashMap,
    io::Read,
    path::PathBuf,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use ureq::http::HeaderMap;

thread_local! { static ENABLED:Cell<bool>=const {Cell::new(false)}; }
type Key = [u8; 32];
static QUEUED: LazyLock<Mutex<HashMap<Key, Instant>>> = LazyLock::new(Default::default);
const LIMIT: usize = 512 * 1024;

/// Scope permission to requests made while rendering an opted-in imagery layer.
pub fn with_imagery_cache<T>(enabled: bool, render: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ENABLED.set(self.0);
        }
    }
    let _reset = Restore(ENABLED.replace(enabled));
    render()
}

// The native worker can start after this frame. Only hand off the address digest.
pub(super) fn queue(url: &str) {
    if !ENABLED.get() || !url.starts_with("rustgis-anonymous:https://") {
        return;
    }
    if let Ok(mut pending) = QUEUED.lock() {
        if pending.len() >= 4096 {
            pending.retain(|_, t| t.elapsed() < Duration::from_secs(60));
        }
        if pending.len() < 4096 {
            pending.insert(Sha256::digest(url).into(), Instant::now());
        }
    }
}
pub(super) struct Slot {
    path: PathBuf,
    key: Key,
}
pub(super) fn take(url: &str) -> Option<Slot> {
    if !url.starts_with("rustgis-anonymous:https://") {
        return None;
    }
    let key: Key = Sha256::digest(url).into();
    if QUEUED.lock().ok()?.remove(&key)?.elapsed() > Duration::from_secs(60) {
        return None;
    }
    let index = u16::from_be_bytes([key[0], key[1]]) % 1024;
    let path = rustgis_data::dirs::cache_dir()?.join("osm-imagery/tiles").join(index.to_string());
    Some(Slot { path, key })
}
fn now() -> Option<u64> {
    Some(SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs())
}

/// The seconds an answer stays fresh, `elapsed` after it was asked for: the time it took to arrive
/// counts towards its age, a part of a second as a whole one.
fn lifetime(headers: &HeaderMap, elapsed: Duration) -> Option<u64> {
    if headers.contains_key("vary") || headers.contains_key("set-cookie") || headers.contains_key("pragma") {
        return None;
    }
    let mut public = false;
    let mut age = None;
    for field in headers.get_all("cache-control") {
        for raw in field.to_str().ok()?.split(',') {
            let token = raw.trim().to_ascii_lowercase();
            match token.as_str() {
                "public" => public = true,
                "immutable" | "must-revalidate" => {}
                _ if age.is_none() && token.starts_with("max-age=") => age = Some(token[8..].parse::<u64>().ok()?),
                _ => return None,
            }
        }
    }
    let spent = match headers.get("age") {
        Some(v) => v.to_str().ok()?.parse().ok()?,
        None => 0,
    };
    let taken = elapsed.as_secs().saturating_add(u64::from(elapsed.subsec_nanos() > 0));
    public.then_some(age?.saturating_sub(spent).saturating_sub(taken).min(86400)).filter(|n| *n > 0)
}
impl Slot {
    pub(super) fn read(&self) -> Option<Vec<u8>> {
        let mut f = std::fs::File::open(&self.path).ok()?;
        let mut header = [0; 40];
        f.read_exact(&mut header).ok()?;
        let expires = u64::from_be_bytes(header[32..].try_into().ok()?);
        if header[..32] != self.key || expires <= now()? {
            return None;
        }
        let mut bytes = Vec::new();
        f.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
        (!bytes.is_empty() && bytes.len() <= LIMIT).then_some(bytes)
    }
    /// Keeps `bytes`, read in full `elapsed` after they were asked for, while they stay fresh.
    pub(super) fn save(&self, headers: &HeaderMap, bytes: &[u8], elapsed: Duration) -> Option<()> {
        if bytes.is_empty() || bytes.len() > LIMIT {
            return None;
        }
        let expires = now()?.checked_add(lifetime(headers, elapsed)?)?;
        let mut buf = self.key.to_vec();
        buf.extend_from_slice(&expires.to_be_bytes());
        buf.extend_from_slice(bytes);
        std::fs::create_dir_all(self.path.parent()?).ok()?;
        rustgis_data::io::replace_atomic(&self.path, &buf).ok()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disk_slots_check_identity_expiration_and_permission() -> Result<(), String> {
        let url = "rustgis-anonymous:https://example.invalid/12/3/4.png";
        with_imagery_cache(false, || queue(url));
        assert!(take(url).is_none());
        with_imagery_cache(true, || queue(url));
        let key: Key = Sha256::digest(url).into();
        assert!(QUEUED.lock().map_err(|e| e.to_string())?.remove(&key).is_some());
        let path = std::env::temp_dir().join(format!(
            "rustgis-tile-{}-{}.test",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_nanos()
        ));
        let mut slot = Slot { path, key };
        let mut h = HeaderMap::new();
        assert!(slot.save(&h, b"private", Duration::ZERO).is_none());
        h.insert("cache-control", "public, max-age=60".parse().unwrap());
        // Stale by the time it was read: nothing is written.
        assert!(slot.save(&h, b"tile", Duration::from_secs(60)).is_none() && !slot.path.exists());
        slot.save(&h, b"tile", Duration::from_secs(5)).ok_or("tile write")?;
        assert_eq!(slot.read().as_deref(), Some(b"tile".as_slice()));
        slot.key[0] ^= 1;
        assert!(slot.read().is_none());
        let mut expired = slot.key.to_vec();
        expired.extend_from_slice(&0u64.to_be_bytes());
        expired.push(42);
        std::fs::write(&slot.path, expired).map_err(|e| e.to_string())?;
        assert!(slot.read().is_none());
        std::fs::remove_file(slot.path).map_err(|e| e.to_string())
    }

    #[test]
    fn only_explicitly_public_fresh_tiles() {
        let mut h = HeaderMap::new();
        for policy in
            ["private, max-age=60", "public, no-store, max-age=60", "max-age=60", "public, max-age=0", "public, max-age=30, no-cache"]
        {
            h.insert("cache-control", ureq::http::HeaderValue::from_static(policy));
            assert_eq!(lifetime(&h, Duration::ZERO), None);
        }
        h.insert("cache-control", "public, max-age=60".parse().unwrap());
        h.insert("age", "15".parse().unwrap());
        assert_eq!(lifetime(&h, Duration::ZERO), Some(45));
        assert_eq!(lifetime(&h, Duration::from_millis(9_500)), Some(35));
        assert_eq!(lifetime(&h, Duration::from_secs(45)), None);
        h.insert("vary", "Authorization".parse().unwrap());
        assert_eq!(lifetime(&h, Duration::ZERO), None);
    }
}
