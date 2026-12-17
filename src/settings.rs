//! App settings, persisted as `settings.json` beside the connection library:
//! the theme, the interface's fonts and size, the fonts of the data table and
//! the query editor, how query tabs run SQL, the AI panel's settings, and
//! what the app opens with.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use egui::ThemePreference;
use serde::{Deserialize, Serialize};

use crate::ai::{Provider, provider};

/// Which look the app uses: the OS's, or always light or dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub const ALL: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Light, ThemeChoice::Dark];

    pub fn label(self) -> &'static str {
        match self {
            ThemeChoice::System => "System",
            ThemeChoice::Light => "Light",
            ThemeChoice::Dark => "Dark",
        }
    }

    pub fn preference(self) -> ThemePreference {
        match self {
            ThemeChoice::System => ThemePreference::System,
            ThemeChoice::Light => ThemePreference::Light,
            ThemeChoice::Dark => ThemePreference::Dark,
        }
    }
}

/// How tall the data table's rows are for its font size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Density {
    Compact,
    #[default]
    Regular,
    Roomy,
}

impl Density {
    pub const ALL: [Density; 3] = [Density::Compact, Density::Regular, Density::Roomy];

    pub fn label(self) -> &'static str {
        match self {
            Density::Compact => "Compact",
            Density::Regular => "Regular",
            Density::Roomy => "Roomy",
        }
    }

    /// Height over the font size: Regular at 12.5 pt is the original 28-point row.
    fn extra(self) -> f32 {
        match self {
            Density::Compact => 11.0,
            Density::Regular => 15.5,
            Density::Roomy => 21.0,
        }
    }
}

/// How the data table draws cell values, in table tabs and query results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableText {
    pub font: String,
    pub size: f32,
    /// 400 (Regular) to 600 (SemiBold); drawn in the closest weight the font has.
    pub weight: u16,
    pub density: Density,
    /// Draw numbers in the editor's monospaced font when the table's font
    /// isn't monospaced, so digits line up down a column.
    pub mono_numbers: bool,
    /// Show each column's type beside its name in the header.
    pub column_types: bool,
    /// Shade every other row.
    pub row_stripes: bool,
}

impl TableText {
    pub const SIZES: RangeInclusive<f32> = 10.0..=18.0;

    pub fn row_height(&self) -> f32 {
        (self.size + self.density.extra()).round()
    }
}

impl Default for TableText {
    fn default() -> Self {
        Self {
            font: "Inter".into(),
            size: 12.5,
            weight: 400,
            density: Density::Regular,
            mono_numbers: true,
            column_types: true,
            row_stripes: true,
        }
    }
}

/// How the query editor draws SQL. Only monospaced fonts are offered.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditorText {
    pub font: String,
    pub size: f32,
    /// As for [`TableText::weight`].
    pub weight: u16,
}

impl EditorText {
    pub const SIZES: RangeInclusive<f32> = 10.0..=24.0;
}

/// Fonts the app came with once and no longer does: Geist and Geist Mono
/// until 2026-11-13 (Lilex took Geist Mono's place). IBM Plex Sans and Mono,
/// gone from 2026-11-05, came back that day.
const RETIRED_FONTS: [&str; 2] = ["Geist", "Geist Mono"];

impl Default for EditorText {
    fn default() -> Self {
        // Lilex since 2026-11-13; JetBrains Mono, still the labels', before.
        Self { font: "Lilex".into(), size: 12.5, weight: 400 }
    }
}

/// How big the interface is drawn: every size in it, together, so the status
/// bar stays smaller than the tables list (proposal 16, decided 2026-10-29).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InterfaceSize {
    Small,
    #[default]
    Medium,
    Large,
    ExtraLarge,
}

impl InterfaceSize {
    pub const ALL: [InterfaceSize; 4] =
        [InterfaceSize::Small, InterfaceSize::Medium, InterfaceSize::Large, InterfaceSize::ExtraLarge];

    pub fn label(self) -> &'static str {
        match self {
            InterfaceSize::Small => "Small",
            InterfaceSize::Medium => "Medium",
            InterfaceSize::Large => "Large",
            InterfaceSize::ExtraLarge => "Extra large",
        }
    }

    /// Every size in the interface is multiplied by this; Medium is as it was.
    pub fn scale(self) -> f32 {
        match self {
            InterfaceSize::Small => 0.9,
            InterfaceSize::Medium => 1.0,
            InterfaceSize::Large => 1.1,
            InterfaceSize::ExtraLarge => 1.25,
        }
    }
}

