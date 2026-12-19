//! Fonts for the interface, the data table and the query editor. Five come
//! with the app: Inter, the default for the interface and the data table; IBM
//! Plex Sans and Mono; JetBrains Mono, the default for the labels; and Lilex,
//! the query editor's default. Any font installed on the computer can be
//! picked too.
//!
//! A font whose digits differ in width, as most text fonts' do, may have
//! tabular ones too (OpenType's `tnum`), all one width. egui can't switch a
//! font's features on, so for numbers in the data table OttoSQL draws from a
//! copy of the font with those digits as its 0–9: it's made once, as the
//! font is first drawn (about a millisecond for Inter), and costs nothing
//! after.
//!
//! The interface's size scales everything in it together, egui's zoom; the
//! data table and the editor keep their own sizes whatever it is
//! (proposal 16).
//!
//! Each comes in a weight (proposal 08, design/font-weight-screen.html),
//! from Regular to SemiBold (decided 2026-10-25), picked from a menu beside
//! the font (design/font-weight-menu-screen.html, 2026-11-05): a font with
//! fixed weights has a file for each, a variable font takes any weight
//! between (each bundled one is), and the menu offers its named ones. See
//! [`Weights`].
//!
//! Each font in a weight is an egui family named `font:<name>@<weight>`. egui
//! asks [`Library`], a font provider, for a family's fonts the first time text
//! uses it, so an installed font is read only once something is drawn in it.
//! Behind it come the interface's own fallbacks, so a missing glyph looks as
//! it does elsewhere.
//!
//! Installed fonts are found with fontique, the font finder eframe already
//! uses for fallbacks, on a background thread the first time the list is
//! needed.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use egui::epaint::text::{FontData, FontDefinitions, FontInsert, FontProvider, VariationCoords};
use egui::{FontFamily, FontId};
use fontique::{Collection, CollectionOptions, FontInfo, FontStyle, FontWeight, FontWidth};
use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider, Tag};

use crate::settings::{EditorText, InterfaceText, TableText};

const PREFIX: &str = "font:";
/// After a family's weight: its tabular digits as its 0–9.
const TABULAR: &str = "+tnum";
/// The weights offered, Regular to SemiBold: lighter or heavier reads
/// poorly in a grid or an editor (decided 2026-10-25).
const OFFERED: (u16, u16) = (400, 600);
const WGHT: Tag = Tag::new(b"wght");

/// The weights a font comes in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Weights {
    /// A file per weight, lightest first.
    Fixed(Vec<u16>),
    /// A variable font: any weight from one to the other, in steps of 10.
    Range(u16, u16),
}

impl Weights {
    /// The weight drawn for `weight`: the closest the font has (the lighter
    /// of two as close).
    pub fn nearest(&self, weight: u16) -> u16 {
        match self {
            Weights::Range(lo, hi) => (weight.clamp(*lo, *hi) + 5) / 10 * 10,
            Weights::Fixed(list) => {
                list.iter().copied().min_by_key(|w| (w.abs_diff(weight), *w)).unwrap_or(400)
            }
        }
    }

    /// The weights the Weight menu offers: all of a fixed font's, and every
    /// 50 in a variable font's range, Regular · 450 · Medium · 550 · SemiBold
    /// (decided 2026-12-11; the hundreds alone from 2026-11-05). The half
    /// steps go by their numbers: no names for them mean the same in every font.
    pub fn stops(&self) -> Vec<u16> {
        match self {
            Weights::Fixed(list) => list.clone(),
            Weights::Range(lo, hi) => (1..=18).map(|n| n * 50).filter(|w| w >= lo && w <= hi).collect(),
        }
    }
}

/// "Medium" for 500; `None` between the named weights.
pub fn weight_name(weight: u16) -> Option<&'static str> {
    Some(match weight {
        100 => "Thin",
        200 => "ExtraLight",
        300 => "Light",
        400 => "Regular",
        500 => "Medium",
        600 => "SemiBold",
        700 => "Bold",
        800 => "ExtraBold",
        900 => "Black",
        _ => return None,
    })
}

/// "Medium", or "450" between the named weights.
pub fn weight_label(weight: u16) -> String {
    weight_name(weight).map_or_else(|| weight.to_string(), str::to_owned)
}

/// A font that comes with the app: one variable file, by its key in the
/// interface's [`FontDefinitions`], so it takes any weight.
struct Bundled {
    name: &'static str,
    mono: bool,
    key: &'static str,
}

