//! Native Riff application, built with iced.

pub mod account_worker;
pub mod app;
pub mod audio_prefs;
pub mod audio_sub;
pub mod backend;
pub mod backups;
pub mod bench;
pub mod code_editor;
pub mod code_highlight;
pub mod core_sub;
pub mod crash;
pub mod daily_mixes;
pub mod download_ui;
pub mod hls;
pub mod i18n;
pub mod images;
pub mod import_flow;
pub mod import_report;
pub mod jam;
pub mod languages;
pub mod library;
pub mod list_actions;
pub mod listen_months;
pub mod listen_stats;
pub mod lyrics;
pub mod manage;
pub mod migrate;
pub mod motion;
pub mod player;
pub mod plugins;
pub mod prefs;
pub mod prefs_visual;
pub mod resume;
pub mod screens;
pub mod search_results;
pub mod settings;
pub mod song_mixes;
pub mod splash;
pub mod stream;
pub mod system;
pub mod theme;
pub mod theme_editor;
pub mod track_sort;
pub mod track_sound;
pub mod ui;
pub mod ui_ids;
pub mod update;
pub mod user_data;
pub mod visuals;
pub mod widgets;
pub mod window;
pub mod ytm_sync;

#[cfg(test)]
#[path = "../tests/support/temp.rs"]
mod test_temp;
