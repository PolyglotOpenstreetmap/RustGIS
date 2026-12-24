//! OpenStreetMap editing, sessions, downloads and uploads.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(not(target_arch = "wasm32"))]
pub mod api;
pub mod edit;
pub mod mapcss;
pub mod presets;