const BUNDLED: [Bundled; 5] = [
    // The interface's and the data table's font by default (2026-10-29), without the
    // contextual alternates that draw -> as an arrow and 1920x1080 with a ×
    // (scripts/make-fonts.sh, 2026-11-13).
    Bundled { name: "Inter", mono: false, key: "inter" },
    // Both back on 2026-11-13, as one variable file each (a file per weight until
    // 2026-11-05), as IBM publishes them: their licence keeps the name Plex for
    // the fonts unchanged.
    Bundled { name: "IBM Plex Sans", mono: false, key: "plex-sans" },
    Bundled { name: "IBM Plex Mono", mono: true, key: "plex-mono" },
    // The labels' font by default (2026-11-05), and the editor's until 2026-11-13.
    // Its ligatures are removed (scripts/make-fonts.sh): values and SQL show
    // exactly as typed.
    Bundled { name: "JetBrains Mono", mono: true, key: "jetbrains-mono" },
    // The query editor's font by default (2026-11-13, in Geist Mono's place),
    // its ligatures removed as JetBrains Mono's are.
    Bundled { name: "Lilex", mono: true, key: "lilex" },
];

impl Bundled {
    fn weights(&self) -> Weights {
        Weights::Range(OFFERED.0, OFFERED.1)
    }
}

/// A font the lists offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontEntry {
    pub name: String,
    pub mono: bool,
    pub bundled: bool,
}

/// The egui family that draws in the named font at `weight` (which the
/// font should have; see [`Weights::nearest`]).
pub fn family(name: &str, weight: u16) -> FontFamily {
    FontFamily::Name(format!("{PREFIX}{name}@{weight}").into())
}

/// The same, drawing its tabular digits, all one width, as its 0–9; for a
/// font that has them (see [`Digits::Tabular`]).
pub fn tabular_family(name: &str, weight: u16) -> FontFamily {
    FontFamily::Name(format!("{PREFIX}{name}@{weight}{TABULAR}").into())
}

/// What the grid and the editor draw text with, as Settings last set it.
#[derive(Clone, Debug, PartialEq)]
pub struct TextLook {
    /// Cell values.
    pub cell: FontId,
    /// Numbers, dates and times: in digits all one width, so they line up,
    /// unless turned off.
    pub number: FontId,
    pub row_height: f32,
    pub editor: FontId,
    /// Line numbers beside the editor.
    pub gutter: FontId,
    /// Column headers show each column's type beside its name.
    pub column_types: bool,
    /// Every other row is shaded.
    pub row_stripes: bool,
}

impl TextLook {
    /// The look for these settings. A font that isn't on this computer (the
    /// settings came from another one) is replaced by the default; each is
    /// drawn in the weight it has closest to the one set. Sizes are divided
    /// by the interface's `scale`, the zoom, so they stay as set.
    pub fn new(table: &TableText, editor: &EditorText, scale: f32) -> Self {
        let lib = library();
        let table_font = if lib.has(&table.font) { table.font.clone() } else { TableText::default().font };
        let editor_font =
            if lib.has(&editor.font) { editor.font.clone() } else { EditorText::default().font };
        let at = |font: &str, weight| family(font, lib.weights(font).nearest(weight));
        // Numbers line up in the table's own digits where they're one width
        // already, in its tabular ones where it has them, and in the editor's
        // monospaced font, a touch smaller, where neither. Digits in the
        // editor's font still take the table's weight.
        let weight = lib.weights(&table_font).nearest(table.weight);
        let own = (at(&table_font, table.weight), table.size);
        let (numbers, number_size) = if !table.mono_numbers || lib.is_monospaced(&table_font) {
            own
        } else {
            match lib.digits(&table_font) {
                Digits::Even => own,
                Digits::Tabular => (tabular_family(&table_font, weight), table.size),
                Digits::Uneven => (at(&editor_font, table.weight), table.size - 0.5),
            }
        };
        Self {
            cell: FontId::new(table.size / scale, at(&table_font, table.weight)),
            number: FontId::new(number_size / scale, numbers),
            row_height: table.row_height() / scale,
            editor: FontId::new(editor.size / scale, at(&editor_font, editor.weight)),
            gutter: FontId::new((editor.size - 1.5) / scale, at(&editor_font, editor.weight)),
            column_types: table.column_types,
            row_stripes: table.row_stripes,
        }
    }
}

impl Default for TextLook {
    fn default() -> Self {
        Self::new(&TableText::default(), &EditorText::default(), 1.0)
    }
}

fn look_id() -> egui::Id {
    egui::Id::unique("ottosql-text-look")
}

/// The look every window draws the grid and the editor with.
pub fn look(ctx: &egui::Context) -> Arc<TextLook> {
    ctx.data(|d| d.get_temp::<Arc<TextLook>>(look_id())).unwrap_or_default()
}

/// Sets the look for every window: the interface's fonts and size, and the
/// data table's and editor's text, which keep their sizes at any of its.
pub fn apply(ctx: &egui::Context, interface: &InterfaceText, table: &TableText, editor: &EditorText) {
    let scale = interface.size.scale();
    let look = Arc::new(TextLook::new(table, editor, scale));
    ctx.data_mut(|d| d.insert_temp(look_id(), look));
    ctx.set_zoom_factor(scale);
    // egui compares every byte of the fonts it's given, so they're swapped only
    // when one changed; before any are, they're the defaults, as `theme::install` gave them.
    let picked = (interface.font.clone(), interface.labels.clone());
    let defaults = InterfaceText::default();
    let last = ctx
        .data(|d| d.get_temp::<(String, String)>(interface_id()))
        .unwrap_or((defaults.font, defaults.labels));
    if last != picked {
        ctx.set_fonts(interface_definitions(&interface.font, &interface.labels));
        ctx.data_mut(|d| d.insert_temp(interface_id(), picked));
    }
}