/// The interface's own text: everything that isn't data or SQL (proposal 16).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InterfaceText {
    pub font: String,
    /// Headings in capitals, row counts, column types. Monospaced fonts only.
    pub labels: String,
    pub size: InterfaceSize,
}

impl Default for InterfaceText {
    fn default() -> Self {
        Self { font: "Inter".into(), labels: "JetBrains Mono".into(), size: InterfaceSize::Medium }
    }
}

/// Font weights a setting may hold: Regular to SemiBold (decided 2026-10-25).
pub const WEIGHTS: RangeInclusive<u16> = 400..=600;

/// How query tabs run SQL. Data windows read and change these through the
/// egui context ([`running`], [`set_running`]); the app saves them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Running {
    /// The row limit new query tabs start with: the last one picked.
    pub row_limit: RowLimit,
    /// The rows per page new table tabs start with: the last one picked.
    pub page_size: RowLimit,
    /// Ask before running SQL that changes data on Staging and Prod.
    pub confirm_writes: bool,
}

impl Default for Running {
    fn default() -> Self {
        Self { row_limit: RowLimit::default(), page_size: RowLimit::default(), confirm_writes: true }
    }
}

/// How many rows a query brings back: `None` for no limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RowLimit(pub Option<usize>);

impl RowLimit {
    pub const CHOICES: [RowLimit; 8] = [
        RowLimit(Some(100)),
        RowLimit(Some(500)),
        RowLimit(Some(1_000)),
        RowLimit(Some(5_000)),
        RowLimit(Some(10_000)),
        RowLimit(Some(50_000)),
        RowLimit(Some(100_000)),
        RowLimit(None),
    ];
}

impl Default for RowLimit {
    fn default() -> Self {
        RowLimit(Some(1_000))
    }
}

/// The AI panel (REQUIREMENTS.md AI-9). The API keys are kept apart, in
/// `ai-keys.json`; see [`crate::ai::keys`]. Shared through the egui context
/// like [`Running`]: [`ai`], [`set_ai`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ai {
    pub provider: Provider,
    /// The model picked for each provider, by the id its API uses.
    pub models: BTreeMap<Provider, String>,
    /// The address of each provider's custom endpoint, where it has one. Only
    /// addresses that pass [`provider::Address`] get here, so nothing secret does.
    pub endpoints: BTreeMap<Provider, String>,
    /// The model picked at each custom endpoint, apart from the provider's own.
    pub endpoint_models: BTreeMap<Provider, String>,
    /// Let OttoSQL run EXPLAIN on the SQL a question is about, and send the plan.
    pub explain: bool,
    /// The panel runs the full height of the query tab, beside the results
    /// too, rather than only beside the editor. On by default (decided
    /// 2026-10-25).
    pub full_height: bool,
}

impl Default for Ai {
    fn default() -> Self {
        Self {
            provider: Provider::default(),
            models: BTreeMap::new(),
            endpoints: BTreeMap::new(),
            endpoint_models: BTreeMap::new(),
            explain: true,
            full_height: true,
        }
    }
}

impl Ai {
    /// The address to ask instead of the provider's own, if it has one.
    pub fn endpoint(&self) -> Option<&str> {
        let address = self.endpoints.get(&self.provider)?;
        (self.provider.takes_endpoint() && provider::Address::of(address).usable())
            .then_some(address.as_str())
    }

    /// The model to ask: the one picked for the provider, or its default; at
    /// a custom endpoint, the one picked or typed there.
    pub fn model(&self) -> Option<String> {
        if self.endpoint().is_some() {
            let typed = self.endpoint_models.get(&self.provider)?.trim();
            return (!typed.is_empty()).then(|| typed.to_owned());
        }
        self.models.get(&self.provider).cloned().or_else(|| provider::default_model(self.provider))
    }
}

fn ai_id() -> egui::Id {
    egui::Id::unique("ottosql-ai-settings")
}

/// The AI panel's settings, as last set.
pub fn ai(ctx: &egui::Context) -> Ai {
    ctx.data(|d| d.get_temp::<Ai>(ai_id())).unwrap_or_default()
}

