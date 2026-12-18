//! While fonts are tried out: every piece of text drawn in a color for the
//! font setting it comes from, overriding the colors the app gives it, to see
//! which is which. Data table blue, editor green, interface magenta, labels
//! orange. Off unless switched on in Settings → Appearance, which offers it
//! only while `feature_font_debug::ENABLED` is on.
//!
//! Text is told apart by its egui family: the interface's sans and semibold
//! families, its monospaced one (the labels), and the `font:` families of
//! the data table and the editor, by font name and, when both are the same
//! font, by size.

use egui::epaint::{ClippedShape, Shape};
use egui::layers::ShapeIdx;
use egui::text::LayoutJob;
use egui::{Color32, FontFamily, FontId, LayerId, Painter, Rect};

use crate::fonts;

pub const TABLE: Color32 = Color32::from_rgb(0x25, 0x63, 0xEB);
pub const EDITOR: Color32 = Color32::from_rgb(0x16, 0xA3, 0x4A);
pub const INTERFACE: Color32 = Color32::from_rgb(0xDB, 0x27, 0x77);
pub const LABELS: Color32 = Color32::from_rgb(0xEA, 0x58, 0x0C);

fn on_id() -> egui::Id {
    egui::Id::unique("ottosql-font-colors")
}

/// Whether the switch is on: never while the app doesn't offer it.
pub fn on(ctx: &egui::Context) -> bool {
    crate::feature_font_debug::ENABLED && ctx.data(|d| d.get_temp::<bool>(on_id())).unwrap_or(false)
}

pub fn set(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(on_id(), on));
}

/// Recolors every text shape painted so far this pass in this window, when
/// the switch is on. Runs last in each window's UI.
pub fn recolor(ctx: &egui::Context) {
    if !on(ctx) {
        return;
    }
    let look = fonts::look(ctx);
    let table = font_name(&look.cell.family);
    let editor = font_name(&look.editor.family);
    let editor_sizes = [look.editor.size, look.gutter.size];
    let color_of = |font: &FontId| -> Option<Color32> {
        match &font.family {
            FontFamily::Proportional => Some(INTERFACE),
            FontFamily::Monospace => Some(LABELS),
            FontFamily::Name(name) if &**name == crate::theme::SEMIBOLD => Some(INTERFACE),
            family @ FontFamily::Name(_) => {
                let name = font_name(family)?;
                let is_table = Some(name) == table;
                let is_editor = Some(name) == editor;
                match (is_table, is_editor) {
                    (true, false) => Some(TABLE),
                    (false, true) => Some(EDITOR),
                    // The same font for both: the editor's sizes are its own.
                    (true, true) => Some(if editor_sizes.contains(&font.size) { EDITOR } else { TABLE }),
                    (false, false) => None,
                }
            }
        }
    };

    // Shapes are copied out, recolored (which lays text out again, and that
    // needs the context), then put back.
    let mut layers: Vec<LayerId> = ctx.memory(|m| m.layer_ids().collect());
    layers.push(LayerId::background());
    let painter = Painter::new(ctx.clone(), LayerId::debug(), Rect::EVERYTHING);
    for layer in layers {
        let shapes: Vec<ClippedShape> = ctx
            .graphics(|g| g.get(layer).map(|list| list.all_entries().cloned().collect()).unwrap_or_default());
        let recolored: Vec<(usize, ClippedShape)> = shapes
            .into_iter()
            .enumerate()
            .filter_map(|(i, mut clipped)| {
                recolor_shape(&mut clipped.shape, &painter, &color_of).then_some((i, clipped))
            })
            .collect();
        if recolored.is_empty() {
            continue;
        }
        ctx.graphics_mut(|g| {
            let list = g.entry(layer);
            for (i, clipped) in recolored {
                list.set(ShapeIdx(i), clipped.clip_rect, clipped.shape);
            }
        });
    }
}

/// Whether anything in the shape was text, now recolored.
fn recolor_shape(
    shape: &mut Shape,
    painter: &Painter,
    color_of: &impl Fn(&FontId) -> Option<Color32>,
) -> bool {
    match shape {
        Shape::Text(text) => {
            let mut job: LayoutJob = (*text.galley.job).clone();
            let mut any = false;
            for section in &mut job.sections {
                if let Some(color) = color_of(&section.format.font_id) {
                    section.format.color = color;
                    any = true;
                }
            }
            if any {
                text.galley = painter.layout_job(job);
                text.override_text_color = None;
            }
            any
        }
        Shape::Vec(shapes) => {
            shapes.iter_mut().fold(false, |any, s| recolor_shape(s, painter, color_of) | any)
        }
        _ => false,
    }
}

/// "Geist Mono" from `font:Geist Mono@400`.
fn font_name(family: &FontFamily) -> Option<&str> {
    let FontFamily::Name(name) = family else { return None };
    let rest = name.strip_prefix("font:")?;
    Some(rest.rsplit_once('@').map_or(rest, |(name, _)| name))
}