fn interface_id() -> egui::Id {
    egui::Id::unique("ottosql-interface-fonts")
}

/// The interface's fonts with `font` and `labels` first: egui's sans and
/// semibold families start with `font` (Regular, and its nearest to
/// SemiBold), its monospaced one with `labels`, each falling back to the
/// defaults, Inter and JetBrains Mono, and then the symbol fonts. A font
/// that isn't here leaves the default first.
pub fn interface_definitions(font: &str, labels: &str) -> FontDefinitions {
    let mut defs = crate::theme::font_definitions();
    let lib = library();
    let semibold = FontFamily::Name(crate::theme::SEMIBOLD.into());
    for (family, name, weight) in
        [(FontFamily::Proportional, font, 400), (semibold, font, 600), (FontFamily::Monospace, labels, 400)]
    {
        let Some((insert, _)) = lib.load(name, weight, false) else { continue };
        let key = insert.name;
        defs.font_data.entry(key.clone()).or_insert_with(|| Arc::new(insert.data));
        let list = defs.families.entry(family).or_default();
        list.retain(|k| *k != key);
        list.insert(0, key);
    }
    defs
}

/// The fonts the app knows: bundled ones, and installed ones once read.
pub struct Library {
    /// The interface's fonts, whose fallback chains follow each picked font.
    defs: FontDefinitions,
    installed: Arc<Installed>,
    /// How each font asked about draws its digits, by name.
    digits: Mutex<HashMap<String, Digits>>,
}

/// How a font's 0–9 line up down a column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Digits {
    /// All one width already: monospaced fonts', and many others' (IBM Plex Sans, Arial).
    Even,
    /// Of different widths, with tabular ones to draw instead (Inter, SF Pro).
    Tabular,
    /// Of different widths, with nothing to line them up (Georgia).
    Uneven,
}

#[derive(Default)]
struct Installed {
    scan: Mutex<Scan>,
    done: Condvar,
}

#[derive(Default)]
enum Scan {
    #[default]
    NotStarted,
    Running,
    Done(Arc<Vec<Found>>),
}

/// An installed font that can draw Latin text, upright and of normal width.
struct Found {
    name: String,
    mono: bool,
    /// A face per weight, lightest first.
    faces: Vec<(u16, FontInfo)>,
    /// A variable face, and the weights it covers here.
    variable: Option<(FontInfo, u16, u16)>,
}

impl Found {
    fn weights(&self) -> Weights {
        match &self.variable {
            Some((_, lo, hi)) => Weights::Range(*lo, *hi),
            None => Weights::Fixed(self.faces.iter().map(|(w, _)| *w).collect()),
        }
    }
}

static LIBRARY: OnceLock<Arc<Library>> = OnceLock::new();

/// The app's font library, made from the interface's fonts on first use.
pub fn library() -> &'static Arc<Library> {
    LIBRARY.get_or_init(|| {
        Arc::new(Library {
            defs: crate::theme::font_definitions(),
            installed: Arc::default(),
            digits: Mutex::default(),
        })
    })
}

impl Library {
    /// Starts reading the installed fonts in the background, if nothing has yet.
    pub fn scan(&self) {
        let mut scan = self.installed.scan.lock().expect("font scan");
        if !matches!(*scan, Scan::NotStarted) {
            return;
        }
        *scan = Scan::Running;
        let installed = Arc::clone(&self.installed);
        std::thread::Builder::new()
            .name("ottosql-fonts".into())
            .spawn(move || {
                let found = Arc::new(read_installed());
                *installed.scan.lock().expect("font scan") = Scan::Done(found);
                installed.done.notify_all();
            })
            .expect("couldn't start the font scan");
    }

    /// The installed fonts, if they've been read.
    fn found(&self) -> Option<Arc<Vec<Found>>> {
        match &*self.installed.scan.lock().expect("font scan") {
            Scan::Done(found) => Some(Arc::clone(found)),
            _ => None,
        }
    }

    /// The installed fonts, reading them first if need be.
    fn found_now(&self) -> Arc<Vec<Found>> {
        self.scan();
        let mut scan = self.installed.scan.lock().expect("font scan");
        loop {
            if let Scan::Done(found) = &*scan {
                return Arc::clone(found);
            }
            scan = self.installed.done.wait(scan).expect("font scan");
        }
    }

