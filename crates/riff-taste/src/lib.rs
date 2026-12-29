//! The taste of a listener, on their own computer: what was heard, where and when, and what lies around each song.
//! Plain values and pure functions: no network, no file, no clock (`tests/pure.rs` keeps it so).

#![forbid(unsafe_code)]

mod listen;
mod song;

pub use listen::{Device, DeviceId, DeviceKind, End, Listen, Moment, Origin, Source, Total};
pub use song::{MAX_NEIGHBOURS, Page, Song, SongId, Video};
