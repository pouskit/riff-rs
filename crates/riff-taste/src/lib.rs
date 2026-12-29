//! The taste of a listener, on their own computer: what was heard, where and when, and what lies around each song.
//! Plain values and pure functions: no network, no file, no clock (`tests/pure.rs` keeps it so).

#![forbid(unsafe_code)]

mod card;
mod engine;
mod facts;
mod fresh;
mod guests;
mod habits;
mod learn;
mod list;
mod listen;
mod mixes;
mod same;
mod score;
mod song;
mod state;
mod worlds;
mod worth;

pub use engine::Engine;
pub use facts::{Facts, Now, Owned, Pick, Usage, Why, WorldId};
pub use habits::Routine;

pub use list::spread;
pub use listen::{Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, Source, Total};
pub use mixes::{Mixes, WorldMix};
pub use score::{Signal, Weights};
pub use song::{MAX_NEIGHBOURS, Page, Song, SongId, Video};