    /// The fonts to offer: bundled first, then installed ones; `None` for the
    /// installed ones while they're still being read.
    pub fn fonts(&self, mono_only: bool) -> (Vec<FontEntry>, Option<Vec<FontEntry>>) {
        let bundled = BUNDLED
            .iter()
            .filter(|b| b.mono || !mono_only)
            .map(|b| FontEntry { name: b.name.into(), mono: b.mono, bundled: true })
            .collect();
        let installed = self.found().map(|found| {
            found
                .iter()
                .filter(|f| f.mono || !mono_only)
                .map(|f| FontEntry { name: f.name.clone(), mono: f.mono, bundled: false })
                .collect()
        });
        (bundled, installed)
    }

    /// Whether the named font is here, without waiting: `None` while the
    /// installed fonts are still being read.
    pub fn is_available(&self, name: &str) -> Option<bool> {
        if bundled(name).is_some() {
            return Some(true);
        }
        self.found().map(|found| found.iter().any(|f| f.name == name))
    }

    /// Whether the named font is bundled or installed here.
    pub fn has(&self, name: &str) -> bool {
        bundled(name).is_some() || self.found_now().iter().any(|f| f.name == name)
    }

    pub fn is_monospaced(&self, name: &str) -> bool {
        match bundled(name) {
            Some(b) => b.mono,
            None => self.found_now().iter().find(|f| f.name == name).is_some_and(|f| f.mono),
        }
    }

    /// The weights the named font comes in; Regular alone for one that
    /// isn't here.
    pub fn weights(&self, name: &str) -> Weights {
        match bundled(name) {
            Some(b) => b.weights(),
            None => self
                .found_now()
                .iter()
                .find(|f| f.name == name)
                .map_or(Weights::Fixed(vec![400]), Found::weights),
        }
    }

    /// How the named font's digits line up, at Regular; worked out once per
    /// font. A font that isn't here counts as Uneven.
    pub fn digits(&self, name: &str) -> Digits {
        if let Some(known) = self.digits.lock().expect("font digits").get(name) {
            return *known;
        }
        let digits = self.load(name, 400, false).map_or(Digits::Uneven, |(insert, _)| {
            let (data, index) = (insert.data.font.as_ref().as_ref(), insert.data.index);
            if even_digits(data, index) {
                Digits::Even
            } else if tabular_digits(data, index).is_some() {
                Digits::Tabular
            } else {
                Digits::Uneven
            }
        });
        self.digits.lock().expect("font digits").insert(name.to_owned(), digits);
        digits
    }

    /// The named font at `weight` (or the closest it has) for egui, and
    /// whether it's monospaced; with `tabular`, a copy with its tabular digits
    /// as its 0–9, if it has them.
    fn load(&self, name: &str, weight: u16, tabular: bool) -> Option<(FontInsert, bool)> {
        let (insert, mono) = self.load_face(name, weight)?;
        if !tabular {
            return Some((insert, mono));
        }
        let data = &insert.data;
        let Some(bytes) = tabular_digits(data.font.as_ref().as_ref(), data.index) else {
            return Some((insert, mono));
        };
        // The copy is one font, whatever the file it came from held; it keeps its weight.
        let copy = FontData { font: Arc::new(bytes), index: 0, tweak: data.tweak.clone() };
        Some((FontInsert::new(&format!("{}{TABULAR}", insert.name), copy, Vec::new()), mono))
    }

    fn load_face(&self, name: &str, weight: u16) -> Option<(FontInsert, bool)> {
        if let Some(b) = bundled(name) {
            let weight = b.weights().nearest(weight);
            let data = varied((**self.defs.font_data.get(b.key)?).clone(), weight);
            return Some((FontInsert::new(&format!("{}@{weight}", b.key), data, Vec::new()), b.mono));
        }
        let found = self.found_now();
        let font = found.iter().find(|f| f.name == name)?;
        let weight = font.weights().nearest(weight);
        let (info, vary) = match &font.variable {
            Some((info, ..)) => (info, true),
            None => (&font.faces.iter().find(|(w, _)| *w == weight)?.1, false),
        };
        let blob = info.load(None)?;
        let data = FontData { font: Arc::new(blob), index: info.index(), tweak: Default::default() };
        let data = if vary { varied(data, weight) } else { data };
        Some((FontInsert::new(&format!("installed:{name}@{weight}"), data, Vec::new()), font.mono))
    }
}

/// A variable font set to `weight`.
pub(crate) fn varied(mut data: FontData, weight: u16) -> FontData {
    data.tweak.coords = VariationCoords::new([(WGHT, f32::from(weight))]);
    data
}

impl FontProvider for Library {
    /// For `font:<name>@<weight>`: that font, then the interface's fallbacks
    /// for its kind.
    fn fonts_for_family(&self, family: &FontFamily) -> Vec<FontInsert> {
        let FontFamily::Name(name) = family else { return Vec::new() };
        let Some(name) = name.strip_prefix(PREFIX) else { return Vec::new() };
        let (name, tabular) = match name.strip_suffix(TABULAR) {
            Some(name) => (name, true),
            None => (name, false),
        };
        let (name, weight) = match name.rsplit_once('@') {
            Some((name, weight)) => (name, weight.parse().unwrap_or(400)),
            None => (name, 400),
        };
        let (primary, mono) = match self.load(name, weight, tabular) {
            Some((insert, mono)) => (Some(insert), mono),
            None => (None, false),
        };
        let kind = if mono { FontFamily::Monospace } else { FontFamily::Proportional };
        let fallbacks = self.defs.families.get(&kind).into_iter().flatten().filter_map(|key| {
            let data = self.defs.font_data.get(key)?;
            Some(FontInsert::new(key, (**data).clone(), Vec::new()))
        });
        primary.into_iter().chain(fallbacks).collect()
    }
}

