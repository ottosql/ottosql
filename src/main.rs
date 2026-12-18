#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
// The program file is named OttoSQL, which Rust would rather see in lower case.
#![allow(non_snake_case)]

use std::sync::Arc;

use ottosql::ConnectApp;
use ottosql::ai::ApiKeys;
use ottosql::last_session::{LastSession, Saved};
use ottosql::library::Library;
use ottosql::secrets::FileSecrets;
use ottosql::settings::Settings;

fn main() -> eframe::Result {
    // Velopack's install, update and uninstall steps run first, and may end the process here.
    // In a copy it didn't install, as under `cargo run`, it does nothing.
    velopack::VelopackApp::build().run();
    // Before anything reads the folder.
    let adopt_warning = Library::adopt_old_folder();
    let path = Library::default_path().unwrap_or_else(|| "connections.json".into());
    let (settings, settings_warning) = Settings::load(Settings::beside(&path));
    // The first launch: nothing saved yet, so a sample to try the app on, a
    // SQLite file with nothing to install (design/sample-database.html, A).
    let first_launch = !path.exists();
    let (mut library, library_warning) = Library::load(path.clone());
    let sample_failure = if first_launch { ottosql::sample::add_shop(&mut library).err() } else { None };
    // The windows open when the app last quit, to open again (WIN-8). The main
    // window shows Connections, or the first of them, where it was.
    let (last_session, saved, session_warning) = LastSession::load(LastSession::beside(&path));
    let reopen = if settings.startup.reopen {
        saved.known(&library).on_screens(&ottosql::last_session::screens())
    } else {
        Saved::default()
    };
    let first = reopen.windows.first();
    let viewport = ottosql::app::first_window(first.and_then(|w| w.position()), first.and_then(|w| w.size()));
    let options = eframe::NativeOptions { viewport, ..Default::default() };

    eframe::run_native(
        ottosql::APP_NAME,
        options,
        Box::new(move |cc| {
            ottosql::theme::install(&cc.egui_ctx);
            // Passwords and AI keys go in files beside the library, encrypted with
            // one key, locked to this computer or to the OS credential store
            // (REQUIREMENTS.md SEC-7); this computer's random value beside them.
            let passwords = FileSecrets::beside(&path);
            let lock = passwords.with_file_name("secrets-lock.json");
            let vault = Arc::new(ottosql::vault::Vault::system(lock));
            let (secrets, secrets_warning) = FileSecrets::open(passwords, vault.clone());
            cc.egui_ctx.set_theme(settings.theme.preference());
            ottosql::fonts::apply(&cc.egui_ctx, &settings.interface, &settings.table, &settings.editor);
            ottosql::font_colors::set(&cc.egui_ctx, settings.font_colors);
            ottosql::quit_hook::install(&cc.egui_ctx);
            ottosql::settings::set_running(&cc.egui_ctx, settings.running.clone());
            ottosql::settings::set_ai(&cc.egui_ctx, settings.ai.clone());
            ottosql::settings::set_structure_tabs(&cc.egui_ctx, settings.structure_tabs);
            ottosql::settings::set_row_side_by_side(&cc.egui_ctx, settings.row_side_by_side);
            // What ran, kept beside the library (QRY-15).
            ottosql::settings::set_history(&cc.egui_ctx, settings.history);
            let history = ottosql::history::History::open(&ottosql::history::History::beside(&path));
            ottosql::history::install(&cc.egui_ctx, Arc::new(history));
            // AI keys sit beside the passwords, in the same kind of file.
            let (keys, keys_warning) =
                ApiKeys::open(ApiKeys::beside(&FileSecrets::beside(&path)), vault.clone());
            // Moved off the credential store this run, once (2026-12-12): its key
            // goes, once neither file needs it.
            use ottosql::secrets::SecretStore as _;
            let in_store = |place| place == Some(ottosql::vault::KeyPlace::CredentialStore);
            let still_needed = in_store(secrets.locked_to()) || in_store(keys.locked_to());
            if (secrets.moved || keys.moved) && !still_needed {
                let _ = vault.forget_store_key();
            }
            ottosql::ai::install(
                &cc.egui_ctx,
                ottosql::ai::Service { keys, api: ottosql::ai::Api::default() },
            );
            let warnings: Vec<String> = [
                adopt_warning,
                library_warning,
                secrets_warning,
                settings_warning,
                keys_warning,
                session_warning,
            ]
            .into_iter()
            .flatten()
            .collect();
            let warning = (!warnings.is_empty()).then(|| warnings.join("\n"));
            let mut app = ConnectApp::new(library, warning, Arc::new(secrets))
                .with_settings(settings)
                .with_last_session(last_session, reopen);
            if let Some(failure) = sample_failure {
                app = app.with_sample_failure(failure);
            }
            // The macOS menu bar, with Settings… in the app menu.
            match ottosql::app::menu::MenuBar::install(&cc.egui_ctx) {
                Ok(menu) => app = app.with_menu(menu),
                Err(e) if cfg!(target_os = "macos") => eprintln!("OttoSQL: no menu bar: {e}"),
                Err(_) => {}
            }
            Ok(Box::new(app))
        }),
    )
}
