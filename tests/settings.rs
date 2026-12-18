//! The Settings window: the theme, and the fonts of the data table and the
//! query editor. Under the test harness egui draws it inside the main window.

mod common;

use common::*;
use egui::{FontId, Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::fonts::{self, family};
use ottosql::settings::{Density, ThemeChoice};
use std::time::Duration;

fn open_settings(app: &mut App) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    wait_until(app, "the settings window", |a| {
        a.state().settings_open() && a.query_by_role_and_label(Role::Tab, "Data table").is_some()
    });
}

/// Waits for the installed fonts to be read. There are hundreds on a Mac, and
/// on a busy machine reading them can take longer than the usual 15 seconds.
fn installed_fonts(app: &mut App) {
    wait_until_within(app, "the installed fonts", Duration::from_secs(90), |_| {
        fonts::library().fonts(false).1.is_some()
    });
}

fn section(app: &mut App, name: &str) {
    app.get_by_role_and_label(Role::Tab, name).click();
    app.run_ok();
}

/// Opens the Font list and picks `font`, searching for it first.
fn pick_font(app: &mut App, font: &str) {
    app.get_by_role_and_label(Role::ComboBox, "Font").click();
    app.run_ok();
    app.get_by_label("Search fonts").type_text(font);
    app.run_ok();
    app.get_by_role_and_label(Role::ListBoxOption, font).click();
    app.run_ok();
}

fn saved(fx: &Fixture) -> String {
    std::fs::read_to_string(fx.settings_path()).unwrap_or_default()
}

#[test]
fn the_theme_switches_every_window_and_is_saved() {
    let (fx, mut app) = app_with_sample();
    connect(&mut app);
    // ⌘, from the data window.
    open_settings(&mut app);
    assert_eq!(app.ctx.theme(), Theme::Light);

    app.get_by_role_and_label(Role::RadioButton, "Dark").click();
    app.run_ok();
    assert_eq!(app.ctx.theme(), Theme::Dark);
    assert_eq!(app.state().theme(), ThemeChoice::Dark);
    assert!(saved(&fx).contains("\"dark\""), "{}", saved(&fx));

    app.get_by_role_and_label(Role::RadioButton, "Light").click();
    app.run_ok();
    assert_eq!(app.ctx.theme(), Theme::Light);
    assert!(saved(&fx).contains("\"light\""));
}

#[test]
fn settings_open_once_and_command_w_closes_them() {
    let (_fx, mut app) = app_with_sample();
    open_settings(&mut app);
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    app.run_ok();
    assert_eq!(app.query_all_by_role_and_label(Role::Tab, "Data table").count(), 1);

    app.key_press_modifiers(Modifiers::COMMAND, Key::W);
    app.run_ok();
    assert!(!app.state().settings_open());
    assert!(app.query_by_role_and_label(Role::Tab, "Data table").is_none());
}

#[test]
fn the_table_font_size_and_row_height_apply_and_are_saved() {
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Data table");

    pick_font(&mut app, "JetBrains Mono");
    let look = fonts::look(&app.ctx);
    assert_eq!(look.cell, FontId::new(12.5, family("JetBrains Mono", 400)));
    // A monospaced table font draws numbers itself.
    assert_eq!(look.number.family, family("JetBrains Mono", 400));
    assert!(app.query_by_label_contains("JetBrains Mono is monospaced").is_some());

    app.get_by_label("Larger").click();
    app.run_ok();
    app.get_by_role_and_label(Role::RadioButton, "Roomy").click();
    app.run_ok();
    let look = fonts::look(&app.ctx);
    assert_eq!((look.cell.size, look.row_height), (13.0, 34.0));
    let table = &app.state().settings().table;
    assert_eq!((table.font.as_str(), table.size, table.density), ("JetBrains Mono", 13.0, Density::Roomy));
    let file = saved(&fx);
    assert!(file.contains("\"JetBrains Mono\"") && file.contains("\"roomy\""), "{file}");

    app.get_by_label("Restore defaults").scroll_to_me();
    app.run_ok();
    app.get_by_label("Restore defaults").click();
    app.run_ok();
    assert_eq!(fonts::look(&app.ctx).row_height, 28.0);
    assert_eq!(app.state().settings().table.font, "Inter");
}