/// Whether a font's own 0–9 are all one width already.
pub fn even_digits(data: &[u8], index: u32) -> bool {
    let Ok(font) = FontRef::from_index(data, index) else { return false };
    let (charmap, metrics) = (font.charmap(), font.glyph_metrics(Size::unscaled(), LocationRef::default()));
    let widths: Option<Vec<f32>> = ('0'..='9').map(|c| metrics.advance_width(charmap.map(c)?)).collect();
    widths.is_some_and(|w| w.iter().all(|width| *width == w[0]))
}

/// A copy of a font whose 0–9 are its tabular digits (OpenType's `tnum`),
/// all one width, so numbers line up down a column. `None` when it has none,
/// or they're the digits it has already. Only its character map changes.
pub fn tabular_digits(data: &[u8], index: u32) -> Option<Vec<u8>> {
    use write_fonts::read::tables::gsub::{SingleSubst, SubstitutionSubtables};
    use write_fonts::read::tables::layout::CoverageTable;
    use write_fonts::read::{FontRef, ReadError, TableProvider};
    use write_fonts::types::{GlyphId, Tag};

    /// The pairs of a substitution that adds `delta` to each glyph it covers, wrapping at `mask`.
    fn shifted(coverage: Result<CoverageTable, ReadError>, delta: i32, mask: u32) -> Vec<(GlyphId, GlyphId)> {
        let covered = coverage.into_iter().flat_map(|c| c.iter());
        covered.map(|g| (g, GlyphId::new((g.to_u32() as i32 + delta) as u32 & mask))).collect()
    }
    /// The pairs of a substitution that lists the glyph for each glyph it covers.
    fn listed(
        coverage: Result<CoverageTable, ReadError>,
        to: impl Iterator<Item = GlyphId>,
    ) -> Vec<(GlyphId, GlyphId)> {
        coverage.into_iter().flat_map(|c| c.iter()).zip(to).collect()
    }

    let font = FontRef::from_index(data, index).ok()?;
    let cmap = font.cmap().ok()?;
    let mut chars: BTreeMap<u32, GlyphId> = BTreeMap::new();
    for record in cmap.encoding_records() {
        if let Ok(subtable) = record.subtable(cmap.offset_data()) {
            for (c, glyph) in subtable.iter() {
                chars.entry(c).or_insert(glyph);
            }
        }
    }
    let digits: Vec<GlyphId> = ('0'..='9').filter_map(|c| chars.get(&(c as u32)).copied()).collect();
    let gsub = font.gsub().ok()?;
    let (features, lookups) = (gsub.feature_list().ok()?, gsub.lookup_list().ok()?);
    let mut tabular: HashMap<GlyphId, GlyphId> = HashMap::new();
    let records = features.feature_records().iter().filter(|r| r.feature_tag() == Tag::new(b"tnum"));
    for record in records {
        let Ok(feature) = record.feature(features.offset_data()) else { continue };
        for index in feature.lookup_list_indices() {
            let Ok(lookup) = lookups.lookups().get(index.get() as usize) else { continue };
            let Ok(SubstitutionSubtables::Single(subtables)) = lookup.subtables() else { continue };
            for subtable in subtables.iter().flatten() {
                // Formats 3 and 4 are 1 and 2 for fonts of more than 65,535 glyphs.
                let pairs = match &subtable {
                    SingleSubst::Format1(s) => shifted(s.coverage(), s.delta_glyph_id().into(), 0xFFFF),
                    SingleSubst::Format3(s) => shifted(s.coverage(), s.delta_glyph_id().to_i32(), 0xFF_FFFF),
                    SingleSubst::Format2(s) => {
                        listed(s.coverage(), s.substitute_glyph_ids().iter().map(|g| GlyphId::from(g.get())))
                    }
                    SingleSubst::Format4(s) => {
                        listed(s.coverage(), s.substitute_glyph_ids().iter().map(|g| GlyphId::from(g.get())))
                    }
                };
                for (from, to) in pairs {
                    if digits.contains(&from) && from != to {
                        tabular.insert(from, to);
                    }
                }
            }
        }
    }
    if tabular.is_empty() {
        return None;
    }
    let remapped = chars.iter().filter_map(|(c, glyph)| {
        let c = char::from_u32(*c)?;
        let glyph = if c.is_ascii_digit() { *tabular.get(glyph).unwrap_or(glyph) } else { *glyph };
        Some((c, glyph))
    });
    let cmap = write_fonts::tables::cmap::Cmap::from_mappings(remapped).ok()?;
    let mut builder = write_fonts::FontBuilder::new();
    builder.add_table(&cmap).ok()?;
    builder.copy_missing_tables(font);
    Some(builder.build())
}