pub fn set_ai(ctx: &egui::Context, ai: Ai) {
    ctx.data_mut(|d| d.insert_temp(ai_id(), ai));
}

fn running_id() -> egui::Id {
    egui::Id::unique("ottosql-running")
}

/// How query tabs run SQL, as last set.
pub fn running(ctx: &egui::Context) -> Running {
    ctx.data(|d| d.get_temp::<Running>(running_id())).unwrap_or_default()
}

pub fn set_running(ctx: &egui::Context, running: Running) {
    ctx.data_mut(|d| d.insert_temp(running_id(), running));
}

fn structure_tabs_id() -> egui::Id {
    egui::Id::unique("ottosql-structure-tabs")
}

/// Whether the structure view shows its sections as tabs rather than a list,
/// for every table, as last set.
pub fn structure_tabs(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(structure_tabs_id())).unwrap_or_default()
}

pub fn set_structure_tabs(ctx: &egui::Context, tabs: bool) {
    ctx.data_mut(|d| d.insert_temp(structure_tabs_id(), tabs));
}

fn row_side_by_side_id() -> egui::Id {
    egui::Id::unique("ottosql-row-side-by-side")
}

/// Whether the row panel puts names beside values rather than over them,
/// for every table, as last set; beside them until Stacked is picked.
pub fn row_side_by_side(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(row_side_by_side_id())).unwrap_or(true)
}

pub fn set_row_side_by_side(ctx: &egui::Context, side_by_side: bool) {
    ctx.data_mut(|d| d.insert_temp(row_side_by_side_id(), side_by_side));
}

/// The file's shape. Missing keys take their defaults, so older files load.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct SettingsFile {
    theme: ThemeChoice,
    interface: InterfaceText,
    table: TableText,
    editor: EditorText,
    running: Running,
    ai: Ai,
    font_colors: bool,
    settings_window: Option<[f32; 2]>,
    structure_tabs: bool,
    #[serde(default = "side_by_side")]
    row_side_by_side: bool,
    startup: Startup,
    history: HistorySettings,
}

fn side_by_side() -> bool {
    true
}

pub struct Settings {
    /// Where they're saved; `None` keeps them in memory (tests).
    path: Option<PathBuf>,
    pub theme: ThemeChoice,
    pub interface: InterfaceText,
    pub table: TableText,
    pub editor: EditorText,
    pub running: Running,
    pub ai: Ai,
    /// Text colored by the font setting it comes from, to tell them apart
    /// while fonts are tried out; off by default (see `font_colors`).
    pub font_colors: bool,
    /// The Settings window's size as last left, in points; `None` for its
    /// first size.
    pub settings_window: Option<[f32; 2]>,
    /// The structure view's sections as tabs rather than a list.
    pub structure_tabs: bool,
    /// The row panel's names beside its values rather than over them; on
    /// until Stacked is picked.
    pub row_side_by_side: bool,
    pub startup: Startup,
    pub history: HistorySettings,
}

/// What history keeps for one environment (QRY-15).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Keep {
    /// What query tabs run, and what Commit and Import run.
    #[default]
    Everything,
    /// What Commit and Import run alone: a record of what changed.
    ChangesOnly,
    Nothing,
}

impl Keep {
    pub const ALL: [Keep; 3] = [Keep::Everything, Keep::ChangesOnly, Keep::Nothing];

    pub fn label(self) -> &'static str {
        match self {
            Keep::Everything => "Everything",
            Keep::ChangesOnly => "Changes only",
            Keep::Nothing => "Nothing",
        }
    }
}

/// How long history keeps a run (QRY-15).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeepFor {
    #[serde(rename = "1-month")]
    Month,
    #[serde(rename = "3-months")]
    ThreeMonths,
    #[serde(rename = "1-year")]
    Year,
    #[default]
    #[serde(rename = "forever")]
    Forever,
}

impl KeepFor {
    pub const ALL: [KeepFor; 4] = [KeepFor::Month, KeepFor::ThreeMonths, KeepFor::Year, KeepFor::Forever];

