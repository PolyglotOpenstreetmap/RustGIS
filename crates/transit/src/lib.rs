//! Public transport routes in OpenStreetMap: what is wrong with one and how to put it right.
//! It reads a snapshot and proposes ordinary edits. See doc/PTCHECKS.md.
pub mod beside;
pub mod check;
pub mod edge;
pub mod extra;
mod leg;
pub mod line;
mod missing;
mod order;
pub mod piece;
pub mod position;
pub mod roundabout;
pub mod stop;
pub mod travel;