fn bundled(name: &str) -> Option<&'static Bundled> {
    BUNDLED.iter().find(|b| b.name == name)
}

/// Every installed family that draws Latin text, by name, skipping the
/// OS's hidden ones (".SF NS") and any the app bundles; with the weights its
/// upright, normal-width faces come in.
fn read_installed() -> Vec<Found> {
    let mut collection = Collection::new(CollectionOptions { shared: false, system_fonts: true });
    let names: Vec<String> = collection.family_names().map(str::to_owned).collect();
    let mut found = Vec::new();
    for name in names {
        if name.starts_with('.') || bundled(&name).is_some() {
            continue;
        }
        let Some(family) = collection.family_by_name(&name) else { continue };
        let Some(font) = family.match_font(FontWidth::NORMAL, FontStyle::Normal, FontWeight::NORMAL, false)
        else {
            continue;
        };
        let Some(blob) = font.load(None) else { continue };
        let Some(mono) = inspect(blob.data(), font.index()) else { continue };
        let upright = family
            .fonts()
            .iter()
            .filter(|f| f.style() == FontStyle::Normal && f.width() == FontWidth::NORMAL);
        let mut faces: Vec<(u16, FontInfo)> = Vec::new();
        let mut variable = None;
        for face in upright {
            if let Some(axis) = face.axes().iter().find(|a| a.tag == WGHT) {
                let lo = (axis.min.round() as u16).max(OFFERED.0);
                let hi = (axis.max.round() as u16).min(OFFERED.1);
                if lo < hi && variable.is_none() {
                    variable = Some((face.clone(), lo.div_ceil(10) * 10, hi / 10 * 10));
                }
            } else {
                let weight = weight_of(face);
                let offered = (OFFERED.0..=OFFERED.1).contains(&weight);
                if offered && !faces.iter().any(|(w, _)| *w == weight) {
                    faces.push((weight, face.clone()));
                }
            }
        }
        // None from Regular to SemiBold: the face closest to Regular, as it is.
        if faces.is_empty() && variable.is_none() {
            faces.push((weight_of(font), font.clone()));
        }
        faces.sort_by_key(|(w, _)| *w);
        found.push(Found { name, mono, faces, variable });
    }
    found.sort_by_key(|f| f.name.to_lowercase());
    found.dedup_by(|a, b| a.name == b.name);
    found
}

fn weight_of(face: &FontInfo) -> u16 {
    face.weight().value().round().clamp(100.0, 900.0) as u16
}