    pub fn label(self) -> &'static str {
        match self {
            KeepFor::Month => "1 month",
            KeepFor::ThreeMonths => "3 months",
            KeepFor::Year => "1 year",
            KeepFor::Forever => "Forever",
        }
    }

    /// Runs older than this many days go; `None` keeps them.
    pub fn days(self) -> Option<u32> {
        match self {
            KeepFor::Month => Some(31),
            KeepFor::ThreeMonths => Some(92),
            KeepFor::Year => Some(366),
            KeepFor::Forever => None,
        }
    }
}

/// What history keeps, and for how long (QRY-15, design/query-history).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HistorySettings {
    pub local: Keep,
    pub dev: Keep,
    pub staging: Keep,
    pub prod: Keep,
    /// A Commit's values kept, rather than how many changes it made.
    pub values: bool,
    pub keep_for: KeepFor,
}

impl Default for HistorySettings {
    fn default() -> Self {
        Self {
            local: Keep::Everything,
            dev: Keep::Everything,
            staging: Keep::Everything,
            // What changed on Prod, not the queries run to look around, which
            // carry its data in their WHERE clauses (2026-12-12; Everything before).
            prod: Keep::ChangesOnly,
            values: true,
            keep_for: KeepFor::Forever,
        }
    }
}

impl HistorySettings {
    pub fn keep(&self, environment: crate::model::Environment) -> Keep {
        use crate::model::Environment;
        match environment {
            Environment::Local => self.local,
            Environment::Dev => self.dev,
            Environment::Staging => self.staging,
            Environment::Prod => self.prod,
        }
    }

    pub fn keep_mut(&mut self, environment: crate::model::Environment) -> &mut Keep {
        use crate::model::Environment;
        match environment {
            Environment::Local => &mut self.local,
            Environment::Dev => &mut self.dev,
            Environment::Staging => &mut self.staging,
            Environment::Prod => &mut self.prod,
        }
    }
}

fn history_id() -> egui::Id {
    egui::Id::unique("ottosql-history-settings")
}

/// What history keeps, as last set.
pub fn history(ctx: &egui::Context) -> HistorySettings {
    ctx.data(|d| d.get_temp::<HistorySettings>(history_id())).unwrap_or_default()
}

pub fn set_history(ctx: &egui::Context, history: HistorySettings) {
    ctx.data_mut(|d| d.insert_temp(history_id(), history));
}

/// What the app opens with (WIN-8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Startup {
    /// The windows open when it last quit, rather than Connections.
    pub reopen: bool,
    /// Production connections among them connect too, rather than waiting
    /// on Connections to be connected.
    pub reconnect_production: bool,
}

impl Default for Startup {
    fn default() -> Self {
        Self { reopen: true, reconnect_production: true }
    }
}

impl Settings {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            theme: ThemeChoice::default(),
            interface: InterfaceText::default(),
            table: TableText::default(),
            editor: EditorText::default(),
            running: Running::default(),
            ai: Ai::default(),
            font_colors: false,
            settings_window: None,
            structure_tabs: false,
            row_side_by_side: true,
            startup: Startup::default(),
            history: HistorySettings::default(),
        }
    }

    /// `settings.json` in the same folder as the library file.
    pub fn beside(library: &Path) -> PathBuf {
        library.with_file_name("settings.json")
    }

    /// Loads settings. A missing file gives the defaults; an unreadable one
    /// gives them too, with a warning, and is replaced on the next save.
    /// Sizes outside their range are brought back into it, and a font the
    /// app no longer comes with is read as that place's default.
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let mut settings = Self { path: Some(path.clone()), ..Self::in_memory() };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (settings, None),
            Err(e) => return (settings, Some(format!("Couldn't read {}: {e}", path.display()))),
        };
        match serde_json::from_str::<SettingsFile>(&text) {
            Ok(file) => {
                settings.theme = file.theme;
                settings.interface = file.interface;
                settings.table = file.table;
                settings.editor = file.editor;
                settings.running = file.running;
                settings.ai = file.ai;
                settings.font_colors = file.font_colors;
                settings.settings_window = file.settings_window;
                settings.structure_tabs = file.structure_tabs;
                settings.row_side_by_side = file.row_side_by_side;
                settings.startup = file.startup;
                settings.history = file.history;
                settings.table.size = clamp_size(settings.table.size, TableText::SIZES);
                settings.editor.size = clamp_size(settings.editor.size, EditorText::SIZES);
                settings.table.weight = settings.table.weight.clamp(*WEIGHTS.start(), *WEIGHTS.end());
                settings.editor.weight = settings.editor.weight.clamp(*WEIGHTS.start(), *WEIGHTS.end());
                let (interface, table, editor) =
                    (InterfaceText::default(), TableText::default(), EditorText::default());
                for (font, default) in [
                    (&mut settings.interface.font, interface.font),
                    (&mut settings.interface.labels, interface.labels),
                    (&mut settings.table.font, table.font),
                    (&mut settings.editor.font, editor.font),
                ] {
                    if RETIRED_FONTS.contains(&font.as_str()) {
                        *font = default;
                    }
                }
                (settings, None)
            }
            Err(e) => (settings, Some(format!("settings.json was unreadable ({e}); using the defaults"))),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else { return Ok(()) };
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = SettingsFile {
            theme: self.theme,
            interface: self.interface.clone(),
            table: self.table.clone(),
            editor: self.editor.clone(),
            running: self.running.clone(),
            ai: self.ai.clone(),
            font_colors: self.font_colors,
            settings_window: self.settings_window,
            structure_tabs: self.structure_tabs,
            row_side_by_side: self.row_side_by_side,
            startup: self.startup,
            history: self.history,
        };
        let json = serde_json::to_string_pretty(&file).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path)
    }
}

