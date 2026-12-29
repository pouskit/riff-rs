//! Network integration tests of the core: `discovery` and `services`, without a real network.
//!
//! Each `Core` receives a replay transport. Three regimes: recorded fixtures (`tests/fixtures/http`), no
//! fixture (simulated unavailable network) and responses handwritten by the test (`common::core_http_500`,
//! `common::core_hand_written`).

#[path = "../support/temp.rs"]
mod temp;

mod common;
mod discovery;
mod family;
mod lastfm;
mod lyrics;
mod neighbours;
mod others;
mod playback;
mod playlist;
mod radio;
mod search;
mod soundcloud;
mod takeout;
mod translate;
mod wrong_track;
mod ytm_explore;
mod ytm_pages;
mod ytm_search;
