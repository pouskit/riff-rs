//! Corrode music business logic, without HTTP.

/// Product name displayed to listeners.
pub const APP_NAME: &str = "Corrode music";

pub mod adopt;
pub mod config;
pub mod cookie_jar;
pub mod core;
pub mod covers;
pub mod discord;
pub mod discovery;
pub mod dispatch;
pub mod error;
pub mod events;
pub mod import_files;
pub mod library;
pub mod local_media;
pub mod logging;
pub mod maintenance;
pub mod models;
pub mod net;
pub mod os;
pub mod paths;
pub mod persist;
pub mod privacy;
pub mod releases;
pub mod reply;
pub mod secrets;
pub mod services;
pub mod storage;
pub mod themes;
pub mod util;

#[cfg(test)]
#[path = "../tests/support/temp.rs"]
mod test_temp;