#[test]
fn the_editor_offers_only_monospaced_fonts() {
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Query editor");
    app.get_by_role_and_label(Role::ComboBox, "Font").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "JetBrains Mono").is_some());
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "Lilex").is_some());
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "IBM Plex Mono").is_some());
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "IBM Plex Sans").is_none());
    // Escape closes the list without changing anything.
    app.key_press(Key::Escape);
    app.run_ok();
    assert!(app.query_by_label("Search fonts").is_none());

    pick_font(&mut app, "JetBrains Mono");
    app.get_by_label("Smaller").click();
    app.run_ok();
    // The editor's weight (Regular by default) carries over to the new font.
    assert_eq!(fonts::look(&app.ctx).editor, FontId::new(12.0, family("JetBrains Mono", 400)));
    assert_eq!(app.state().settings().editor.font, "JetBrains Mono");
    let file: serde_json::Value = serde_json::from_str(&saved(&fx)).unwrap();
    assert_eq!(file["editor"]["font"], "JetBrains Mono");
}

fn weight(app: &App) -> Option<String> {
    app.get_by_role_and_label(Role::ComboBox, "Weight").accesskit_node().value()
}

fn ticked(app: &App, name: &str) -> bool {
    let item = app.get_by_role_and_label(Role::MenuItemRadio, name);
    item.accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

fn open_weights(app: &mut App) {
    app.get_by_role_and_label(Role::ComboBox, "Weight").click();
    app.run_ok();
}

#[test]
fn the_weight_menu_offers_the_named_weights_the_font_has() {
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Query editor");
    assert_eq!(weight(&app).as_deref(), Some("Regular"));
    // A menu beside the font, not a slider; no note says which weights there are.
    assert!(app.query_by_role(Role::Slider).is_none());
    assert!(app.query_by_label_contains("comes in").is_none());

    // Lilex, the editor's default, is variable: Regular · 450 · Medium · 550 ·
    // SemiBold, the half steps by their numbers, and nothing finer.
    open_weights(&mut app);
    for name in ["Regular", "450", "Medium", "550", "SemiBold"] {
        assert!(app.query_by_role_and_label(Role::MenuItemRadio, name).is_some(), "{name}");
    }
    assert!(app.query_by_role_and_label(Role::MenuItemRadio, "410").is_none());
    let items: Vec<String> =
        app.query_all_by_role(Role::MenuItemRadio).filter_map(|n| n.accesskit_node().label()).collect();
    assert_eq!(items, ["Regular", "450", "Medium", "550", "SemiBold"], "in order");
    assert!(ticked(&app, "Regular"));
    app.get_by_role_and_label(Role::MenuItemRadio, "Medium").click();
    app.run_ok();
    assert_eq!(weight(&app).as_deref(), Some("Medium"));
    assert_eq!(fonts::look(&app.ctx).editor.family, family("Lilex", 500));
    assert!(saved(&fx).contains("\"weight\": 500"), "{}", saved(&fx));

    // JetBrains Mono is variable too: the weight carries over as it is.
    pick_font(&mut app, "JetBrains Mono");
    assert_eq!(weight(&app).as_deref(), Some("Medium"));
    assert_eq!(fonts::look(&app.ctx).editor.family, family("JetBrains Mono", 500));

    // Menlo comes in Regular alone: the menu shows it, greyed out. Menlo is macOS's own, and no
    // font Linux and Windows both have comes in one weight only.
    if cfg!(target_os = "macos") {
        app.get_by_role_and_label(Role::ComboBox, "Font").click();
        // Asked of the library: the list's "Reading installed fonts…" line can be
        // out of view.
        installed_fonts(&mut app);
        app.get_by_label("Search fonts").type_text("Menlo");
        app.run_ok();
        app.get_by_role_and_label(Role::ListBoxOption, "Menlo").click();
        app.run_ok();
        assert_eq!(weight(&app).as_deref(), Some("Regular"));
        assert!(app.get_by_role_and_label(Role::ComboBox, "Weight").accesskit_node().is_disabled());
        // The weight picked stays, for a font that has it.
        assert_eq!(app.state().settings().editor.weight, 500);
    }
}

/// The slider went in steps of 10; a weight it saved between the menu's is
/// kept, and shown by its number, until another is picked.
#[test]
fn a_weight_saved_between_the_named_ones_stays_until_another_is_picked() {
    let fx = Fixture::new();
    std::fs::write(fx.settings_path(), r#"{ "editor": { "weight": 470 } }"#).unwrap();
    let mut app = fx.harness(Theme::Light);
    open_settings(&mut app);
    section(&mut app, "Query editor");
    assert_eq!(weight(&app).as_deref(), Some("470"));
    open_weights(&mut app);
    for name in ["Regular", "450", "Medium", "550", "SemiBold"] {
        assert!(!ticked(&app, name), "{name}");
    }
    app.get_by_role_and_label(Role::MenuItemRadio, "SemiBold").click();
    app.run_ok();
    assert_eq!(weight(&app).as_deref(), Some("SemiBold"));
    assert_eq!(app.state().settings().editor.weight, 600);
    assert_eq!(fonts::look(&app.ctx).editor.family, family("Lilex", 600));
}

#[test]
fn the_write_question_can_be_turned_back_on() {
    let (fx, mut app) = app_with_sample();
    let mut running = ottosql::settings::running(&app.ctx);
    running.confirm_writes = false;
    ottosql::settings::set_running(&app.ctx, running);
    open_settings(&mut app);
    section(&mut app, "Query editor");
    app.get_by_label("Ask before running SQL that changes data on Staging and Prod connections").click();
    app.run_ok();
    assert!(ottosql::settings::running(&app.ctx).confirm_writes);
    assert!(saved(&fx).contains("\"confirm_writes\": true"), "{}", saved(&fx));
}

/// List | Tabs lives in the data windows, and is saved with the rest.
#[test]
fn the_structure_view_s_tabs_are_saved_with_the_settings() {
    let (fx, mut app) = app_with_sample();
    ottosql::settings::set_structure_tabs(&app.ctx, true);
    open_settings(&mut app);
    section(&mut app, "Data table");
    app.get_by_label("Shade every other row").click();
    app.run_ok();
    assert!(saved(&fx).contains("\"structure_tabs\": true"), "{}", saved(&fx));
    let (loaded, _) = ottosql::settings::Settings::load(fx.settings_path());
    assert!(loaded.structure_tabs);
}

/// Font colors, for trying fonts out: off, text keeps the app's colors; on,
/// each piece takes the color of the font setting it comes from, in every
/// window, and the switch is saved. Only while the app offers it.
#[test]
fn font_colors_color_text_by_its_font_setting_once_switched_on() {
    use ottosql::font_colors::{INTERFACE, LABELS, TABLE};
    if !ottosql::feature_font_debug::ENABLED {
        return;
    }
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    let color = |app: &App, text: &str| {
        let found = painted(app).into_iter().find(|(t, ..)| t == text);
        found.unwrap_or_else(|| panic!("“{text}” isn't drawn")).1.color
    };
    assert!(!ottosql::font_colors::on(&app.ctx));
    let before = [color(&app, "Appearance"), color(&app, "PREVIEW"), color(&app, "2019-02-07")];
    assert!(before.iter().all(|c| ![INTERFACE, LABELS, TABLE].contains(c)), "{before:?}");

    app.get_by_label("Color text by the font setting it comes from").click();
    app.run_ok();
    assert!(ottosql::font_colors::on(&app.ctx));
    assert_eq!(color(&app, "Appearance"), INTERFACE);
    assert_eq!(color(&app, "PREVIEW"), LABELS);
    assert_eq!(color(&app, "2019-02-07"), TABLE);
    // The Connections window behind, too.
    assert_eq!(color(&app, "+ New connection"), INTERFACE);
    assert!(saved(&fx).contains("\"font_colors\": true"), "{}", saved(&fx));

    app.get_by_label("Color text by the font setting it comes from").click();
    app.run_ok();
    assert_ne!(color(&app, "Appearance"), INTERFACE);
    assert!(saved(&fx).contains("\"font_colors\": false"), "{}", saved(&fx));
}

/// While the app doesn't offer Font colors, Settings has no row for it, and
/// text keeps the app's colors even with it saved as on (2026-12-18).
#[test]
fn font_colors_are_hidden_and_ignored_while_the_app_doesn_t_offer_them() {
    use ottosql::font_colors::{INTERFACE, LABELS, TABLE};
    if ottosql::feature_font_debug::ENABLED {
        return;
    }
    let (fx, mut app) = app_with_sample();
    ottosql::font_colors::set(&app.ctx, true);
    open_settings(&mut app);
    assert!(app.query_by_label("Color text by the font setting it comes from").is_none());
    assert!(painted(&app).iter().all(|(t, ..)| t != "Font colors"), "no row for it");
    assert!(!ottosql::font_colors::on(&app.ctx));
    let colors: Vec<_> = painted(&app)
        .into_iter()
        .filter(|(t, ..)| ["Appearance", "PREVIEW", "2019-02-07"].contains(&t.as_str()))
        .map(|(_, format, _)| format.color)
        .collect();
    assert!(colors.len() >= 3, "each drawn: {colors:?}");
    assert!(colors.iter().all(|c| ![INTERFACE, LABELS, TABLE].contains(c)), "{colors:?}");
    drop(fx);
}

/// Column types switch off for the data table: the preview's headers show
/// names alone, and the switch is saved.
#[test]
fn column_types_switch_off_in_the_data_tables_headers() {
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Data table");
    let header = |app: &App| painted(app).into_iter().map(|(t, ..)| t).find(|t| t.starts_with("signed_up"));
    assert_eq!(header(&app).as_deref(), Some("signed_update"));

    let switch = "Show each column's type beside its name";
    app.get_by_label(switch).scroll_to_me();
    app.get_by_label(switch).click();
    app.run_ok();
    assert_eq!(header(&app).as_deref(), Some("signed_up"));
    assert!(saved(&fx).contains("\"column_types\": false"), "{}", saved(&fx));
}

/// Row stripes, on by default, switch off for the data table, every
/// window's, and that's saved.
#[test]
fn row_stripes_switch_off_and_that_is_saved() {
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Data table");
    assert!(ottosql::fonts::look(&app.ctx).row_stripes);
    app.get_by_label("Shade every other row").click();
    app.run_ok();
    assert!(!ottosql::fonts::look(&app.ctx).row_stripes);
    assert!(saved(&fx).contains("\"row_stripes\": false"), "{}", saved(&fx));
}

/// The sections, and the font list open, in each theme.
/// The interface's size zooms every window, Settings too; the data table and
/// the editor keep their sizes (proposal 16).
#[test]
fn the_interface_size_scales_all_but_the_table_and_editor() {
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    app.get_by_role_and_label(Role::RadioButton, "Extra large").click();
    app.run_ok();
    assert_eq!(app.ctx.zoom_factor(), 1.25);
    // Drawn 1.25 times bigger by the zoom, so as set: 12.5 pt, 28-point rows.
    let look = fonts::look(&app.ctx);
    assert_eq!((look.cell.size, look.editor.size, look.row_height), (10.0, 10.0, 22.4));
    assert!(saved(&fx).contains("\"extra-large\""), "{}", saved(&fx));

    app.get_by_role_and_label(Role::RadioButton, "Medium").click();
    app.run_ok();
    assert_eq!(app.ctx.zoom_factor(), 1.0);
    assert_eq!(fonts::look(&app.ctx).cell.size, 12.5);
}

/// The interface's font and its labels' are picked like the table's; the
/// labels' list offers monospaced fonts only. egui's families then start
/// with them.
#[test]
fn the_interface_and_its_labels_take_the_fonts_picked() {
    let (fx, mut app) = app_with_sample();
    open_settings(&mut app);
    app.get_by_role_and_label(Role::ComboBox, "Labels").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::ListBoxOption, "IBM Plex Sans").is_none());
    app.get_by_role_and_label(Role::ListBoxOption, "Lilex").click();
    app.run_ok();
    // The interface's own list offers every font, monospaced ones too.
    pick_font(&mut app, "JetBrains Mono");
    let interface = &app.state().settings().interface;
    assert_eq!((interface.font.as_str(), interface.labels.as_str()), ("JetBrains Mono", "Lilex"));
    assert!(saved(&fx).contains("\"labels\": \"Lilex\""), "{}", saved(&fx));
    app.run_ok();
    let ctx = app.ctx.clone();
    let first = move |family: egui::FontFamily| ctx.fonts(|f| f.definitions().families[&family][0].clone());
    assert_eq!(first(egui::FontFamily::Proportional), "jetbrains-mono@400");
    assert_eq!(first(egui::FontFamily::Monospace), "lilex@400");

    // Below the preview: the section scrolls to it.
    app.get_by_label("Restore defaults").scroll_to_me();
    app.run_ok();
    app.get_by_label("Restore defaults").click();
    app.run_ok();
    assert_eq!(app.state().settings().interface, ottosql::settings::InterfaceText::default());
    // Inter, the interface's font by default, and JetBrains Mono, the labels'.
    assert_eq!(first(egui::FontFamily::Proportional), "inter@400");
    assert_eq!(first(egui::FontFamily::Monospace), "jetbrains-mono@400");
}

