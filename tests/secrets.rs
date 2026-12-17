//! Settings → Secrets (design/secret-storage, decided 2026-12-12): what saved
//! passwords and AI keys are locked to, this computer or your Keychain,
//! switched both ways with a click. The real Keychain is never asked: each
//! test's vault gives its own keys, or refuses.

mod common;

use std::sync::Arc;

use common::*;
use egui::accesskit::Toggled;
use egui::{Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::ai::{ApiKeys, Provider};
use ottosql::secrets::{FileSecrets, SecretStore};
use ottosql::vault::{Vault, store_name};
use uuid::Uuid;

const STORE: [u8; 32] = [7; 32];
const COMPUTER: [u8; 32] = [9; 32];

fn vault() -> Arc<Vault> {
    Arc::new(Vault::with_keys(Ok(STORE), Ok(COMPUTER)))
}

/// Two passwords and an AI key, saved as the app saves them.
fn saved(fx: &Fixture, vault: &Arc<Vault>) -> Uuid {
    let path = FileSecrets::beside(&fx.library_path());
    let (passwords, _) = FileSecrets::open(path.clone(), vault.clone());
    let id = Uuid::new_v4();
    passwords.set(id, "dba-secret").unwrap();
    passwords.set(Uuid::new_v4(), "ssh-secret").unwrap();
    let (keys, _) = ApiKeys::open(ApiKeys::beside(&path), vault.clone());
    keys.set(Provider::Anthropic, "sk-ant-key").unwrap();
    id
}

fn open_secrets(app: &mut App) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    wait_until(app, "the settings window", |a| {
        a.state().settings_open() && a.query_by_role_and_label(Role::Tab, "Secrets").is_some()
    });
    app.get_by_role_and_label(Role::Tab, "Secrets").click();
    app.run_ok();
}

fn chosen(app: &App, label: &str) -> bool {
    app.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled() == Some(Toggled::True)
}

fn files(fx: &Fixture) -> (String, String) {
    let path = FileSecrets::beside(&fx.library_path());
    (std::fs::read_to_string(&path).unwrap(), std::fs::read_to_string(ApiKeys::beside(&path)).unwrap())
}

#[test]
fn secrets_are_locked_to_this_computer_and_switch_both_ways() {
    let fx = Fixture::new();
    let vault = vault();
    let id = saved(&fx, &vault);
    let mut app = fx.harness_with_files(Theme::Light, 1.0, vault.clone());
    open_secrets(&mut app);
    assert!(chosen(&app, "This computer"), "the default");
    assert!(app.query_by_label("2 passwords · 1 AI key").is_some());

    app.get_by_role_and_label(Role::RadioButton, store_name()).click();
    wait_until(&mut app, "the switch", |a| a.query_by_label_contains("locked to").is_some());
    assert!(app.query_by_label_contains("All 3 locked to").is_some());
    assert!(chosen(&app, store_name()));
    let (passwords, keys) = files(&fx);
    assert!(passwords.contains("\"credential-store\"") && keys.contains("\"credential-store\""));
    // They open with the store's key alone now.
    let store_only = Arc::new(Vault::with_keys(Ok(STORE), Err("not this computer".into())));
    let (reopened, _) = FileSecrets::open(FileSecrets::beside(&fx.library_path()), store_only);
    assert_eq!(reopened.get(id).unwrap().as_deref(), Some("dba-secret"));

    app.get_by_role_and_label(Role::RadioButton, "This computer").click();
    wait_until(&mut app, "the switch back", |a| {
        a.query_by_label_contains("locked to this computer").is_some()
    });
    let (passwords, keys) = files(&fx);
    assert!(passwords.contains("\"computer\"") && keys.contains("\"computer\""));
    let computer_only = Arc::new(Vault::with_keys(Err("no keychain".into()), Ok(COMPUTER)));
    let (reopened, _) = FileSecrets::open(FileSecrets::beside(&fx.library_path()), computer_only);
    assert_eq!(reopened.get(id).unwrap().as_deref(), Some("dba-secret"));
}

/// Deny in the Keychain's question: nothing moves, and it says so.
#[test]
fn a_keychain_that_says_no_moves_nothing() {
    let fx = Fixture::new();
    saved(&fx, &vault());
    let before = files(&fx);
    let refusing =
        Arc::new(Vault::with_keys(Err("couldn't reach the Keychain: denied".into()), Ok(COMPUTER)));
    let mut app = fx.harness_with_files(Theme::Light, 1.0, refusing);
    open_secrets(&mut app);
    app.get_by_role_and_label(Role::RadioButton, store_name()).click();
    wait_until(&mut app, "the refusal", |a| a.query_by_label_contains("Nothing moved").is_some());
    assert!(app.query_by_label("Nothing moved: couldn't reach the Keychain: denied.").is_some());
    assert!(chosen(&app, "This computer"));
    assert_eq!(files(&fx), before);
}

/// Saved on another computer, a password won't open here: Settings says how
/// many, and connecting says to type it.
#[test]
fn passwords_from_another_computer_are_counted() {
    let fx = Fixture::new();
    saved(&fx, &Arc::new(Vault::with_keys(Ok(STORE), Ok([1; 32]))));
    let mut app = fx.harness_with_files(Theme::Light, 1.0, vault());
    open_secrets(&mut app);
    let note =
        "3 were locked to another computer and can't be opened here: type each again when it connects.";
    assert!(app.query_by_label(note).is_some());
}

#[test]
fn render_settings_secrets() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let vault = vault();
        saved(&fx, &vault);
        let mut app = fx.harness_with_files(theme, 2.0, vault);
        open_secrets(&mut app);
        app.render().unwrap().save(out.join(format!("settings-secrets-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::RadioButton, store_name()).click();
        wait_until(&mut app, "the switch", |a| a.query_by_label_contains("locked to").is_some());
        app.render().unwrap().save(out.join(format!("settings-secrets-moved-{name}.png"))).unwrap();
    }
}
