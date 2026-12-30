//! Base components: visible keyboard focus, Tab, Enter, Space and Escape on each.

pub mod button;
pub mod cover_textures;
pub mod dialog;
pub mod focus;
pub mod hover;
pub mod inert;
pub mod list;
pub mod list_focus;
pub mod menu;
pub mod paged_row;
pub mod reveal;
pub mod scroll_memory;
pub mod spinner;
pub mod text_field;
pub mod ticker;
pub mod toast;
pub mod touch;
pub mod view_transition;
pub mod wheel;

/// Container of the open overlay (menu or dialog): Tab stays trapped in it.
pub const OVERLAY_ID: &str = "riff-overlay";