/// Whether a font draws Latin text (`None` if not), and if so whether it's
/// monospaced: narrow and wide letters, digits and punctuation all as wide.
fn inspect(data: &[u8], index: u32) -> Option<bool> {
    let font = FontRef::from_index(data, index).ok()?;
    let charmap = font.charmap();
    let metrics = font.glyph_metrics(Size::unscaled(), LocationRef::default());
    let widths = ['i', 'M', 'W', '0', '.']
        .into_iter()
        .map(|c| charmap.map(c).and_then(|glyph| metrics.advance_width(glyph)))
        .collect::<Option<Vec<f32>>>()?;
    Some(widths.windows(2).all(|pair| (pair[0] - pair[1]).abs() < 0.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fonts_say_whether_theyre_monospaced() {
        let lib = library();
        assert!(!lib.is_monospaced("Inter") && !lib.is_monospaced("IBM Plex Sans"));
        assert!(lib.is_monospaced("JetBrains Mono") && lib.is_monospaced("Lilex"));
        assert!(lib.is_monospaced("IBM Plex Mono"));
        let (mono, _) = lib.fonts(true);
        let names: Vec<&str> = mono.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["IBM Plex Mono", "JetBrains Mono", "Lilex"]);
    }

    #[test]
    fn a_family_is_its_font_then_the_interface_fallbacks() {
        let lib = library();
        let names = |family: &str, weight| -> Vec<String> {
            lib.fonts_for_family(&super::family(family, weight)).into_iter().map(|f| f.name).collect()
        };
        // A monospaced font falls back to the labels' default, a proportional one to the interface's.
        let mono = names("Lilex", 450);
        assert_eq!(mono[..2], ["lilex@450", "jetbrains-mono@400"]);
        assert_eq!(names("IBM Plex Sans", 600)[..2], ["plex-sans@600", "inter@400"]);
        // Nothing heavier than SemiBold is offered; a weight between is drawn as asked.
        assert_eq!(names("Lilex", 700)[0], "lilex@600");
        assert_eq!(names("Lilex", 550)[0], "lilex@550");
        assert!(lib.fonts_for_family(&FontFamily::Proportional).is_empty());
        // The variable font is set to the weight asked for.
        let jetbrains = &lib.fonts_for_family(&family("JetBrains Mono", 450))[0];
        assert_eq!(jetbrains.data.tweak.coords.as_ref(), [(WGHT, 450.0)]);
    }

    #[test]
    fn the_inspector_tells_monospaced_from_proportional() {
        let defs = crate::theme::font_definitions();
        let data = |key: &str| defs.font_data[key].font.clone();
        let fonts = [
            ("jetbrains-mono", true),
            ("lilex", true),
            ("inter", false),
            ("plex-sans", false),
            ("plex-mono", true),
        ];
        for (key, mono) in fonts {
            assert_eq!(inspect((*data(key)).as_ref(), 0), Some(mono), "{key}");
        }
    }

    /// macOS always has Menlo (monospaced) and Helvetica Neue (not).
    #[cfg(target_os = "macos")]
    #[test]
    fn installed_fonts_are_found() {
        let started = std::time::Instant::now();
        let lib = library();
        assert!(lib.has("Menlo") && lib.is_monospaced("Menlo"));
        assert!(lib.has("Helvetica Neue") && !lib.is_monospaced("Helvetica Neue"));
        let (_, installed) = lib.fonts(false);
        let installed = installed.unwrap();
        assert!(installed.iter().all(|f| !f.name.starts_with('.')));
        eprintln!("{} installed fonts read in {:?}", installed.len(), started.elapsed());
        // Menlo comes in Regular and Bold; only Regular is offered.
        assert_eq!(lib.weights("Menlo"), Weights::Fixed(vec![400]));
        let fonts = lib.fonts_for_family(&family("Menlo", 400));
        assert_eq!(fonts[0].name, "installed:Menlo@400");
    }

    /// Arial's digits are one width already; Georgia's differ, with no
    /// tabular ones, so numbers in Georgia are drawn in the editor's font.
    #[cfg(target_os = "macos")]
    #[test]
    fn installed_fonts_digits_are_told_apart() {
        let lib = library();
        assert_eq!(lib.digits("Arial"), Digits::Even);
        assert_eq!(lib.digits("Georgia"), Digits::Uneven);
        let table = TableText { font: "Georgia".into(), ..TableText::default() };
        let look = TextLook::new(&table, &EditorText::default(), 1.0);
        assert_eq!(look.number, FontId::new(12.0, family("Lilex", 400)));
    }

    #[test]
    fn weights_snap_to_what_a_font_has() {
        // An installed font with a file per weight snaps to the files it has.
        let files = Weights::Fixed(vec![400, 500, 600]);
        assert_eq!((files.nearest(450), files.nearest(460), files.nearest(900)), (400, 500, 600));
        assert_eq!(Weights::Fixed(vec![400, 600]).stops(), [400, 600]);
        // Every bundled font is variable.
        for font in ["Inter", "IBM Plex Sans", "IBM Plex Mono", "Lilex"] {
            assert_eq!(library().weights(font), Weights::Range(400, 600), "{font}");
        }
        let jetbrains = library().weights("JetBrains Mono");
        assert_eq!(jetbrains, Weights::Range(400, 600));
        // A weight saved between the named ones, from before the menu, draws as it is.
        assert_eq!((jetbrains.nearest(453), jetbrains.nearest(100)), (450, 400));
        assert_eq!(jetbrains.stops(), [400, 450, 500, 550, 600]);
        assert_eq!((weight_label(500), weight_label(450)), ("Medium".to_owned(), "450".to_owned()));
    }

    #[test]
    fn the_table_and_editor_keep_their_sizes_at_any_interface_size() {
        let look = TextLook::new(&TableText::default(), &EditorText::default(), 1.25);
        // Drawn 1.25 times bigger by the zoom, so as set: 12.5 pt, and 28-point rows.
        assert_eq!((look.cell.size, look.editor.size, look.row_height), (10.0, 10.0, 22.4));
    }

    #[test]
    fn the_interface_families_start_with_the_fonts_picked() {
        let first = |defs: &FontDefinitions, family: FontFamily| defs.families[&family][..2].to_vec();
        let semibold = || FontFamily::Name(crate::theme::SEMIBOLD.into());
        let defs = interface_definitions("IBM Plex Sans", "Lilex");
        assert_eq!(first(&defs, FontFamily::Proportional), ["plex-sans@400", "inter@400"]);
        assert_eq!(first(&defs, semibold()), ["plex-sans@600", "inter@600"]);
        assert_eq!(first(&defs, FontFamily::Monospace), ["lilex@400", "jetbrains-mono@400"]);
        // The defaults, and a font that isn't here, leave the interface as it was.
        assert!(interface_definitions("Inter", "JetBrains Mono") == crate::theme::font_definitions());
        assert!(interface_definitions("No Such Font", "Nor This") == crate::theme::font_definitions());
    }

    #[test]
    fn the_default_look_is_inter_with_its_tabular_digits() {
        let look = TextLook::default();
        assert_eq!(look.cell, FontId::new(12.5, family("Inter", 400)));
        assert_eq!(look.number, FontId::new(12.5, tabular_family("Inter", 400)));
        assert_eq!(look.editor, FontId::new(12.5, family("Lilex", 400)));
        assert_eq!(look.row_height, 28.0);
    }

    /// The advance of each of 0–9, in font units.
    fn digit_widths(data: &[u8]) -> Vec<f32> {
        let font = FontRef::new(data).unwrap();
        let (charmap, metrics) =
            (font.charmap(), font.glyph_metrics(Size::unscaled(), LocationRef::default()));
        ('0'..='9').map(|c| metrics.advance_width(charmap.map(c).unwrap()).unwrap()).collect()
    }

    #[test]
    fn digits_already_one_width_are_kept() {
        let defs = crate::theme::font_definitions();
        let lilex = defs.font_data["lilex"].font.clone();
        let widths = digit_widths((*lilex).as_ref());
        assert!(widths.iter().all(|w| *w == widths[0]), "{widths:?}");
        let lib = library();
        for font in ["JetBrains Mono", "Lilex", "IBM Plex Mono"] {
            assert_eq!(lib.digits(font), Digits::Even, "{font}");
        }
        assert_eq!(lib.digits("No Such Font"), Digits::Uneven);
        // So numbers in Lilex are drawn in Lilex, not the editor's font.
        let table = TableText { font: "Lilex".into(), ..TableText::default() };
        let look = TextLook::new(&table, &EditorText::default(), 1.0);
        assert_eq!(look.number, FontId::new(12.5, family("Lilex", 400)));
        // IBM Plex Sans isn't monospaced, but its own digits are all one width.
        let plex = defs.font_data["plex-sans"].font.clone();
        let widths = digit_widths((*plex).as_ref());
        assert!(widths.iter().all(|w| *w == widths[0]), "{widths:?}");
        assert_eq!(lib.digits("IBM Plex Sans"), Digits::Even);
        let table = TableText { font: "IBM Plex Sans".into(), weight: 500, ..TableText::default() };
        let look = TextLook::new(&table, &EditorText::default(), 1.0);
        assert_eq!(look.number, FontId::new(12.5, family("IBM Plex Sans", 500)));
        assert_eq!(look.number, look.cell);
    }

    /// Every bundled font draws each character as itself, with the features
    /// egui turns on: no ligature or contextual alternate makes `->` an arrow
    /// or the x in `1920x1080` a × (UI-9). Another form of the same character
    /// is fine (Inter's colon raised between digits, `colon.case`), and so are
    /// ligatures that join letters, like IBM Plex Sans's fi.
    #[test]
    fn bundled_fonts_draw_values_as_typed() {
        let text = "1920x1080 3 x 4 a->b <- --> <-> => <= != :: 12:30 -- --- ...";
        let defs = crate::theme::font_definitions();
        for bundled in &BUNDLED {
            let data = defs.font_data[bundled.key].font.clone();
            let data: &[u8] = (*data).as_ref();
            let font = harfrust::Font::new(data.to_vec(), 0).unwrap();
            let mut shaped = harfrust::Buffer::new();
            shaped.push_str(text);
            shaped.guess_segment_properties();
            harfrust::shape(&harfrust::ShaperFont::new(&font), &mut shaped, harfrust::ShapeOptions::new())
                .unwrap();
            let skrifa = FontRef::new(data).unwrap();
            let (names, charmap) = (skrifa.glyph_names(), skrifa.charmap());
            let name = |glyph| names.get(glyph).unwrap().as_str().to_owned();
            let drawn: Vec<String> = shaped
                .glyph_infos()
                .iter()
                .map(|g| name(skrifa::GlyphId::new(g.glyph_id)).split('.').next().unwrap().to_owned())
                .collect();
            let typed: Vec<String> = text.chars().map(|c| name(charmap.map(c).unwrap())).collect();
            assert_eq!(drawn, typed, "{}", bundled.name);
        }
    }

    #[test]
    fn a_tabular_copy_draws_every_digit_one_width() {
        let defs = crate::theme::font_definitions();
        let inter = defs.font_data["inter"].font.clone();
        let inter: &[u8] = (*inter).as_ref();
        let before = digit_widths(inter);
        assert!(before.iter().any(|w| *w != before[0]), "Inter's own digits differ: {before:?}");
        let copy = tabular_digits(inter, 0).expect("Inter has tabular digits");
        let after = digit_widths(&copy);
        assert!(after.iter().all(|w| *w == after[0]), "{after:?}");
        // Monospaced fonts' digits line up already.
        let mono = defs.font_data["lilex"].font.clone();
        assert!(tabular_digits((*mono).as_ref(), 0).is_none());
        let lib = library();
        assert_eq!(lib.digits("Inter"), Digits::Tabular);
        // egui asks for the copy by its family.
        let fonts = lib.fonts_for_family(&tabular_family("Inter", 400));
        assert_eq!(fonts[0].name, "inter@400+tnum");
    }
}