/// The font list is as tall as its lines, up to its limit, however short a
/// search made it: once the search is cleared, and when it's opened again.
#[test]
fn the_font_list_grows_back_after_a_search() {
    let (_fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Query editor");
    let options = |app: &App| app.query_all_by_role(Role::ListBoxOption).count();
    app.get_by_role_and_label(Role::ComboBox, "Font").click();
    installed_fonts(&mut app);
    let full = options(&app);

    app.get_by_label("Search fonts").type_text("JetBrains");
    app.run_ok();
    assert!(options(&app) < full);
    app.get_by_label("Search fonts").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    app.run_ok();
    assert_eq!(options(&app), full, "the search cleared");

    app.get_by_label("Search fonts").type_text("JetBrains");
    app.run_ok();
    app.get_by_role_and_label(Role::ListBoxOption, "JetBrains Mono").click();
    app.run_ok();
    app.get_by_role_and_label(Role::ComboBox, "Font").click();
    app.run_ok();
    assert_eq!(options(&app), full, "opened again");
}

/// A monospaced font's digits are one width already, so numbers and dates
/// stay in it, and there's nothing to turn on or off; as do IBM Plex Sans's,
/// which isn't monospaced.
#[test]
fn numbers_in_a_font_with_even_digits_stay_in_it() {
    let (_fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Data table");
    pick_font(&mut app, "JetBrains Mono");
    let note = app.get_by_label("JetBrains Mono is monospaced, so digits already line up");
    assert!(note.accesskit_node().is_disabled());
    assert_eq!(fonts::look(&app.ctx).number, FontId::new(12.5, family("JetBrains Mono", 400)));

    pick_font(&mut app, "IBM Plex Sans");
    let note = app.get_by_label("IBM Plex Sans's digits are all one width, so they already line up");
    assert!(note.accesskit_node().is_disabled());
    let look = fonts::look(&app.ctx);
    assert_eq!(look.number, FontId::new(12.5, family("IBM Plex Sans", 400)));
    let painter = egui::Painter::new(app.ctx.clone(), egui::LayerId::background(), egui::Rect::EVERYTHING);
    let width =
        |text: &str| painter.layout_no_wrap(text.into(), look.number.clone(), egui::Color32::WHITE).size().x;
    assert_eq!(width("1111"), width("8888"));
    assert!(width("iiii") < width("MMMM"), "IBM Plex Sans isn't monospaced");
}

/// Inter's digits differ in width; numbers and dates in the data table are
/// drawn in its tabular ones, all one width, so they line up down a column.
#[test]
fn numbers_in_inter_line_up_in_its_own_tabular_digits() {
    let (_fx, mut app) = app_with_sample();
    open_settings(&mut app);
    section(&mut app, "Data table");
    assert!(app.query_by_label("Numbers and dates line up, in Inter's own tabular digits").is_some());
    let look = fonts::look(&app.ctx);
    assert_eq!(look.number, FontId::new(12.5, fonts::tabular_family("Inter", 400)));
    let painter = egui::Painter::new(app.ctx.clone(), egui::LayerId::background(), egui::Rect::EVERYTHING);
    let width = |text: &str, font: &FontId| {
        painter.layout_no_wrap(text.into(), font.clone(), egui::Color32::WHITE).size().x
    };
    assert_eq!(width("1111", &look.number), width("8888", &look.number));
    assert!(width("1111", &look.cell) < width("8888", &look.cell), "Inter's own digits differ");

    // Turned off, numbers are drawn as the text is.
    app.get_by_label("Numbers and dates line up, in Inter's own tabular digits").click();
    app.run_ok();
    assert_eq!(fonts::look(&app.ctx).number.family, family("Inter", 400));
}

#[test]
fn render_settings() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        // At 2x, as on a Retina screen.
        let mut app = fx.harness_scaled(theme, 2.0);
        open_settings(&mut app);
        app.render().unwrap().save(out.join(format!("settings-{name}.png"))).unwrap();
        // A change applies the theme picked, System by default; so pick this one.
        let pick = if theme == Theme::Light { "Light" } else { "Dark" };
        app.get_by_role_and_label(Role::RadioButton, pick).click();
        app.get_by_role_and_label(Role::RadioButton, "Extra large").click();
        app.run_ok();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-xl-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::RadioButton, "Medium").click();
        app.run_ok();
        // Font colors on, then off again, where the app offers them.
        if ottosql::feature_font_debug::ENABLED {
            let switch = "Color text by the font setting it comes from";
            app.get_by_label(switch).scroll_to_me();
            app.get_by_label(switch).click();
            app.run_ok();
            app.render().unwrap().save(out.join(format!("settings-colors-{name}.png"))).unwrap();
            app.get_by_label(switch).click();
            app.run_ok();
        }
        section(&mut app, "Data table");
        app.render().unwrap().save(out.join(format!("settings-table-{name}.png"))).unwrap();
        // Column types off, then on again.
        let switch = "Show each column's type beside its name";
        app.get_by_label(switch).scroll_to_me();
        app.get_by_label(switch).click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-table-no-types-{name}.png"))).unwrap();
        app.get_by_label(switch).click();
        app.run_ok();
        // Row stripes off, then on again.
        let stripes = "Shade every other row";
        app.get_by_label(stripes).click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-table-no-stripes-{name}.png"))).unwrap();
        app.get_by_label(stripes).click();
        app.run_ok();
        app.get_by_role_and_label(Role::ComboBox, "Font").click();
        app.run_ok();
        // Let the installed fonts be read, so the list shows them.
        installed_fonts(&mut app);
        app.render().unwrap().save(out.join(format!("settings-fonts-{name}.png"))).unwrap();
        app.key_press(Key::Escape);
        section(&mut app, "Query editor");
        app.render().unwrap().save(out.join(format!("settings-editor-{name}.png"))).unwrap();
        open_weights(&mut app);
        app.get_by_role_and_label(Role::MenuItemRadio, "Medium").hover();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-weights-{name}.png"))).unwrap();
        app.key_press(Key::Escape);
        section(&mut app, "Startup");
        app.render().unwrap().save(out.join(format!("settings-startup-{name}.png"))).unwrap();
        // Off, the Production setting is greyed.
        app.get_by_label("Reopen the windows and tabs open when you quit").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-startup-off-{name}.png"))).unwrap();
    }
}