/// Into the range, in half-point steps.
pub fn clamp_size(size: f32, range: RangeInclusive<f32>) -> f32 {
    let size = if size.is_finite() { size } else { *range.start() };
    ((size * 2.0).round() / 2.0).clamp(*range.start(), *range.end())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Geist and Geist Mono, which the app came with until 2026-11-13, are read
    /// as each place's default; other fonts, and the weights, stay as saved, IBM Plex
    /// among them: it was read as the defaults from 2026-11-05 until it came
    /// back on 2026-11-13.
    #[test]
    fn a_font_the_app_no_longer_has_is_read_as_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = Settings::beside(&dir.path().join("connections.json"));
        fs::write(
            &path,
            r#"{
              "interface": { "font": "IBM Plex Sans", "labels": "IBM Plex Mono", "size": "large" },
              "table": { "font": "IBM Plex Mono", "weight": 500 },
              "editor": { "font": "IBM Plex Mono", "size": 14.0, "weight": 600 }
            }"#,
        )
        .unwrap();
        let (loaded, warning) = Settings::load(path.clone());
        assert_eq!(warning, None);
        let fonts = |s: &Settings| {
            [
                s.interface.font.clone(),
                s.interface.labels.clone(),
                s.table.font.clone(),
                s.editor.font.clone(),
            ]
        };
        assert_eq!(fonts(&loaded), ["IBM Plex Sans", "IBM Plex Mono", "IBM Plex Mono", "IBM Plex Mono"]);
        assert_eq!((loaded.interface.size, loaded.table.weight), (InterfaceSize::Large, 500));
        assert_eq!((loaded.editor.size, loaded.editor.weight), (14.0, 600));

        fs::write(
            &path,
            r#"{
              "interface": { "font": "Geist", "labels": "Geist Mono" },
              "table": { "font": "Geist" },
              "editor": { "font": "Geist Mono" }
            }"#,
        )
        .unwrap();
        let (loaded, _) = Settings::load(path.clone());
        assert_eq!(fonts(&loaded), ["Inter", "JetBrains Mono", "Inter", "Lilex"]);

        fs::write(&path, r#"{ "editor": { "font": "Dank Mono" }, "table": { "font": "Avenir" } }"#).unwrap();
        let (loaded, _) = Settings::load(path);
        assert_eq!((loaded.editor.font.as_str(), loaded.table.font.as_str()), ("Dank Mono", "Avenir"));
    }

    /// Side by side unless Stacked was picked: with no file, and with one from
    /// before the row panel.
    #[test]
    fn the_row_panel_starts_side_by_side() {
        let dir = tempfile::tempdir().unwrap();
        let path = Settings::beside(&dir.path().join("connections.json"));
        assert!(Settings::in_memory().row_side_by_side);
        assert!(Settings::load(path.clone()).0.row_side_by_side);
        fs::write(&path, r#"{ "structure_tabs": true }"#).unwrap();
        assert!(Settings::load(path.clone()).0.row_side_by_side);
        fs::write(&path, r#"{ "row_side_by_side": false }"#).unwrap();
        assert!(!Settings::load(path).0.row_side_by_side);
    }

    /// Both on unless turned off: with no file, with one from before Startup,
    /// and with one that has only one of them.
    #[test]
    fn the_app_reopens_its_windows_unless_told_not_to() {
        let dir = tempfile::tempdir().unwrap();
        let path = Settings::beside(&dir.path().join("connections.json"));
        let on = Startup { reopen: true, reconnect_production: true };
        assert_eq!(Settings::in_memory().startup, on);
        assert_eq!(Settings::load(path.clone()).0.startup, on);
        fs::write(&path, r#"{ "structure_tabs": true }"#).unwrap();
        assert_eq!(Settings::load(path.clone()).0.startup, on);
        fs::write(&path, r#"{ "startup": { "reconnect_production": false } }"#).unwrap();
        let startup = Settings::load(path.clone()).0.startup;
        assert_eq!(startup, Startup { reopen: true, reconnect_production: false });

        let mut settings = Settings::load(path.clone()).0;
        settings.startup.reopen = false;
        settings.save().unwrap();
        assert!(!Settings::load(path).0.startup.reopen);
    }

    #[test]
    fn saves_and_loads_the_theme_and_fonts() {
        let dir = tempfile::tempdir().unwrap();
        let path = Settings::beside(&dir.path().join("connections.json"));
        let (mut settings, warning) = Settings::load(path.clone());
        assert_eq!((settings.theme, warning), (ThemeChoice::System, None));
        assert_eq!(settings.table, TableText::default());

        settings.theme = ThemeChoice::Light;
        settings.interface = InterfaceText {
            font: "Helvetica Neue".into(),
            labels: "JetBrains Mono".into(),
            size: InterfaceSize::ExtraLarge,
        };
        settings.table.font = "JetBrains Mono".into();
        settings.table.density = Density::Roomy;
        settings.editor.size = 14.0;
        settings.editor.weight = 450;
        settings.table.weight = 600;
        settings.table.column_types = false;
        settings.table.row_stripes = false;
        settings.running =
            Running { row_limit: RowLimit(None), page_size: RowLimit(Some(500)), confirm_writes: false };
        settings.ai.provider = Provider::Google;
        settings.ai.models.insert(Provider::Google, "gemini-2.5-pro".into());
        settings.ai.full_height = false;
        settings.ai.endpoints.insert(Provider::OpenAi, "https://gw.acme.example".into());
        settings.ai.endpoint_models.insert(Provider::OpenAi, "house-model".into());
        settings.font_colors = true;
        settings.settings_window = Some([820.0, 700.0]);
        settings.structure_tabs = true;
        settings.row_side_by_side = false;
        settings.save().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"size\": \"extra-large\""), "{text}");
        let (loaded, _) = Settings::load(path);
        assert_eq!(loaded.theme, ThemeChoice::Light);
        assert_eq!(loaded.interface.size, InterfaceSize::ExtraLarge);
        assert!(loaded.font_colors);
        assert!(loaded.structure_tabs);
        assert!(!loaded.row_side_by_side);
        assert_eq!(
            (loaded.interface.font.as_str(), loaded.interface.labels.as_str()),
            ("Helvetica Neue", "JetBrains Mono")
        );
        assert_eq!((loaded.table.font.as_str(), loaded.table.density), ("JetBrains Mono", Density::Roomy));
        assert_eq!(loaded.editor.size, 14.0);
        assert_eq!((loaded.editor.weight, loaded.table.weight), (450, 600));
        assert!(!loaded.table.column_types);
        assert!(!loaded.table.row_stripes);
        assert_eq!(
            loaded.running,
            Running { row_limit: RowLimit(None), page_size: RowLimit(Some(500)), confirm_writes: false }
        );
        assert_eq!(loaded.ai.model().as_deref(), Some("gemini-2.5-pro"));
        assert!(!loaded.ai.full_height && loaded.ai.explain);
        assert_eq!(
            loaded.ai.endpoints.get(&Provider::OpenAi).map(String::as_str),
            Some("https://gw.acme.example")
        );
        assert_eq!(loaded.ai.endpoint_models.get(&Provider::OpenAi).map(String::as_str), Some("house-model"));
        assert_eq!(loaded.settings_window, Some([820.0, 700.0]));
    }

    #[test]
    fn a_file_from_before_fonts_loads_with_default_fonts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{\"theme\": \"dark\"}").unwrap();
        let (settings, warning) = Settings::load(path);
        assert_eq!((settings.theme, warning), (ThemeChoice::Dark, None));
        assert_eq!(settings.interface, InterfaceText::default(), "a file from before proposal 16");
        // A file from before weights: both are Regular.
        assert_eq!((settings.editor.weight, settings.table.weight), (400, 400));
        assert_eq!((settings.table, settings.editor), (TableText::default(), EditorText::default()));
        // And from before the switches for column types and row stripes: both on.
        let path = dir.path().join("table.json");
        fs::write(&path, "{\"table\": {\"font\": \"Inter\", \"size\": 13.0}}").unwrap();
        let table = Settings::load(path).0.table;
        assert!(table.column_types && table.row_stripes);
        assert_eq!(
            settings.running,
            Running {
                row_limit: RowLimit(Some(1_000)),
                page_size: RowLimit(Some(1_000)),
                confirm_writes: true
            }
        );
        assert_eq!(settings.ai, Ai::default());
        assert_eq!(settings.ai.model().as_deref(), Some("claude-opus-5-5"));
    }

    #[test]
    fn sizes_are_kept_in_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"table": {"size": 99}, "editor": {"size": 3.3}}"#).unwrap();
        let (settings, _) = Settings::load(path);
        assert_eq!((settings.table.size, settings.editor.size), (18.0, 10.0));
        assert_eq!(clamp_size(12.7, TableText::SIZES), 12.5);
    }

    #[test]
    fn row_height_follows_size_and_density() {
        let mut table = TableText::default();
        assert_eq!(table.row_height(), 28.0);
        table.density = Density::Compact;
        assert_eq!(table.row_height(), 24.0);
        table.size = 16.0;
        table.density = Density::Roomy;
        assert_eq!(table.row_height(), 37.0);
    }

    #[test]
    fn an_unreadable_file_gives_the_defaults_and_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, "{\"theme\": \"sepia\"}").unwrap();
        let (settings, warning) = Settings::load(path);
        assert_eq!(settings.theme, ThemeChoice::System);
        assert!(warning.unwrap().contains("unreadable"));
    }

    /// Written when the AI had a switch and Prod a box of its own: they're dropped,
    /// and what's beside them stays.
    #[test]
    fn a_custom_endpoint_has_its_own_model_apart_from_its_providers() {
        let mut ai = Ai { provider: Provider::OpenAi, ..Ai::default() };
        ai.models.insert(Provider::OpenAi, "gpt-5".into());
        assert_eq!((ai.endpoint(), ai.model().as_deref()), (None, Some("gpt-5")));

        ai.endpoints.insert(Provider::OpenAi, "https://gw.acme.example".into());
        assert_eq!((ai.endpoint(), ai.model().as_deref()), (Some("https://gw.acme.example"), None));
        ai.endpoint_models.insert(Provider::OpenAi, " house-model ".into());
        assert_eq!(ai.model().as_deref(), Some("house-model"));
        ai.endpoint_models.insert(Provider::OpenAi, "  ".into());
        assert_eq!(ai.model(), None, "nothing typed yet");

        ai.endpoints.remove(&Provider::OpenAi);
        assert_eq!(ai.model().as_deref(), Some("gpt-5"), "back to the provider's");

        // A file edited by hand doesn't get round what the box refuses.
        ai.endpoints.insert(Provider::OpenAi, "https://me:secret@gw.acme.example".into());
        assert_eq!(ai.endpoint(), None);
        // Nor does OpenRouter take one.
        let mut ai = Ai { provider: Provider::OpenRouter, ..Ai::default() };
        ai.endpoints.insert(Provider::OpenRouter, "https://gw.acme.example".into());
        assert_eq!(ai.endpoint(), None);
    }

    #[test]
    fn an_old_settings_file_with_the_ai_switches_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"ai": {"enabled": false, "on_prod": false, "explain": false}}"#).unwrap();
        let (loaded, warning) = Settings::load(path);
        assert!(warning.is_none(), "{warning:?}");
        assert!(!loaded.ai.explain);
    }
}
