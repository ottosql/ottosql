//! OttoSQL: a cross-platform database client. This crate holds the connect
//! screen and a first workspace (tables and the data grid); `FEATURES.md` is
//! the map of what comes next.

/// The app's name, as people read it, and its program file's. The package and the
/// settings folder use `ottosql`.
pub const APP_NAME: &str = "OttoSQL";

pub mod ai;
pub mod app;
pub mod db;
pub mod editor;
pub mod export;
pub mod feature_font_debug;
pub mod font_colors;
pub mod fonts;
pub mod grid;
pub mod history;
pub mod import;
pub mod last_session;
pub mod library;
pub mod menu;
pub mod model;
pub mod notices;
pub mod quit_hook;
pub mod sample;
pub mod secrets;
pub mod settings;
pub mod theme;
pub mod vault;
pub mod widgets;
pub mod workspace;

pub use app::ConnectApp;
