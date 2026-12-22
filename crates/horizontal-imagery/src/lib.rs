//! Street-level imagery providers, sequences and panorama viewer.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(all(feature = "egui", not(target_arch = "wasm32")))]
mod panorama;
#[cfg(not(target_arch = "wasm32"))]
pub mod street;
#[cfg(all(feature = "egui", not(target_arch = "wasm32")))]
pub mod viewer;
