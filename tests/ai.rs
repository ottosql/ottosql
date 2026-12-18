//! The AI panel in query tabs, and Settings → AI. The provider is a local
//! stand-in that answers with canned replies and keeps what it was sent.

mod common;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use common::*;
use egui::{Key, Modifiers, Role, Theme};
use egui_kittest::kittest::{NodeT, Queryable};
use ottosql::ai::{self, Api, ApiKeys, Provider, Service};
use ottosql::model::Environment;
use ottosql::settings;
use ottosql::workspace::Action;
use serde_json::{Value, json};

/// A provider's API on a local port: each request gets the next answer, as
/// Anthropic's Messages API would send it; requests are kept.
struct FakeApi {
    url: String,
    seen: Arc<Mutex<Vec<String>>>,
}

fn fake_api(answers: Vec<Value>) -> FakeApi {
    fake_api_after(std::time::Duration::ZERO, answers)
}

/// The same, taking this long over each answer.
fn fake_api_after(delay: std::time::Duration, answers: Vec<Value>) -> FakeApi {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    std::thread::spawn(move || {
        for answer in answers {
            let Ok((mut socket, _)) = listener.accept() else { return };
            let mut request = Vec::new();
            let mut buf = [0u8; 16384];
            loop {
                let n = socket.read(&mut buf).unwrap_or(0);
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).into_owned();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().to_owned())
                        })
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            kept.lock().unwrap().push(String::from_utf8_lossy(&request).into_owned());
            std::thread::sleep(delay);
            let body = answer.to_string();
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(reply.as_bytes());
        }
    });
    FakeApi { url, seen }
}

/// Claude's answer holding `text`.
fn claude(text: &str) -> Value {
    json!({"content": [{"type": "thinking", "thinking": "", "signature": "sig"}, {"type": "text", "text": text}], "stop_reason": "end_turn"})
}

/// The JSON body of the `n`th request.
fn body(api: &FakeApi, n: usize) -> Value {
    let seen = api.seen.lock().unwrap();
    let request = &seen[n];
    serde_json::from_str(&request[request.find("\r\n\r\n").unwrap() + 4..]).unwrap()
}

/// What the panel says before any provider has a key.
const NO_KEYS: &str = "Add an API key from any provider in Settings → AI to use the panel.";

/// The AI set up with an Anthropic key, talking to `api`.
fn set_up(app: &mut WorkspaceApp, api: &FakeApi) {
    let keys = ApiKeys::in_memory();
    keys.set(Provider::Anthropic, "sk-ant-test").unwrap();
    ai::install(&app.ctx, Service { keys, api: Api::at(&api.url) });
}

fn sample(environment: Environment) -> (Fixture, PathBuf, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("sample.sqlite3");
    sample_file(&db, 50);
    let mut app = workspace_tagged(&db, Theme::Light, environment);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
    });
    (fx, db, app)
}

/// Opens a query tab and types `sql` into its editor.
fn query(app: &mut WorkspaceApp, sql: &str) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::T);
    app.run_ok();
    app.get_by_label("SQL editor").focus();
    app.run_ok();
    for ch in sql.chars() {
        if ch == '\n' {
            app.key_press(Key::Escape);
            app.key_press(Key::Enter);
        } else {
            app.event(egui::Event::Text(ch.to_string()));
        }
        app.run_ok();
    }
    app.key_press(Key::Escape);
    app.run_ok();
}

fn editor_text(app: &WorkspaceApp) -> String {
    app.state().workspace.as_ref().unwrap().editor_text().unwrap_or_default().to_owned()
}

fn ask(app: &mut WorkspaceApp, words: &str) {
    app.get_by_label("Message the AI").focus();
    app.run_ok();
    app.get_by_label("Message the AI").type_text(words);
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
}

/// A query tab opens with the AI panel, which says what to set up while
/// there's nothing to ask (2026-12-13). Ask AI, ⌘L and its × close it; Ask
/// AI and ⌘L open it again.
#[test]
fn a_query_tab_opens_with_the_ai_panel_saying_what_to_set_up() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    query(&mut app, "select 1");
    // egui gives a selected button to screen readers as toggled.
    let lit = |app: &WorkspaceApp| {
        app.get_by_role_and_label(Role::Button, "Ask AI").accesskit_node().toggled()
            == Some(egui::accesskit::Toggled::True)
    };
    assert!(app.query_by_label(NO_KEYS).is_some());
    assert!(lit(&app));
    app.get_by_label("Open Settings → AI").click();
    app.run_ok();
    assert!(app.state().actions.contains(&Action::AiSettings), "{:?}", app.state().actions);
    // Ask AI closes it, and opens it again.
    app.get_by_role_and_label(Role::Button, "Ask AI").click();
    app.run_ok();
    assert!(app.query_by_label("Open Settings → AI").is_none() && !lit(&app));
    app.get_by_role_and_label(Role::Button, "Ask AI").click();
    app.run_ok();
    assert!(app.query_by_label("Open Settings → AI").is_some() && lit(&app));
    // So does ⌘L.
    app.key_press_modifiers(Modifiers::COMMAND, Key::L);
    app.run_ok();
    assert!(app.query_by_label("Open Settings → AI").is_none());
    app.key_press_modifiers(Modifiers::COMMAND, Key::L);
    app.run_ok();
    // And the × at its top right closes it.
    app.get_by_role_and_label(Role::Button, "Close the AI panel").click();
    app.run_ok();
    assert!(app.query_by_label("Open Settings → AI").is_none() && !lit(&app));
}

#[test]
fn a_described_query_comes_back_as_a_card_to_insert() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude("Here it is:\n```sql\nselect name from plans order by name;\n```")]);
    set_up(&mut app, &api);
    query(&mut app, "-- plans\n");
    // Open from the start; ⌘L closes it, and opens it again with the cursor in
    // the message box.
    app.key_press_modifiers(Modifiers::COMMAND, Key::L);
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::L);
    app.run_ok();
    assert!(app.get_by_label("Message the AI").is_focused());
    ask(&mut app, "plan names");
    wait_for(&mut app, "Insert at cursor");
    app.get_by_label("Insert at cursor").click();
    app.run_ok();
    assert_eq!(editor_text(&app), "-- plans\nselect name from plans order by name;");
    assert!(app.query_by_label_contains("Put in the editor").is_some());

    let sent = body(&api, 0);
    assert_eq!(sent["model"], "claude-opus-5-5");
    let system = sent["system"][0]["text"].as_str().unwrap();
    assert!(
        system.contains("for their SQLite database") && system.contains("CREATE TABLE plans"),
        "{system}"
    );
    assert_eq!(sent["messages"], json!([{"role": "user", "content": "plan names"}]));
}

#[test]
fn optimize_replaces_the_selection_after_explain_and_undo_brings_it_back() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let rewrite = "select name from plans where seats >= 2;";
    let api = fake_api(vec![
        claude(&format!("Same rows, simpler filter:\n```sql\n{rewrite}\n```")),
        claude("It lists plan names."),
    ]);
    set_up(&mut app, &api);
    let original = "select name from plans where not (seats < 2);";
    query(&mut app, original);
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.run_ok();
    assert!(app.query_by_label("Selection · line 1").is_some());
    app.get_by_role_and_label(Role::Button, "Optimize").click();
    app.run_ok();
    wait_for(&mut app, "Replace selection");
    assert!(app.query_by_label_contains("Ran EXPLAIN · ").is_some());
    let sent = body(&api, 0);
    let question = sent["messages"][0]["content"].as_str().unwrap();
    assert!(question.starts_with("Make this SQL faster"), "{question}");
    assert!(question.contains(original) && question.contains("EXPLAIN for it"), "{question}");

    app.get_by_label("Replace selection").click();
    app.run_ok();
    assert_eq!(editor_text(&app), rewrite);
    assert!(app.get_by_label("SQL editor").is_focused());
    app.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    app.run_ok();
    assert_eq!(editor_text(&app), original);

    // The next question carries the conversation, Claude's turn as it came.
    ask(&mut app, "what does it do?");
    wait_for(&mut app, "It lists plan names.");
    let sent = body(&api, 1);
    assert_eq!(sent["messages"].as_array().unwrap().len(), 3);
    assert_eq!(sent["messages"][1]["content"][0]["signature"], "sig");
}

#[test]
fn a_change_shows_how_many_rows_it_would_touch_without_making_it() {
    let (_fx, db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude(
        "This gives every plan 9 seats:\n```sql\nupdate plans set seats = 9 where seats < 100;\n```\n\
         ```sql count\nselect count(*) from plans where seats < 100;\n```",
    )]);
    set_up(&mut app, &api);
    query(&mut app, "");
    ask(&mut app, "give every plan 9 seats");
    let touched = query_text(&db, "SELECT CAST(count(*) AS TEXT) FROM plans WHERE seats < 100").unwrap();
    wait_for(&mut app, &format!("Changes {touched} rows."));
    assert!(app.query_by_label("changes data").is_some());
    assert_eq!(query_text(&db, "SELECT CAST(seats AS TEXT) FROM plans WHERE id = 1").as_deref(), Some("3"));
}

#[test]
fn failures_say_why_and_try_again_asks_again() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api =
        fake_api(vec![json!({"content": [], "stop_reason": "refusal"}), claude("```sql\nselect 1;\n```")]);
    set_up(&mut app, &api);
    query(&mut app, "");
    ask(&mut app, "anything");
    wait_for(&mut app, "Claude declined to answer that.");
    app.get_by_label("Try again").click();
    app.run_ok();
    wait_for(&mut app, "Insert at cursor");
    // The failed attempt isn't part of the conversation.
    assert_eq!(body(&api, 1)["messages"].as_array().unwrap().len(), 1);
}

/// The line saying EXPLAIN ran is short, "Ran EXPLAIN · 3 ms", and pointing at
/// it says the rest; it and the AI's name are as tall as their text, so the
/// answer follows the thread's 10 points apart (design/ai-explain-note.html,
/// 2026-12-11: the line said where the setting was, 26 points above the name).
#[test]
fn the_explain_line_is_short_and_close_to_the_answer() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude("It lists the plans' names, in order.")]);
    set_up(&mut app, &api);
    query(&mut app, "select name from plans order by name;");
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Explain").click();
    wait_for(&mut app, "It lists the plans");
    let drawn = painted(&app);
    let (line_text, _, line) = drawn.iter().find(|(t, ..)| t.starts_with("Ran EXPLAIN")).expect("the line");
    assert!(line_text.ends_with(" ms") && !line_text.contains("Settings"), "{line_text}");
    // The AI's name under the line, not the panel's header.
    let (_, _, name) = drawn
        .iter()
        .find(|(t, _, r)| t == "Claude Opus 5.5" && r.top() > line.bottom())
        .expect("the AI's name");
    let gap = name.top() - line.bottom();
    assert!((9.0..12.0).contains(&gap), "{gap} between the line and the AI's name");
    let tip = |app: &WorkspaceApp| {
        painted(app).iter().any(|(t, ..)| t.contains("EXPLAIN plans the query without running it"))
    };
    assert!(!tip(&app));
    app.get_by_label_contains("Ran EXPLAIN").hover();
    for _ in 0..40 {
        app.step();
    }
    assert!(tip(&app), "pointing at the line says the rest");
}

/// A question after the schema changed goes with the schema as it is now,
/// saying it changed since the earlier answers; one after nothing changed goes
/// with the same schema, saying nothing (2026-12-11: an index the AI suggested,
/// made, was suggested again).
#[test]
fn a_question_after_the_schema_changed_goes_with_the_new_schema() {
    let (_fx, db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude("First answer."), claude("Second answer."), claude("Third answer.")]);
    set_up(&mut app, &api);
    query(&mut app, "");
    ask(&mut app, "how many plans");
    wait_for(&mut app, "First answer.");
    sqlite_run(&db, "CREATE INDEX plans_seats ON plans (seats)");
    ask(&mut app, "make it faster");
    wait_for(&mut app, "Second answer.");
    ask(&mut app, "and now");
    wait_for(&mut app, "Third answer.");
    let system = |n: usize| body(&api, n)["system"][0]["text"].as_str().unwrap().to_owned();
    let last_question = |n: usize| {
        let sent = body(&api, n);
        let messages = sent["messages"].as_array().unwrap();
        messages.last().unwrap()["content"].as_str().unwrap().to_owned()
    };
    assert!(!system(0).contains("plans_seats"));
    assert!(system(1).contains("CREATE INDEX plans_seats ON plans (seats)"), "{}", system(1));
    assert!(last_question(1).contains("The database's schema has changed since your earlier answers"));
    assert_eq!(system(2), system(1));
    assert_eq!(last_question(2), "and now");
    assert!(!last_question(0).contains("schema has changed"));
}

/// Stop, in Send's place while it waits: the question is left unanswered, in
/// grey rather than an error's red, its answer never shows, and the next
/// question goes without it (2026-12-11).
#[test]
fn stop_leaves_the_question_unanswered_and_its_answer_unshown() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let wait = std::time::Duration::from_millis(1500);
    let api = fake_api_after(wait, vec![claude("Too late."), claude("```sql\nselect 1;\n```")]);
    set_up(&mut app, &api);
    query(&mut app, "");
    ask(&mut app, "anything");
    // Stopped once the AI has the question: before, there's nothing to answer
    // late, and the stand-in would give its first answer to the next question.
    wait_until(&mut app, "the question to reach the AI", |_| !api.seen.lock().unwrap().is_empty());
    assert!(app.query_by_role_and_label(Role::Button, "Send").is_none());
    app.get_by_role_and_label(Role::Button, "Stop").click();
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Stop").is_none());
    assert!(app.query_by_role_and_label(Role::Button, "Send").is_some());
    assert!(app.query_by_label("Try again").is_some());
    let stopped = painted(&app).into_iter().find(|(t, ..)| t == "Stopped").expect("Stopped");
    assert_eq!(stopped.1.color, ottosql::theme::Palette::light().muted);
    // Past when the answer would have come.
    let until = std::time::Instant::now() + wait * 2;
    while std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(50));
        app.step();
    }
    assert!(app.query_by_label_contains("Too late").is_none());
    ask(&mut app, "something else");
    wait_for(&mut app, "Insert at cursor");
    assert_eq!(body(&api, 1)["messages"], json!([{"role": "user", "content": "something else"}]));
}

#[test]
fn the_panel_runs_the_full_height_or_sits_beside_the_editor() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(Vec::new());
    set_up(&mut app, &api);
    query(&mut app, "select 1");
    // Full height by default: the message box is below the run strip.
    let run_all = app.get_by_label("Run all").rect();
    let message = app.get_by_label("Message the AI").rect();
    assert!(message.top() > run_all.top(), "full height: {message:?} below {run_all:?}");

    let mut ai = settings::ai(&app.ctx);
    ai.full_height = false;
    settings::set_ai(&app.ctx, ai);
    app.run_ok();
    let run_all = app.get_by_label("Run all").rect();
    let message = app.get_by_label("Message the AI").rect();
    assert!(message.bottom() < run_all.top(), "beside the editor: {message:?} above {run_all:?}");
}

/// The run strip's buttons, Limit and its dropdown never run under Ask AI,
/// whatever the keys are called (Ctrl+Shift+Enter is far wider than ⇧⌘↩, and
/// off the Mac the run buttons never show theirs),
/// the strip giving up keys, words and then a line as it narrows (found
/// 2026-12-11: Ask AI covered Limit at 1100 points with the AI panel at full
/// height, and wider off the Mac), and the AI panel giving way in the
/// smallest windows so the editor keeps room for the strip's top line.
#[test]
fn the_run_strip_never_runs_under_ask_ai() {
    use egui::os::OperatingSystem;
    let (_fx, _db, mut app) = sample(Environment::Local);
    query(&mut app, "select 1;");
    for os in [OperatingSystem::Mac, OperatingSystem::Windows, OperatingSystem::Nix] {
        app.ctx.set_os(os);
        for full_height in [true, false] {
            let mut ai = ottosql::settings::ai(&app.ctx);
            ai.full_height = full_height;
            ottosql::settings::set_ai(&app.ctx, ai);
            for width in [760.0, 900.0, 1000.0, 1100.0, 1200.0, 1400.0] {
                app.set_size(egui::vec2(width, 800.0));
                app.run_ok();
                let ask = app.get_by_role_and_label(Role::Button, "Ask AI").rect();
                let at = format!("{os:?}, full height {full_height}, {width} pt");
                assert!(ask.right() <= width, "{at}: Ask AI {ask:?} past the window's edge");
                // Off the Mac the run buttons never show their keys, words too long to read in them.
                let keyed = painted(&app)
                    .iter()
                    .any(|(t, ..)| t.starts_with("Run current  ") || t.starts_with("Run all  "));
                if os != OperatingSystem::Mac {
                    assert!(!keyed, "{at}: a run button shows its key");
                } else if !full_height && width >= 1400.0 {
                    assert!(keyed, "{at}: with room, the Mac's run buttons show their keys");
                }
                for (role, label) in
                    [(Role::ComboBox, "Row limit"), (Role::Button, "Run all"), (Role::Button, "Run current")]
                {
                    let r = app.get_by_role_and_label(role, label).rect();
                    assert!(!r.expand(2.0).intersects(ask), "{at}: {label} {r:?} runs under Ask AI {ask:?}");
                    assert!(r.right() <= ask.right(), "{at}: {label} {r:?} runs past the strip");
                }
            }
        }
    }
}

/// The AI panel gives way in a narrow window, no narrower than 200 points,
/// and gets its width back once there's room.
#[test]
fn the_ai_panel_gives_way_in_a_narrow_window_and_comes_back() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    query(&mut app, "select 1;");
    // The panel starts where the editor ends.
    let panel = |app: &mut WorkspaceApp, window: f32| {
        app.set_size(egui::vec2(window, 800.0));
        app.run_ok();
        app.run_ok();
        window - app.get_by_label("SQL editor").rect().right()
    };
    // At its usual 360 points; the editor stops a few points short of it.
    let wide = panel(&mut app, 1400.0);
    let short = wide - 360.0;
    assert!((0.0..12.0).contains(&short), "{wide}");
    let narrow = panel(&mut app, 760.0) - short;
    assert!((199.5..360.0).contains(&narrow), "it gave way, to no less than 200: {narrow}");
    assert!((panel(&mut app, 1400.0) - wide).abs() < 1.0, "its width came back");
}

#[test]
fn a_long_model_name_ends_short_of_new_chat() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude("Hello.")]);
    set_up(&mut app, &api);
    let mut ai = settings::ai(&app.ctx);
    ai.models.insert(Provider::Anthropic, "claude-with-a-name-far-too-long-for-the-panel-header".into());
    settings::set_ai(&app.ctx, ai);
    query(&mut app, "select 1");
    ask(&mut app, "hello");
    wait_for(&mut app, "Hello.");
    let new_chat = app.get_by_role_and_label(Role::Button, "New chat").rect();
    // The header's, above the reply that names its model too.
    let model = app
        .query_all_by_label_contains("claude-with-a-name")
        .map(|node| node.rect())
        .min_by(|a, b| a.top().total_cmp(&b.top()))
        .unwrap();
    assert!(model.right() <= new_chat.left(), "{model:?} runs into {new_chat:?}");
    assert!((model.center().y - new_chat.center().y).abs() < 1.0);
}

#[test]
fn prod_connections_use_the_ai_like_any_other() {
    let (_fx, _db, mut app) = sample(Environment::Prod);
    let api = fake_api(Vec::new());
    set_up(&mut app, &api);
    query(&mut app, "select 1");
    assert!(app.query_by_label("Message the AI").is_some());
}

#[test]
fn with_no_provider_set_up_ask_ai_leads_to_settings() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    query(&mut app, "select 1");
    assert!(app.query_by_label_contains("Ask AI").is_some(), "the button stays");
    // No key yet: any provider's will do, so none is named.
    assert!(app.query_by_label(NO_KEYS).is_some());
    assert!(app.query_by_label("Open Settings → AI").is_some());
    assert!(app.query_by_label("Message the AI").is_none());
    // Another provider's key, not the picked one's: the picked one is named.
    let keys = ApiKeys::in_memory();
    keys.set(Provider::OpenAi, "sk-test").unwrap();
    ai::install(&app.ctx, Service { keys, api: Api::at("http://127.0.0.1:9") });
    app.run_ok();
    assert!(app.query_by_label("Add your Anthropic API key in Settings → AI to use the panel.").is_some());
    // That provider picked, its models not listed yet: one to pick.
    let mut ai_now = settings::ai(&app.ctx);
    ai_now.provider = Provider::OpenAi;
    settings::set_ai(&app.ctx, ai_now);
    app.run_ok();
    assert!(app.query_by_label("Check your OpenAI key in Settings → AI, then pick a model.").is_some());
}

fn type_key(app: &mut App, key: &str) {
    app.get_by_role_and_label(Role::PasswordInput, "API key").focus();
    app.run_ok();
    app.get_by_role_and_label(Role::PasswordInput, "API key").type_text(key);
    app.run_ok();
}

fn open_ai_settings(app: &mut App) {
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    wait_until(app, "the settings window", |a| a.query_by_role_and_label(Role::Tab, "AI").is_some());
    app.get_by_role_and_label(Role::Tab, "AI").click();
    app.run_ok();
}

#[test]
fn settings_have_no_switches_for_the_ai() {
    let (_fx, mut app) = app_with_sample();
    open_ai_settings(&mut app);
    assert!(app.query_by_role_and_label(Role::ComboBox, "Provider").is_some());
    assert!(app.query_by_label("Use AI").is_none());
    assert!(app.query_by_label("Also on Prod connections").is_none());
}

#[test]
fn the_eye_beside_the_key_shows_it_and_hides_it_again() {
    let (_fx, mut app) = app_with_sample();
    let api = fake_api(Vec::new());
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
    open_ai_settings(&mut app);
    type_key(&mut app, "sk-ant-secret");
    let shows_key = |app: &App| painted(app).iter().any(|(t, ..)| t.contains("sk-ant-secret"));
    assert!(!shows_key(&app), "hidden to begin with");

    app.get_by_role_and_label(Role::Button, "Show key").click();
    app.run_ok();
    assert!(shows_key(&app));
    assert!(app.query_by_role_and_label(Role::Button, "Show key").is_none());

    app.get_by_role_and_label(Role::Button, "Hide key").click();
    app.run_ok();
    assert!(!shows_key(&app));

    // Right against the box, and Check key still beside it.
    let (key, eye, check) = (
        app.get_by_role_and_label(Role::PasswordInput, "API key").rect(),
        app.get_by_role_and_label(Role::Button, "Show key").rect(),
        app.get_by_role_and_label(Role::Button, "Check key").rect(),
    );
    assert!(eye.left() >= key.right() && eye.left() - key.right() <= 4.0, "{key:?} {eye:?}");
    assert!(check.left() >= eye.right(), "{eye:?} {check:?}");
}

#[test]
fn deepseek_and_glm_are_on_offer_each_with_its_own_key() {
    let (_fx, mut app) = app_with_sample();
    let api = fake_api(Vec::new());
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
    open_ai_settings(&mut app);
    for (label, provider, lists) in [
        ("DeepSeek", Provider::DeepSeek, "DeepSeek lists its models"),
        ("Z.ai (GLM)", Provider::Zai, "Z.ai lists its models"),
    ] {
        app.get_by_role_and_label(Role::ComboBox, "Provider").click();
        app.run_ok();
        app.get_by_label(label).click();
        app.run_ok();
        assert_eq!(settings::ai(&app.ctx).provider, provider);
        assert!(painted(&app).iter().any(|(t, ..)| t.contains(lists)), "{lists}");
    }
    type_key(&mut app, "glm.secret");
    assert_eq!(ai::service(&app.ctx).keys.get(Provider::Zai).as_deref(), Some("glm.secret"));
    assert_eq!(ai::service(&app.ctx).keys.get(Provider::DeepSeek), None);
}

/// Both lists read alphabetically, Custom coming first among the providers,
/// though a provider still starts on its strongest model, wherever that lands.
#[test]
fn custom_comes_first_and_the_lists_are_otherwise_alphabetical() {
    let (_fx, mut app) = app_with_sample();
    let api = fake_api(vec![json!({"data": [
        {"id": "glm-4.7"}, {"id": "glm-5.3-flash"}, {"id": "GLM-5.1"}, {"id": "glm-5.3"},
    ]})]);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
    open_ai_settings(&mut app);
    let in_order = |app: &App, labels: &[&str]| {
        let tops: Vec<f32> = labels.iter().map(|l| app.get_by_label(l).rect().top()).collect();
        assert!(tops.is_sorted(), "{labels:?} at {tops:?}");
    };

    app.get_by_role_and_label(Role::ComboBox, "Provider").click();
    app.run_ok();
    in_order(
        &app,
        &[
            "Custom (OpenAI-compatible)",
            "Anthropic (Claude)",
            "DeepSeek",
            "Google (Gemini)",
            "OpenAI",
            "OpenRouter (many models)",
            "Z.ai (GLM)",
        ],
    );
    app.get_by_label("Anthropic (Claude)").click();
    app.run_ok();

    // Claude's list, before any key: its default is no longer the first.
    let model = |app: &App| app.get_by_role_and_label(Role::ComboBox, "Model").accesskit_node().value();
    assert_eq!(model(&app).as_deref(), Some("Claude Opus 5.5"));
    app.get_by_role_and_label(Role::ComboBox, "Model").click();
    app.run_ok();
    in_order(&app, &["Claude Haiku 5.5", "Claude Opus 5.5  (default)", "Claude Sonnet 5.5"]);
    app.get_by_label("Claude Sonnet 5.5").click();
    app.run_ok();

    // A listed one, upper and lower case together.
    app.get_by_role_and_label(Role::ComboBox, "Provider").click();
    app.run_ok();
    app.get_by_label("Z.ai (GLM)").click();
    app.run_ok();
    type_key(&mut app, "glm.secret");
    app.get_by_label("Check key").click();
    wait_for(&mut app, "✓ Key works");
    assert_eq!(model(&app).as_deref(), Some("glm-5.3"), "starts on the strongest");
    app.get_by_role_and_label(Role::ComboBox, "Model").click();
    app.run_ok();
    in_order(&app, &["glm-4.7", "GLM-5.1", "glm-5.3", "glm-5.3-flash"]);
}

/// The panel's height is a toggle, on Full until changed, and the notes that
/// only said the obvious are gone.
#[test]
fn the_panel_height_is_a_toggle_starting_on_full() {
    let (_fx, mut app) = app_with_sample();
    let api = fake_api(Vec::new());
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
    open_ai_settings(&mut app);
    assert!(settings::ai(&app.ctx).full_height);
    let on = |app: &App, label: &str| {
        app.get_by_role_and_label(Role::RadioButton, label).accesskit_node().toggled()
            == Some(egui::accesskit::Toggled::True)
    };
    assert!(on(&app, "Full") && !on(&app, "Editor"));

    app.get_by_role_and_label(Role::RadioButton, "Editor").click();
    app.run_ok();
    assert!(!settings::ai(&app.ctx).full_height);
    assert!(on(&app, "Editor") && !on(&app, "Full"));
    app.get_by_role_and_label(Role::RadioButton, "Full").click();
    app.run_ok();
    assert!(settings::ai(&app.ctx).full_height);

    // Reads "[Full | Editor] Height", beside the Panel label.
    let (full, editor, height) = (
        app.get_by_role_and_label(Role::RadioButton, "Full").rect(),
        app.get_by_role_and_label(Role::RadioButton, "Editor").rect(),
        app.get_by_label("Height").rect(),
    );
    assert!(
        full.right() <= editor.left() && editor.right() <= height.left(),
        "{full:?} {editor:?} {height:?}"
    );
    assert!(editor.center().y - height.center().y < 1.5, "{editor:?} {height:?}");

    let shown = painted(&app);
    for gone in ["Billed by", "Runs beside the results"] {
        assert!(!shown.iter().any(|(t, ..)| t.contains(gone)), "{gone}");
    }
}

/// Only OpenRouter says what its models cost: that shows right of the list.
/// Other providers' models show no price, and none has a line under the list.
#[test]
fn only_openrouters_price_shows_beside_the_list() {
    let (_fx, mut app) = app_with_sample();
    let api = fake_api(vec![
        json!({"data": [{"id": "deepseek-v4-pro", "name": "DeepSeek-V4-Pro"}]}),
        json!({"data": {"label": "sk-or-v1-x"}}),
        json!({"data": [{"id": "moonshotai/kimi-k3", "name": "MoonshotAI: Kimi K3",
            "pricing": {"prompt": "0.0000006", "completion": "0.0000025"},
            "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]}}]}),
    ]);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
    open_ai_settings(&mut app);
    let nothing_more = |app: &App| {
        let shown = painted(app);
        for gone in ["per million", "Best at SQL", "Half price", "Listed by", "counts the rows"] {
            assert!(!shown.iter().any(|(t, ..)| t.contains(gone)), "{gone}");
        }
    };
    nothing_more(&app);

    let pick = |app: &mut App, provider: &str, key: &str| {
        app.get_by_role_and_label(Role::ComboBox, "Provider").click();
        app.run_ok();
        app.get_by_label(provider).click();
        app.run_ok();
        type_key(app, key);
        app.get_by_label("Check key").click();
        wait_for(app, "✓ Key works");
    };
    pick(&mut app, "DeepSeek", "sk-mine");
    nothing_more(&app);

    pick(&mut app, "OpenRouter (many models)", "sk-or-v1-x");
    let (list, price) = (
        app.get_by_role_and_label(Role::ComboBox, "Model").rect(),
        app.get_by_label("$0.60 / $2.50 per million tokens in / out").rect(),
    );
    assert!(price.left() >= list.right(), "{list:?} {price:?}");
    assert!((price.center().y - list.center().y).abs() < 1.5, "{list:?} {price:?}");
}

fn text_input(app: &App, label: &str) -> Option<String> {
    app.query_by_role_and_label(Role::TextInput, label)
        .map(|n| n.accesskit_node().value().unwrap_or_default())
}

fn type_endpoint(app: &mut App, address: &str) {
    app.get_by_role_and_label(Role::TextInput, "Endpoint").focus();
    app.run_ok();
    app.get_by_role_and_label(Role::TextInput, "Endpoint").type_text(address);
    app.run_ok();
}

fn pick_provider(app: &mut App, label: &str) {
    app.get_by_role_and_label(Role::ComboBox, "Provider").click();
    app.run_ok();
    app.get_by_label(label).click();
    app.run_ok();
}

fn shows(app: &App, text: &str) -> bool {
    painted(app).iter().any(|(t, ..)| t.contains(text))
}

/// The whole round: the link opens a row, an address moves the key box to the
/// endpoint's own key, and Use default brings everything back.
#[test]
fn a_custom_endpoint_uses_its_own_key_and_can_be_left_again() {
    let (_fx, mut app) = app_with_sample();
    let gateway = fake_api(vec![json!({"data": [{"id": "zeta"}, {"id": "alpha"}]})]);
    let keys = ApiKeys::in_memory();
    keys.set(Provider::Anthropic, "sk-ant-real").unwrap();
    ai::install(&app.ctx, Service { keys, api: Api::at("http://127.0.0.1:9") });
    open_ai_settings(&mut app);
    let model = |app: &App| app.get_by_role_and_label(Role::ComboBox, "Model").accesskit_node().value();
    let saved = |app: &App| ai::service(&app.ctx).key(&settings::ai(&app.ctx));

    // As it opens: only the link.
    assert_eq!(text_input(&app, "Endpoint"), None);
    assert!(app.query_by_label("Use default").is_none());
    assert_eq!(saved(&app).as_deref(), Some("sk-ant-real"));
    app.get_by_label("Use a custom endpoint").click();
    app.run_ok();
    assert!(app.query_by_label("Use a custom endpoint").is_none());

    // Open but empty: nothing has changed yet, and the address in use shows greyed.
    assert_eq!(text_input(&app, "Endpoint").as_deref(), Some(""));
    assert!(shows(&app, "https://api.anthropic.com"));
    assert!(app.query_by_label("Check key").is_some());
    assert_eq!(model(&app).as_deref(), Some("Claude Opus 5.5"));

    // An address: the key box is the endpoint's, and it hasn't one yet.
    type_endpoint(&mut app, &gateway.url);
    assert_eq!(settings::ai(&app.ctx).endpoint(), Some(gateway.url.as_str()));
    assert!(shows(&app, "Only if it needs one"));
    assert_eq!(saved(&app).as_deref(), Some(""));
    assert_eq!(model(&app).as_deref(), Some("Check the endpoint first"));
    assert!(app.query_by_label("Check key").is_none());

    type_key(&mut app, "gw-own");
    assert_eq!(ai::service(&app.ctx).keys.get_for_endpoint(Provider::Anthropic).as_deref(), Some("gw-own"));
    assert_eq!(ai::service(&app.ctx).keys.get(Provider::Anthropic).as_deref(), Some("sk-ant-real"));

    app.get_by_role_and_label(Role::Button, "Check").click();
    wait_for(&mut app, "✓ Works");
    {
        let seen = gateway.seen.lock().unwrap();
        assert!(seen[0].starts_with("GET /v1/models"), "{}", seen[0]);
        assert!(seen[0].contains("x-api-key: gw-own"), "{}", seen[0]);
        assert!(!seen[0].contains("sk-ant-real"), "the provider's key stays home: {}", seen[0]);
    }

    // Starts on the first it listed, and shows them alphabetically.
    assert_eq!(model(&app).as_deref(), Some("zeta"));
    assert_eq!(settings::ai(&app.ctx).model().as_deref(), Some("zeta"));
    app.get_by_role_and_label(Role::ComboBox, "Model").click();
    app.run_ok();
    assert!(app.get_by_label("alpha").rect().top() < app.get_by_label("zeta").rect().top());
    app.get_by_label("alpha").click();
    app.run_ok();
    assert_eq!(settings::ai(&app.ctx).model().as_deref(), Some("alpha"));
    assert_eq!(
        settings::ai(&app.ctx).models.get(&Provider::Anthropic),
        None,
        "the provider's pick is untouched"
    );

    // Use default: all as it was.
    app.get_by_label("Use default").click();
    app.run_ok();
    assert_eq!(text_input(&app, "Endpoint"), None);
    assert!(app.query_by_label("Use a custom endpoint").is_some());
    assert_eq!(settings::ai(&app.ctx).endpoint(), None);
    assert_eq!(saved(&app).as_deref(), Some("sk-ant-real"));
    assert_eq!(settings::ai(&app.ctx).model().as_deref(), Some("claude-opus-5-5"));
    assert_eq!(model(&app).as_deref(), Some("Claude Opus 5.5"));
    assert!(app.query_by_label("Check key").is_some());
}

#[test]
fn custom_has_its_endpoint_showing_and_openrouter_has_none_to_offer() {
    let (_fx, mut app) = app_with_sample();
    let server = fake_api(vec![json!({"data": [{"id": "llama3.2"}]})]);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at("http://127.0.0.1:9") });
    open_ai_settings(&mut app);

    pick_provider(&mut app, "OpenRouter (many models)");
    assert!(app.query_by_label("Use a custom endpoint").is_none());
    assert_eq!(text_input(&app, "Endpoint"), None);

    pick_provider(&mut app, "Custom (OpenAI-compatible)");
    assert!(app.query_by_label("Use a custom endpoint").is_none());
    assert!(app.query_by_label("Use default").is_none(), "no default to go back to");
    assert_eq!(text_input(&app, "Endpoint").as_deref(), Some(""));
    assert!(shows(&app, "http://localhost:11434/v1"), "an example");
    let check = |app: &App| app.get_by_role_and_label(Role::Button, "Check").accesskit_node().is_disabled();
    assert!(check(&app), "nothing to check yet");

    // No key needed: an address is all it takes.
    type_endpoint(&mut app, &format!("{}/v1", server.url));
    assert!(!check(&app));
    app.get_by_role_and_label(Role::Button, "Check").click();
    wait_for(&mut app, "✓ Works");
    let ai_now = settings::ai(&app.ctx);
    assert_eq!(ai_now.provider, Provider::Custom);
    assert_eq!(ai_now.model().as_deref(), Some("llama3.2"));
    assert!(!server.seen.lock().unwrap()[0].to_ascii_lowercase().contains("authorization"));
    // No warning for plain http to this computer.
    app.key_press(Key::Escape);
    app.run_ok();
    assert!(!shows(&app, "Not encrypted"));
}

#[test]
fn an_endpoint_with_no_list_takes_a_typed_model_which_is_kept() {
    let (_fx, mut app) = app_with_sample();
    let server = fake_api(vec![json!({"data": []})]);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at("http://127.0.0.1:9") });
    open_ai_settings(&mut app);
    pick_provider(&mut app, "OpenAI");
    app.get_by_label("Use a custom endpoint").click();
    app.run_ok();
    type_endpoint(&mut app, &server.url);
    app.get_by_role_and_label(Role::Button, "Check").click();
    wait_for(&mut app, "✓ Works");

    assert!(shows(&app, "This endpoint doesn't list its models"));
    assert_eq!(text_input(&app, "Model").as_deref(), Some(""));
    assert_eq!(settings::ai(&app.ctx).model(), None);
    app.get_by_role_and_label(Role::TextInput, "Model").focus();
    app.run_ok();
    app.get_by_role_and_label(Role::TextInput, "Model").type_text("house-model");
    app.run_ok();
    assert_eq!(settings::ai(&app.ctx).model().as_deref(), Some("house-model"));

    // Editing the address leaves the name, and the box, for whichever server's next.
    type_endpoint(&mut app, "/");
    assert_eq!(text_input(&app, "Model").as_deref(), Some("house-model"));
    assert!(!shows(&app, "doesn't list"), "not known of this address yet");
}

#[test]
fn a_saved_endpoint_opens_with_its_row_and_model_showing() {
    let (_fx, mut app) = app_with_sample();
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at("http://127.0.0.1:9") });
    let mut ai_now = settings::ai(&app.ctx);
    ai_now.provider = Provider::Google;
    ai_now.endpoints.insert(Provider::Google, "https://gw.acme.example/gemini".into());
    ai_now.endpoint_models.insert(Provider::Google, "house-model".into());
    settings::set_ai(&app.ctx, ai_now);
    open_ai_settings(&mut app);
    assert_eq!(text_input(&app, "Endpoint").as_deref(), Some("https://gw.acme.example/gemini"));
    assert_eq!(text_input(&app, "Model").as_deref(), Some("house-model"));
    assert!(app.query_by_label("Use a custom endpoint").is_none());
}

/// Warned once you've left the box, not under each keystroke; refused
/// addresses never reach the settings, and so never the settings file.
#[test]
fn an_address_is_warned_about_or_refused_on_leaving_the_box() {
    let (fx, mut app) = app_with_sample();
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at("http://127.0.0.1:9") });
    open_ai_settings(&mut app);
    pick_provider(&mut app, "Custom (OpenAI-compatible)");
    let check_off =
        |app: &App| app.get_by_role_and_label(Role::Button, "Check").accesskit_node().is_disabled();

    type_endpoint(&mut app, "http://10.0.4.7:8000/v1");
    assert!(!shows(&app, "Not encrypted"), "still typing");
    app.key_press(Key::Escape);
    app.run_ok();
    assert!(shows(&app, "Not encrypted: your key and schema could be read on the way there."));
    assert_eq!(settings::ai(&app.ctx).endpoint(), Some("http://10.0.4.7:8000/v1"), "allowed");
    assert!(!check_off(&app));

    // A slip keeps what was saved, rather than quietly going elsewhere.
    type_endpoint(&mut app, "x");
    app.key_press(Key::Escape);
    app.run_ok();
    assert_eq!(text_input(&app, "Endpoint").as_deref(), Some("http://10.0.4.7:8000/v1x"));

    for _ in 0.."http://10.0.4.7:8000/v1x".len() {
        app.get_by_role_and_label(Role::TextInput, "Endpoint").focus();
        app.run_ok();
        app.key_press(Key::Backspace);
        app.run_ok();
    }
    assert_eq!(settings::ai(&app.ctx).endpoint(), None);
    type_endpoint(&mut app, "https://me:secret@gw.acme.example");
    assert!(check_off(&app));
    assert!(!shows(&app, "Take the password out"), "still typing");
    app.key_press(Key::Escape);
    app.run_ok();
    assert!(shows(&app, "Take the password out of the address"));
    assert!(check_off(&app));
    assert_eq!(settings::ai(&app.ctx).endpoint(), None);
    assert_eq!(settings::ai(&app.ctx).endpoints.len(), 0);
    for _ in 0..3 {
        app.step();
    }
    let file = std::fs::read_to_string(fx.settings_path()).unwrap_or_default();
    assert!(!file.contains("secret"), "{file}");
}

/// In a query tab: asked through the endpoint, with its own key or none, and
/// the provider's key nowhere in the request.
#[test]
fn questions_go_to_the_endpoint_without_the_providers_key() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let chat = |text: &str| json!({"choices": [{"finish_reason": "stop", "message": {"content": text}}]});
    let gateway = fake_api(vec![chat("From the gateway."), chat("From the gateway again.")]);
    let keys = ApiKeys::in_memory();
    keys.set(Provider::OpenAi, "sk-real").unwrap();
    ai::install(&app.ctx, Service { keys, api: Api::at("http://127.0.0.1:9") });
    let mut ai_now = settings::ai(&app.ctx);
    ai_now.provider = Provider::OpenAi;
    ai_now.endpoints.insert(Provider::OpenAi, format!("{}/v1", gateway.url));
    ai_now.endpoint_models.insert(Provider::OpenAi, "house-model".into());
    settings::set_ai(&app.ctx, ai_now);
    query(&mut app, "select 1");

    ask(&mut app, "how many?");
    wait_for(&mut app, "From the gateway.");
    {
        let seen = gateway.seen.lock().unwrap();
        assert!(seen[0].starts_with("POST /v1/chat/completions "), "{}", seen[0]);
        assert!(!seen[0].contains("sk-real"), "{}", seen[0]);
        assert!(
            !seen[0].to_ascii_lowercase().contains("authorization"),
            "no key of its own yet: {}",
            seen[0]
        );
    }
    assert_eq!(body(&gateway, 0)["model"], "house-model");

    ai::service(&app.ctx).keys.set_for_endpoint(Provider::OpenAi, "gw-own").unwrap();
    ask(&mut app, "and now?");
    wait_for(&mut app, "From the gateway again.");
    let seen = gateway.seen.lock().unwrap();
    assert!(seen[1].contains("authorization: Bearer gw-own"), "{}", seen[1]);
    assert!(!seen[1].contains("sk-real"), "{}", seen[1]);
}

#[test]
fn custom_with_no_address_or_no_model_says_what_is_missing() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at("http://127.0.0.1:9") });
    let mut ai_now = settings::ai(&app.ctx);
    ai_now.provider = Provider::Custom;
    settings::set_ai(&app.ctx, ai_now.clone());
    query(&mut app, "select 1");
    assert!(app.query_by_label("Add your endpoint's address in Settings → AI to use the panel.").is_some());

    ai_now.endpoints.insert(Provider::Custom, "http://localhost:11434/v1".into());
    settings::set_ai(&app.ctx, ai_now.clone());
    app.run_ok();
    assert!(app.query_by_label("Check your endpoint in Settings → AI, then pick a model.").is_some());

    // No key is asked for: this is all it needs.
    ai_now.endpoint_models.insert(Provider::Custom, "llama3.2".into());
    settings::set_ai(&app.ctx, ai_now);
    app.run_ok();
    assert!(app.query_by_label("Message the AI").is_some());
}

/// The endpoint's states, for looking at.
#[test]
fn render_custom_endpoints() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let mut app = fx.harness_scaled(theme, 2.0);
        let server =
            fake_api(vec![json!({"data": [{"id": "qwen3:8b"}, {"id": "llama3.2"}]}), json!({"data": []})]);
        let keys = ApiKeys::in_memory();
        keys.set(Provider::Google, "AIza-not-real").unwrap();
        ai::install(&app.ctx, Service { keys, api: Api::at("http://127.0.0.1:9") });
        open_ai_settings(&mut app);
        let shot = |app: &mut App, what: &str| {
            app.ctx.set_theme(theme);
            app.run_ok();
            app.render().unwrap().save(out.join(format!("endpoint-{what}-{name}.png"))).unwrap();
        };
        shot(&mut app, "link");
        pick_provider(&mut app, "Google (Gemini)");
        app.get_by_label("Use a custom endpoint").click();
        app.run_ok();
        shot(&mut app, "open");
        pick_provider(&mut app, "Custom (OpenAI-compatible)");
        type_endpoint(&mut app, &server.url);
        app.get_by_role_and_label(Role::Button, "Check").click();
        wait_for(&mut app, "✓ Works");
        shot(&mut app, "listed");
        app.get_by_role_and_label(Role::ComboBox, "Provider").click();
        app.run_ok();
        shot(&mut app, "providers");
        app.key_press(Key::Escape);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Check").click();
        wait_for(&mut app, "✓ Works");
        shot(&mut app, "typed");
        pick_provider(&mut app, "DeepSeek");
        app.get_by_label("Use a custom endpoint").click();
        app.run_ok();
        type_endpoint(&mut app, "http://10.0.4.7:8000/v1");
        app.key_press(Key::Escape);
        app.run_ok();
        shot(&mut app, "plain");
        pick_provider(&mut app, "OpenAI");
        app.get_by_label("Use a custom endpoint").click();
        app.run_ok();
        type_endpoint(&mut app, "https://me:secret@gw.acme.example");
        app.key_press(Key::Escape);
        app.run_ok();
        shot(&mut app, "refused");
    }
}

/// Settings → AI, for looking at: the key hidden, and shown.
#[test]
fn render_ai_settings() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let mut app = fx.harness_scaled(theme, 2.0);
        let api = fake_api(vec![
            json!({"data": {"label": "sk-or-v1-x"}}),
            json!({"data": [{"id": "anthropic/claude-opus-5.5", "name": "Anthropic: Claude Opus 5.5",
                "pricing": {"prompt": "0.000004", "completion": "0.00002"},
                "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]}}]}),
        ]);
        ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
        open_ai_settings(&mut app);
        type_key(&mut app, "sk-ant-not-a-real-key");
        app.render().unwrap().save(out.join(format!("settings-ai-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Show key").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-ai-shown-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::ComboBox, "Provider").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-ai-providers-{name}.png"))).unwrap();
        app.get_by_label("OpenRouter (many models)").click();
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Hide key").click();
        app.run_ok();
        type_key(&mut app, "sk-or-v1-not-a-real-key");
        app.get_by_label("Check key").click();
        wait_for(&mut app, "✓ Key works");
        // A settings change re-applies the saved theme, which here follows the system.
        app.ctx.set_theme(theme);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("settings-ai-priced-{name}.png"))).unwrap();
    }
}

#[test]
fn settings_keep_the_key_and_offer_the_models() {
    let (_fx, mut app) = app_with_sample();
    let api = fake_api(vec![
        json!({"data": [{"id": "claude-opus-5-5"}, {"id": "claude-opus-4-8", "display_name": "Claude Opus 4.8"}]}),
    ]);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    wait_until(&mut app, "the settings window", |a| a.query_by_role_and_label(Role::Tab, "AI").is_some());
    app.get_by_role_and_label(Role::Tab, "AI").click();
    app.run_ok();
    let model = |app: &App| app.get_by_role_and_label(Role::ComboBox, "Model").accesskit_node().value();
    assert_eq!(model(&app).as_deref(), Some("Claude Opus 5.5"), "the default model shows");

    app.get_by_role_and_label(Role::PasswordInput, "API key").focus();
    app.run_ok();
    app.get_by_role_and_label(Role::PasswordInput, "API key").type_text("sk-ant-mine");
    app.run_ok();
    assert_eq!(ai::service(&app.ctx).keys.get(Provider::Anthropic).as_deref(), Some("sk-ant-mine"));
    app.get_by_label("Check key").click();
    wait_for(&mut app, "✓ Key works");
    assert!(api.seen.lock().unwrap()[0].contains("x-api-key: sk-ant-mine"));

    app.get_by_role_and_label(Role::ComboBox, "Model").click();
    app.run_ok();
    app.get_by_label("Claude Opus 4.8").click();
    app.run_ok();
    assert_eq!(settings::ai(&app.ctx).model().as_deref(), Some("claude-opus-4-8"));

    // Another provider has no models until its key checks out.
    app.get_by_role_and_label(Role::ComboBox, "Provider").click();
    app.run_ok();
    app.get_by_label("OpenAI").click();
    app.run_ok();
    assert_eq!(model(&app).as_deref(), Some("Check your key first"));
    assert_eq!(settings::ai(&app.ctx).provider, Provider::OpenAi);
}

/// A new query tab opens with the AI panel. Empty, it says what it's for in
/// its middle, leading with writing a query; the hint over the message box
/// covers selected SQL (design/ai-panel-head.html, C, 2026-12-13).
#[test]
fn the_empty_panel_leads_with_writing_a_query() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(Vec::new());
    set_up(&mut app, &api);
    query(&mut app, "select 1");
    let first = app.get_by_label("Describe a query, and the AI writes it.").rect();
    // Too long for the panel, it breaks after the comma.
    let second = app.get_by_label("It sees your database's schema (SQLite),\nnever its rows.").rect();
    let message = app.get_by_label("Message the AI").rect();
    // The panel's edges: 12 points out from the hint's left and the ×'s right.
    let (hint, close) = (
        app.get_by_label("Select SQL in the editor to explain, optimize or change it.").rect(),
        app.get_by_role_and_label(Role::Button, "Close the AI panel").rect(),
    );
    let middle = (hint.left() - 12.0 + close.right() + 12.0) / 2.0;
    assert!((first.center().x - middle).abs() < 1.0, "in the middle: {first:?} {middle}");
    assert!((second.center().x - middle).abs() < 1.0, "{second:?} {middle}");
    assert!(first.bottom() <= second.top() && second.bottom() < message.top() - 100.0);
    assert!(app.query_by_label_contains("Optimize, Explain or Find problems").is_none());
    assert!(app.query_by_label("Select SQL in the editor to explain, optimize or change it.").is_some());
    // What's sent is said in Settings → AI, not behind an ⓘ here (2026-12-13).
    assert!(app.query_by_label("What's sent to the AI").is_none());
    // The header names the model, and nothing else.
    assert!(app.query_by_label("AI").is_none());
}

/// The selected SQL is a chip before the quick actions, drawn as the editor
/// draws a selection, "line 1" in amber mono, so it isn't taken for one of
/// them; its × drops it (design/ai-selection-chip.html, 2026-12-11).
#[test]
fn the_selection_is_a_tinted_chip_before_the_actions() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(Vec::new());
    set_up(&mut app, &api);
    query(&mut app, "select name from plans;");
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.run_ok();
    let chip = app.get_by_label("Selection · line 1").rect();
    let (optimize, message) = (
        app.get_by_role_and_label(Role::Button, "Optimize").rect(),
        app.get_by_label("Message the AI").rect(),
    );
    assert!(
        chip.right() < optimize.left() && chip.center().y == optimize.center().y,
        "{chip:?} {optimize:?}"
    );
    assert!(chip.bottom() < message.top());
    let drawn = painted(&app);
    assert!(!drawn.iter().any(|(t, ..)| t.starts_with("Selection")));
    let (_, format, _) = drawn.iter().find(|(t, ..)| t == "line 1").expect("line 1");
    let p = ottosql::theme::Palette::light();
    assert_eq!((format.color, &format.font_id), (p.accent, &ottosql::theme::mono(11.5)));
    app.get_by_role_and_label(Role::Button, "Remove the selection from the message").click();
    app.run_ok();
    assert!(app.query_by_label("Selection · line 1").is_none());
    assert!(app.query_by_role_and_label(Role::Button, "Optimize").is_none());
}

/// The chip and the actions keep to one line where the hint was: what doesn't
/// fit is cut off at the edge, and the wheel brings it into view, with no
/// scroll bar over the chips (design/ai-selection-chip.html, option C,
/// 2026-12-11).
#[test]
fn the_chips_keep_to_one_line_and_scroll_sideways() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(Vec::new());
    set_up(&mut app, &api);
    query(&mut app, "select name from plans;");
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.run_ok();
    let chip = app.get_by_label("Selection · line 1").rect();
    // The panel's right edge, inside: the ×'s right.
    let edge = app.get_by_role_and_label(Role::Button, "Close the AI panel").rect().right();
    let find = |app: &WorkspaceApp| app.get_by_role_and_label(Role::Button, "Find problems").rect();
    assert_eq!(find(&app).center().y, chip.center().y, "one line");
    assert!(find(&app).right() > edge, "cut off at the panel's default width: {:?}", find(&app));
    app.get_by_label("Selection · line 1").hover();
    app.run_ok();
    // A plain mouse wheel, up and down: the line has no other way to go.
    app.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -300.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    });
    for _ in 0..30 {
        app.step();
    }
    assert!(find(&app).right() <= edge + 0.5, "scrolled into view: {:?}", find(&app));
    assert_eq!(find(&app).center().y, chip.center().y);
}

/// Selecting SQL and letting it go moves neither the message box nor the
/// thread above it: the row over the box is one height, the hint's or the
/// chip's and the actions', whichever is taller (2026-12-11: the box grew 24
/// points with a selection, and the thread jumped each time).
#[test]
fn selecting_sql_moves_neither_the_message_box_nor_the_thread() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(Vec::new());
    set_up(&mut app, &api);
    query(&mut app, "select name from plans;");
    // The box keeps to the panel's foot either way; what grew was the row
    // above it, upward, and the thread with it: the line between the thread
    // and the row, the nearest across the panel above the box, shows where.
    let box_at = |app: &WorkspaceApp| {
        let message = app.get_by_label("Message the AI").rect();
        fn walk(shape: &egui::Shape, out: &mut Vec<(f32, f32, f32)>) {
            match shape {
                egui::Shape::LineSegment { points: [a, b], .. } if a.y == b.y => out.push((a.y, a.x, b.x)),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut lines = Vec::new();
        app.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut lines));
        let edge = lines
            .iter()
            .filter(|(y, a, b)| {
                *y < message.top() && a.min(*b) < message.left() && a.max(*b) > message.right()
            })
            .map(|(y, ..)| *y)
            .fold(f32::MIN, f32::max);
        (message, edge)
    };
    let none = box_at(&app);
    assert!(app.query_by_role_and_label(Role::Button, "Optimize").is_none(), "nothing selected yet");
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Optimize").is_some(), "the selection's actions");
    assert_eq!(box_at(&app), none, "with a selection");
    app.key_press(Key::ArrowRight);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::Button, "Optimize").is_none(), "let go");
    assert_eq!(box_at(&app), none, "let go");
}

/// A card's Copy is an icon at its right, where it stays once the SQL is put
/// in the editor (2026-12-11; a word beside Insert before, at the right after).
#[test]
fn a_card_s_copy_is_an_icon_that_stays_at_its_right() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude("Here it is:\n```sql\nselect name from plans order by name;\n```")]);
    set_up(&mut app, &api);
    query(&mut app, "-- plans\n");
    ask(&mut app, "plan names");
    wait_for(&mut app, "Insert at cursor");
    let insert = app.get_by_label("Insert at cursor").rect();
    let before = app.get_by_role_and_label(Role::Button, "Copy").rect();
    assert_eq!(before.size(), egui::vec2(32.0, 32.0), "a square icon");
    assert!(!painted(&app).iter().any(|(t, ..)| t == "Copy"), "no word");
    assert!(before.left() > insert.right() + 100.0, "{before:?} beside {insert:?}");
    app.get_by_label("Insert at cursor").click();
    app.run_ok();
    assert!(app.query_by_label_contains("Put in the editor").is_some());
    assert_eq!(app.get_by_role_and_label(Role::Button, "Copy").rect(), before);
    app.get_by_role_and_label(Role::Button, "Copy").click();
    app.run_ok();
    assert!(app.query_by_label("Copied the SQL").is_some());
}

/// The panel open with nothing selected, showing its hint, at 2x; and
/// before any key, saying what to set up.
#[test]
fn render_ai_panel_empty() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 50);
        let mut app = workspace_scaled(&db, theme, Environment::Local, 2.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        query(&mut app, "select 1");
        app.render().unwrap().save(out.join(format!("ai-no-key-{name}.png"))).unwrap();
        let api = fake_api(Vec::new());
        set_up(&mut app, &api);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("ai-empty-{name}.png"))).unwrap();
    }
}

/// The panel waiting, with Stop, and stopped, at 2x.
#[test]
fn render_ai_stop() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 50);
        let mut app = workspace_scaled(&db, theme, Environment::Local, 2.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        let api = fake_api_after(std::time::Duration::from_secs(5), vec![claude("Too late.")]);
        set_up(&mut app, &api);
        query(&mut app, "select id, name, monthly_price, seats from plans;");
        ask(&mut app, "what's the overall count of customers, and how many signed up each year?");
        app.render().unwrap().save(out.join(format!("ai-waiting-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Stop").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("ai-stopped-{name}.png"))).unwrap();
    }
}

/// The panel mid-conversation, light and dark, at 1x and 2x; and Settings → AI.
#[test]
fn render_ai_panel() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        for scale in [1.0, 2.0] {
            let fx = Fixture::new();
            let db = fx.dir.path().join("sample.sqlite3");
            sample_file(&db, 50);
            // Tall enough to show a whole conversation at full height.
            let size = egui::vec2(1200.0, 1000.0);
            let mut app = workspace_sized(&db, theme, Environment::Local, scale, size);
            wait_until(&mut app, "the tables list", |a| {
                a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
            });
            let api = fake_api(vec![
                claude(
                    "Two things slow this down:\n- the subquery runs once per row\n- `extract(year …)` can't use \
                     an index on **signed_up**\n\n```sql\nselect plan,\n       count(*) as customers\nfrom customers\n\
                     where signed_up >= '2020-01-01'\ngroup by plan;\n```\nAn index helps too:\n```sql\n\
                     create index customers_signed_up on customers (signed_up);\n```",
                ),
                claude(
                    "This moves them:\n```sql\nupdate plans set seats = 9 where seats < 100;\n```\n\
                     ```sql count\nselect count(*) from plans where seats < 100;\n```",
                ),
            ]);
            set_up(&mut app, &api);
            query(
                &mut app,
                "-- customers by plan\nselect plan,\n       count(*) as customers\nfrom customers\n\
                 where extract(year from signed_up) >= 2020\ngroup by plan;",
            );
            app.get_by_label("SQL editor").focus();
            app.key_press_modifiers(Modifiers::COMMAND, Key::A);
            app.run_ok();
            app.get_by_role_and_label(Role::Button, "Optimize").click();
            app.run_ok();
            wait_for(&mut app, "Replace selection");
            ask(&mut app, "give every small plan 9 seats");
            wait_for(&mut app, "Counted just now");
            let name = format!("{}-{}x", if theme == Theme::Light { "light" } else { "dark" }, scale as u8);
            app.render().unwrap().save(out.join(format!("ai-panel-full-{name}.png"))).unwrap();
            let mut ai = ottosql::settings::ai(&app.ctx);
            ai.full_height = false;
            ottosql::settings::set_ai(&app.ctx, ai);
            app.run_ok();
            for _ in 0..3 {
                app.step();
            }
            app.render().unwrap().save(out.join(format!("ai-panel-{name}.png"))).unwrap();
        }
    }
    let (_fx, mut app) = app_with_sample();
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::default() });
    ai::service(&app.ctx).keys.set(Provider::Anthropic, "sk-ant-api03-example").unwrap();
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    wait_until(&mut app, "the settings window", |a| a.query_by_role_and_label(Role::Tab, "AI").is_some());
    app.get_by_role_and_label(Role::Tab, "AI").click();
    app.run_ok();
    app.render().unwrap().save(out.join("ai-settings-light.png")).unwrap();
}

/// The README's second screenshot: a query that has run, rewritten by Optimize, then a change
/// asked for in words and counted read-only; light and dark.
#[test]
fn render_readme_ai() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        full_shop_file(&db, 2_000);
        // Taller than the others, so the whole conversation fits.
        let mut app = readme_workspace(&db, "shop", theme, 1100.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        let api = fake_api(vec![
            claude(
                "`strftime()` hides **signed_up** from its index, so every row is read. Compare the dates \
                 themselves:\n```sql\n-- revenue by plan, since 2024\nselect plan,\n       count(*) as customers,\n\
                 \x20      round(sum(mrr), 2) as mrr\nfrom customers\nwhere signed_up >= '2024-01-01'\n\
                 group by plan\norder by mrr desc;\n```",
            ),
            claude(
                "This moves them:\n```sql\nupdate customers\nset plan = 'growth'\nwhere plan = 'starter' and mrr > 300;\n```\n\
                 ```sql count\nselect count(*) from customers where plan = 'starter' and mrr > 300;\n```",
            ),
        ]);
        set_up(&mut app, &api);
        query(
            &mut app,
            "-- revenue by plan, since 2024\nselect plan,\n       count(*) as customers,\n       round(sum(mrr), 2) as mrr\n\
             from customers\nwhere strftime('%Y', signed_up) >= '2024'\ngroup by plan\norder by mrr desc;",
        );
        app.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
        app.run_ok();
        wait_for(&mut app, "3 rows · ");
        app.get_by_label("SQL editor").focus();
        app.key_press_modifiers(Modifiers::COMMAND, Key::A);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Optimize").click();
        app.run_ok();
        wait_for(&mut app, "Replace selection");
        ask(&mut app, "move starter customers paying over 300 to growth");
        wait_for(&mut app, "Counted just now");
        for_the_readme(&mut app);
        app.render().unwrap().save(out.join(readme_png("ai", theme))).unwrap();
    }
}

/// Settings → AI says what goes with each question, and that rows and
/// passwords never do (AI-5); the AI panel's ⓘ said it too, until 2026-12-13.
#[test]
fn settings_say_what_is_sent_to_the_ai() {
    let (_fx, mut app) = app_with_sample();
    open_ai_settings(&mut app);
    let sent = "With each question: your words, the SQL you attach, and the schema of the connection (table and \
                column names and types, keys, indexes). Never row data, never passwords.";
    assert!(app.query_by_label(sent).is_some());
}

#[test]
fn openrouter_offers_its_models_with_a_filter_and_starts_on_claude_opus() {
    let (_fx, mut app) = app_with_sample();
    let mut models: Vec<Value> = (1..=24)
        .map(|n| {
            json!({"id": format!("vendor/model-{n}"), "name": format!("Vendor: Model {n}"),
                   "pricing": {"prompt": "0.000001", "completion": "0.000002"},
                   "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]}})
        })
        .collect();
    models.insert(
        3,
        json!({"id": "anthropic/claude-opus-5.5", "name": "Anthropic: Claude Opus 5.5",
        "pricing": {"prompt": "0.000004", "completion": "0.00002"},
        "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]}}),
    );
    models.insert(
        7,
        json!({"id": "moonshotai/kimi-k3", "name": "MoonshotAI: Kimi K3",
        "pricing": {"prompt": "0.0000006", "completion": "0.0000025"},
        "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]}}),
    );
    let api = fake_api(vec![json!({"data": {"label": "sk-or-v1-x"}}), json!({"data": models})]);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::at(&api.url) });
    app.key_press_modifiers(Modifiers::COMMAND, Key::Comma);
    wait_until(&mut app, "the settings window", |a| a.query_by_role_and_label(Role::Tab, "AI").is_some());
    app.get_by_role_and_label(Role::Tab, "AI").click();
    app.run_ok();

    app.get_by_role_and_label(Role::ComboBox, "Provider").click();
    app.run_ok();
    app.get_by_label("OpenRouter (many models)").click();
    app.run_ok();
    app.get_by_role_and_label(Role::PasswordInput, "API key").focus();
    app.run_ok();
    app.get_by_role_and_label(Role::PasswordInput, "API key").type_text("sk-or-v1-x");
    app.run_ok();
    app.get_by_label("Check key").click();
    wait_for(&mut app, "✓ Key works");
    let model = |app: &App| app.get_by_role_and_label(Role::ComboBox, "Model").accesskit_node().value();
    assert_eq!(model(&app).as_deref(), Some("Anthropic: Claude Opus 5.5"));
    assert!(app.query_by_label("$4 / $20 per million tokens in / out").is_some());

    // 26 models: the list opens with a filter, which keeps it open while typing.
    app.get_by_role_and_label(Role::ComboBox, "Model").click();
    app.run_ok();
    app.get_by_label("Filter models").type_text("kimi");
    app.run_ok();
    assert!(app.query_by_label("Vendor: Model 1").is_none());
    app.get_by_label("MoonshotAI: Kimi K3").click();
    app.run_ok();
    assert_eq!(ottosql::settings::ai(&app.ctx).model().as_deref(), Some("moonshotai/kimi-k3"));
    assert!(app.query_by_label("Filter models").is_none(), "the list closes once a model is picked");
}

fn run_all(app: &mut WorkspaceApp) {
    app.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Enter);
    app.run_ok();
}

#[test]
fn fix_with_ai_sends_the_error_and_replaces_the_failed_statement() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude(
        "`customers` has no `signed_upp`; it's `signed_up`.\n```sql\nselect name, signed_up from customers;\n```",
    )]);
    set_up(&mut app, &api);
    query(&mut app, "select 1;\nselect name, signed_upp from customers;");
    run_all(&mut app);
    wait_for(&mut app, "no such column: signed_upp");
    app.get_by_role_and_label(Role::Button, "Fix with AI").click();
    app.run_ok();
    wait_for(&mut app, "Replace statement");

    // Sent: the error and the statement that failed; no EXPLAIN, since it can't run.
    let sent = body(&api, 0);
    let question = sent["messages"][0]["content"].as_str().unwrap();
    assert!(
        question.starts_with("Fix this statement so it runs. SQLite refused it: no such column: signed_upp"),
        "{question}"
    );
    assert!(
        question.contains(
            "The statement that failed (line 2):\n```sql\nselect name, signed_upp from customers;\n```"
        ),
        "{question}"
    );
    assert!(!question.contains("EXPLAIN"), "{question}");
    assert!(app.query_by_label_contains("Ran EXPLAIN").is_none());
    assert!(app.query_by_label("Fix is in the AI panel").is_some());

    app.get_by_label("Replace statement").click();
    app.run_ok();
    assert_eq!(editor_text(&app), "select 1;\nselect name, signed_up from customers;");
    assert!(app.query_by_label_contains("The AI's fix is in the editor.").is_some());
    assert!(app.query_by_label("Fix with AI").is_none());
}

#[test]
fn replacing_a_selection_short_of_its_semicolon_leaves_one() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(vec![claude("Simpler:\n```sql\nselect name from plans where seats >= 2;\n```")]);
    set_up(&mut app, &api);
    query(&mut app, "select name from plans where not (seats < 2);");
    // All of it but the `;`.
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press_modifiers(Modifiers::SHIFT, Key::ArrowLeft);
    app.run_ok();
    ask(&mut app, "simplify it");
    wait_for(&mut app, "Replace selection");
    app.get_by_label("Replace selection").click();
    app.run_ok();
    assert_eq!(editor_text(&app), "select name from plans where seats >= 2;");
}

#[test]
fn fix_with_ai_after_the_sql_got_shorter_asks_nothing() {
    let (_fx, _db, mut app) = sample(Environment::Local);
    let api = fake_api(Vec::new());
    set_up(&mut app, &api);
    query(&mut app, "select 1;\nselect name, signed_upp from customers;");
    run_all(&mut app);
    wait_for(&mut app, "no such column: signed_upp");
    // Where the failed statement was is now past the end of the text.
    app.get_by_label("SQL editor").focus();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.event(egui::Event::Text("select 1".into()));
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Fix with AI").click();
    app.run_ok();
    assert_eq!(editor_text(&app), "select 1");
    assert!(api.seen.lock().unwrap().is_empty());
}

#[test]
fn fix_is_offered_only_when_the_ai_can_help() {
    // No key yet: no button.
    let (_fx, _db, mut app) = sample(Environment::Local);
    query(&mut app, "select nope from plans");
    run_all(&mut app);
    wait_for(&mut app, "no such column: nope");
    assert!(app.query_by_label("Fix with AI").is_none());

    // Set up, but a broken constraint isn't the SQL's fault: no button either.
    let (_fx, _db, mut app) = sample(Environment::Local);
    set_up(&mut app, &fake_api(Vec::new()));
    query(&mut app, "insert into plans (id, name, monthly_price) values (1, 'x', 1)");
    run_all(&mut app);
    wait_for(&mut app, "UNIQUE constraint failed");
    assert!(app.query_by_label("Fix with AI").is_none());
}

/// Fix with AI: the failed tab, the fix in the panel, and the fix put in.
#[test]
fn render_fix() {
    let Some(out) = render_dir() else { return };
    for theme in [Theme::Light, Theme::Dark] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 50);
        let mut app = workspace_scaled(&db, theme, Environment::Local, 2.0);
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "plans").is_some()
        });
        let api = fake_api(vec![claude(
            "`customers` has no `signed_upp` column; it's `signed_up`, in both places.\n```sql\nselect name, email, signed_up\nfrom customers\nwhere plan = 'scale'\norder by signed_up desc;\n```",
        )]);
        set_up(&mut app, &api);
        query(
            &mut app,
            "-- customers by plan, and the newest scale customers\nselect plan, count(*) as customers\nfrom customers\ngroup by plan;\n\nselect name, email, signed_upp\nfrom customers\nwhere plan = 'scale'\norder by signed_upp desc;",
        );
        run_all(&mut app);
        wait_for(&mut app, "no such column");
        let name = if theme == Theme::Light { "light" } else { "dark" };
        app.render().unwrap().save(out.join(format!("fix-failed-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "Fix with AI").click();
        app.run_ok();
        wait_for(&mut app, "Replace statement");
        app.render().unwrap().save(out.join(format!("fix-panel-{name}.png"))).unwrap();
        app.get_by_label("Replace statement").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("fix-put-{name}.png"))).unwrap();
    }
}

/// The `customers` table of a sample, its rows read, and its Filters panel open.
/// The Filters panel on the shop's customers, whose plan is a foreign key.
fn shop_customers_panel() -> (Fixture, WorkspaceApp) {
    let fx = Fixture::new();
    let db = fx.dir.path().join("shop.sqlite3");
    shop_file(&db);
    let mut app = workspace_on(&db, Theme::Light);
    wait_until(&mut app, "the tables list", |a| {
        a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
    });
    double_click(&mut app, Role::ListBoxOption, "customers");
    wait_until(&mut app, "its rows", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, "customers").is_some()
            && s.cache.rows > 0
            && s.cache.loading == 0
    });
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    (fx, app)
}

/// What a filter tells the AI of a foreign key: where it points and what that
/// table has, never a row of either; and a subquery through it runs like any filter.
#[test]
fn a_filter_is_told_where_its_keys_point_and_can_go_through_them() {
    let (_fx, mut app) = shop_customers_panel();
    let api = fake_api(vec![claude(
        r#"{"where": "plan NOT IN (SELECT name FROM plans WHERE lower(name) = lower('Scale'))"}"#,
    )]);
    set_up(&mut app, &api);

    describe(&mut app, "those not on scale");
    wait_for(&mut app, "Written in the bar above");
    let system = body(&api, 0)["system"][0]["text"].as_str().unwrap().to_owned();
    assert!(
        system.contains(
            "<references>\nplan references plans (name)\n  id INTEGER\n  name TEXT\n  monthly_price NUMERIC\n  seats INTEGER\n</references>"
        ),
        "{system}"
    );
    assert!(system.contains("don't guess its id"), "{system}");
    // Only names and types: no row of either table.
    for row in ["grace@mail.dev", "Grace Hopper", "starter", "growth", "149"] {
        assert!(!system.contains(row), "{row}: {system}");
    }

    assert_eq!(
        bar_value(&app, "WHERE"),
        "plan NOT IN (SELECT name FROM plans WHERE lower(name) = lower('Scale'))"
    );
    app.key_press(Key::Enter);
    app.run_ok();
    filter_settled(&mut app);
    wait_until(&mut app, "its count", |a| painted(a).iter().any(|(t, ..)| t.contains("1 of 2 rows match")));
    assert!(painted(&app).iter().any(|(t, ..)| t.contains("alan@corp.io")), "the growth customer");
    assert!(!painted(&app).iter().any(|(t, ..)| t.contains("grace@mail.dev")), "not the scale one");
}

/// A table with no keys sends what it always did, and a table whose keys can't be
/// read is asked about anyway.
#[test]
fn a_filter_on_a_table_with_no_keys_says_nothing_of_them() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let api = fake_api(vec![claude(r#"{"where": "mrr > 100"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "paying a lot");
    wait_for(&mut app, "Written in the bar above");
    let system = body(&api, 0)["system"][0]["text"].as_str().unwrap().to_owned();
    assert!(system.contains("using only the columns below."), "{system}");
    assert!(!system.contains("<references>"), "{system}");
}

fn is_painted(app: &WorkspaceApp, text: &str) -> bool {
    painted(app).iter().any(|(t, ..)| t.contains(text))
}

/// A subquery whose value no row holds looks like it worked: it's "not" nothing,
/// so every row comes back. It says so, and offers what the column does hold.
#[test]
fn a_value_no_row_holds_is_warned_of_and_a_stored_one_swapped_in() {
    let (_fx, mut app) = shop_customers_panel();
    let written = "plan NOT IN (SELECT name FROM plans WHERE lower(name) = lower('premium'))";
    let api = fake_api(vec![claude(&format!(r#"{{"where": "{written}"}}"#))]);
    set_up(&mut app, &api);

    describe(&mut app, "those not on premium");
    wait_for(&mut app, "No row in plans has name 'premium', so this matches all 2 rows.");
    assert!(!is_painted(&app, "Written in the bar above"));
    assert!(is_painted(&app, "Stored values:"));
    assert_eq!(bar_value(&app, "WHERE"), written, "in the bar, to be read");
    assert!(is_painted(&app, "↩ to run"));

    // In the column's order, each a button.
    let place = |a: &WorkspaceApp, value: &str| a.get_by_role_and_label(Role::Button, value).rect().left();
    assert!(place(&app, "growth") < place(&app, "scale"));
    assert!(place(&app, "scale") < place(&app, "starter"));

    app.get_by_role_and_label(Role::Button, "scale").click();
    app.run_ok();
    assert_eq!(
        bar_value(&app, "WHERE"),
        "plan NOT IN (SELECT name FROM plans WHERE lower(name) = lower('scale'))"
    );
    assert!(is_painted(&app, "Changed to 'scale'. Check it, then press ↩."));
    assert!(!is_painted(&app, "No row in plans"));
    assert!(!is_painted(&app, "Stored values:"));
    assert!(is_painted(&app, "↩ to run"), "it still waits to be run");
    assert_eq!(api.seen.lock().unwrap().len(), 1, "the AI isn't asked again");

    // The bar has the keyboard, so Return runs it.
    app.key_press(Key::Enter);
    app.run_ok();
    filter_settled(&mut app);
    wait_until(&mut app, "its count", |a| is_painted(a, "1 of 2 rows match"));
    assert!(is_painted(&app, "alan@corp.io"));

    // Run, it's said its piece.
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    assert!(is_painted(&app, "never the rows"));
    assert!(!is_painted(&app, "Changed to"));
}

/// It only warns: Apply still runs what the AI wrote.
#[test]
fn a_warning_doesn_t_stop_the_filter_running() {
    let (_fx, mut app) = shop_customers_panel();
    let api = fake_api(vec![claude(r#"{"where": "plan = 'premium'"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "on premium");
    wait_for(&mut app, "No row in customers has plan 'premium', so this matches no rows.");
    assert_eq!(bar_value(&app, "Value"), "premium", "the panel's row reads it back");
    app.get_by_role_and_label(Role::Button, "Apply").click();
    app.run_ok();
    filter_settled(&mut app);
    wait_for(&mut app, "No rows match this filter");
    assert_eq!(bar_value(&app, "WHERE"), "plan = 'premium'");
}

#[test]
fn a_value_that_s_there_or_none_at_all_shows_nothing_new() {
    let (_fx, mut app) = shop_customers_panel();
    let api = fake_api(vec![
        claude(r#"{"where": "plan NOT IN (SELECT name FROM plans WHERE lower(name) = lower('SCALE'))"}"#),
        claude(r#"{"where": "mrr > 400"}"#),
        // What the server will have its own words about, on Apply.
        claude(r#"{"where": "no_such_column = 'a'"}"#),
        claude(r#"{"order_by": "mrr DESC"}"#),
    ]);
    set_up(&mut app, &api);
    for (at, words) in ["not on scale", "paying a lot", "by a column", "biggest first"].iter().enumerate() {
        describe(&mut app, words);
        wait_until(&mut app, "the answer", |a| {
            a.state().workspace.is_some()
                && api.seen.lock().unwrap().len() > at
                && is_painted(a, "Written in the bar above")
        });
        assert!(!is_painted(&app, "No row in"), "{words}");
        assert!(!is_painted(&app, "Stored values:"), "{words}");
    }
}

#[test]
fn with_two_values_missing_there_s_no_one_swap_to_offer() {
    let (_fx, mut app) = shop_customers_panel();
    let api = fake_api(vec![claude(r#"{"where": "plan IN ('premium', 'gold')"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "the fancy ones");
    wait_for(&mut app, "No row in customers has plan 'premium' or 'gold', so this matches no rows.");
    assert!(!is_painted(&app, "Stored values:"));
}

/// A column of many or long values still warns, with nothing to click.
#[test]
fn a_column_of_many_values_has_none_offered() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let api = fake_api(vec![claude(r#"{"where": "email = 'nobody@mail.dev'"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "nobody");
    wait_for(&mut app, "No row in customers has email 'nobody@mail.dev', so this matches no rows.");
    assert!(!is_painted(&app, "Stored values:"));
}

/// When the row count's in between, what it'd say about it is left out.
#[test]
fn a_filter_that_leaves_some_rows_doesn_t_say_how_many() {
    let (_fx, mut app) = shop_customers_panel();
    let api = fake_api(vec![claude(r#"{"where": "plan = 'scale' OR plan = 'premium'"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "scale or premium");
    wait_for(&mut app, "No row in customers has plan 'premium'.");
    assert!(is_painted(&app, "Stored values:"));
    app.get_by_role_and_label(Role::Button, "growth").click();
    app.run_ok();
    assert_eq!(bar_value(&app, "WHERE"), "plan = 'scale' OR plan = 'growth'", "only the missing one");
}

/// Once the bar says something else the warning's not about what's there.
#[test]
fn a_warning_goes_once_the_filter_changes_or_the_panel_closes() {
    let (_fx, mut app) = shop_customers_panel();
    let api = fake_api(vec![
        claude(r#"{"where": "plan = 'premium'"}"#),
        claude(r#"{"where": "plan = 'gold'"}"#),
        claude(r#"{"where": "plan = 'silver'"}"#),
    ]);
    set_up(&mut app, &api);

    describe(&mut app, "on premium");
    wait_for(&mut app, "No row in customers has plan 'premium'");
    app.get_by_role_and_label(Role::TextInput, "WHERE").focus();
    app.run_ok();
    app.event(egui::Event::Text("x".into()));
    app.run_ok();
    assert!(!is_painted(&app, "No row in customers"), "typed over");
    assert!(!is_painted(&app, "Stored values:"));

    describe(&mut app, "on gold");
    wait_for(&mut app, "No row in customers has plan 'gold'");
    app.get_by_role_and_label(Role::Button, "Close").click();
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    assert!(!is_painted(&app, "No row in customers"), "closed");

    describe(&mut app, "on silver");
    wait_for(&mut app, "No row in customers has plan 'silver'");
    app.get_by_role_and_label(Role::Button, "Reset").click();
    app.run_ok();
    assert!(!is_painted(&app, "No row in customers"), "reset");
    assert!(!is_painted(&app, "Stored values:"));
}

/// What's looked up stays here: the next question knows nothing of it.
#[test]
fn what_the_lookups_find_doesn_t_go_to_the_ai() {
    let (_fx, mut app) = shop_customers_panel();
    let api =
        fake_api(vec![claude(r#"{"where": "plan = 'premium'"}"#), claude(r#"{"where": "plan = 'gold'"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "on premium");
    wait_for(&mut app, "No row in customers has plan 'premium'");
    describe(&mut app, "on gold");
    wait_for(&mut app, "No row in customers has plan 'gold'");
    assert_eq!(api.seen.lock().unwrap().len(), 2, "one request for each question, and no more");
    for n in 0..2 {
        let sent = body(&api, n).to_string();
        for row in ["growth", "starter", "this matches", "No row in"] {
            assert!(!sent.contains(row), "{row}: {sent}");
        }
    }
}

/// What the Ask button promises, on a real file, over several questions, with
/// answers that try more than reading and a stored value run in between: nothing
/// in the file changes, and no row is ever in what the AI is sent.
#[test]
fn asking_changes_nothing_and_no_row_reaches_the_ai() {
    let (fx, mut app) = shop_customers_panel();
    let db = fx.dir.path().join("shop.sqlite3");
    let before = std::fs::read(&db).unwrap();
    let api = fake_api(vec![
        claude(r#"{"where": "plan = 'premium' OR load_extension('evil') = 1"}"#),
        claude(r#"{"where": "plan = 'platinum' OR my_own_function(id) = 1"}"#),
        claude(r#"{"where": "plan = 'bronze'"}"#),
        claude(r#"{"where": "plan = 'gold'"}"#),
    ]);
    set_up(&mut app, &api);

    // Each is looked up, and the rest isn't run: there's no count to go on.
    describe(&mut app, "the first question");
    wait_for(&mut app, "No row in customers has plan 'premium'.");
    describe(&mut app, "the second question");
    wait_for(&mut app, "No row in customers has plan 'platinum'.");

    // What's read goes on screen, into the bar, and into the rows, and still not to the AI.
    describe(&mut app, "the third question");
    wait_for(&mut app, "No row in customers has plan 'bronze', so this matches no rows.");
    app.get_by_role_and_label(Role::Button, "growth").click();
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    filter_settled(&mut app);
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    describe(&mut app, "the fourth question");
    wait_for(&mut app, "No row in customers has plan 'gold'");

    assert_eq!(std::fs::read(&db).unwrap(), before, "the file is as it was");

    let mut cells = Vec::new();
    for table in
        sqlite_column(&db, "SELECT name FROM sqlite_schema WHERE type = 'table'").into_iter().flatten()
    {
        let columns = sqlite_column(&db, &format!("SELECT name FROM pragma_table_info('{table}')"));
        for column in columns.into_iter().flatten() {
            let held = sqlite_column(&db, &format!("SELECT CAST(\"{column}\" AS TEXT) FROM {table}"));
            cells.extend(held.into_iter().flatten());
        }
    }
    cells.retain(|cell| cell.len() >= 4 && cell.parse::<f64>().is_err());
    for row in ["growth", "grace@mail.dev", "Grace Hopper"] {
        assert!(cells.iter().any(|cell| cell == row), "{row} should be among {cells:?}");
    }
    let seen = api.seen.lock().unwrap();
    assert_eq!(seen.len(), 4, "one request for each question, and no more");
    for request in seen.iter() {
        for cell in &cells {
            assert!(!request.contains(cell.as_str()), "{cell} went to the AI: {request}");
        }
    }
}

/// What the AI wrote, run with ↩: what's known to act is refused with the reason,
/// in the bar, and the file doesn't change.
#[test]
fn a_filter_can_t_run_what_acts_from_the_bar() {
    let (fx, mut app) = shop_customers_panel();
    let db = fx.dir.path().join("shop.sqlite3");
    let before = std::fs::read(&db).unwrap();
    let written = "plan = 'scale' OR load_extension('evil') = 1";
    let api = fake_api(vec![claude(&format!(r#"{{"where": "{written}"}}"#))]);
    set_up(&mut app, &api);

    describe(&mut app, "those on scale");
    wait_for(&mut app, "Written in the bar above");
    assert_eq!(bar_value(&app, "WHERE"), written);
    app.key_press(Key::Enter);
    wait_until(&mut app, "the reason", |a| is_painted(a, "It calls load_extension"));
    assert_eq!(bar_value(&app, "WHERE"), written, "it stays, to be put right");
    assert_eq!(std::fs::read(&db).unwrap(), before, "the file is as it was");
}

#[test]
fn render_value_check() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("shop.sqlite3");
        shop_file(&db);
        // As many as are offered, to show them wrapping.
        sql_on_file(
            &db,
            "INSERT INTO plans (name, monthly_price) VALUES ('Algebra', 1), ('Combinatorics', 1), \
             ('Number Theory', 1), ('Trigonometry', 1), ('Statistics', 1)",
        );
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1200.0, 700.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        let api = fake_api(vec![
            claude(
                r#"{"where": "plan NOT IN (SELECT name FROM plans WHERE lower(name) = lower('premium'))"}"#,
            ),
            claude(r#"{"where": "lower(name) IN (lower('grace'), lower('alan'))"}"#),
        ]);
        set_up(&mut app, &api);
        double_click(&mut app, Role::ListBoxOption, "customers");
        wait_until(&mut app, "its rows", |a| a.state().stats().cache.rows > 0);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Where").click();
        app.run_ok();
        describe(&mut app, "those not on premium");
        wait_for(&mut app, "No row in plans has name 'premium'");
        app.ctx.set_theme(theme);
        app.run_ok();
        app.render().unwrap().save(out.join(format!("value-warning-{name}.png"))).unwrap();
        app.get_by_role_and_label(Role::Button, "scale").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("value-swapped-{name}.png"))).unwrap();
        describe(&mut app, "called grace or alan");
        wait_for(&mut app, "No row in customers has name 'grace' or 'alan'");
        app.render().unwrap().save(out.join(format!("value-two-{name}.png"))).unwrap();
    }
}

fn filters_panel(environment: Environment) -> (Fixture, PathBuf, WorkspaceApp) {
    let (fx, db, mut app) = sample(environment);
    double_click(&mut app, Role::ListBoxOption, "customers");
    wait_until(&mut app, "its rows", |a| {
        let s = a.state().stats();
        a.query_by_role_and_label(Role::Grid, "customers").is_some()
            && s.cache.rows > 0
            && s.cache.loading == 0
    });
    app.run_ok();
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    (fx, db, app)
}

fn describe(app: &mut WorkspaceApp, words: &str) {
    // The AI may have been set up since the panel was last drawn.
    app.run_ok();
    app.get_by_role_and_label(Role::TextInput, "Describe the rows you want").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    app.run_ok();
    app.event(egui::Event::Text(words.to_owned()));
    app.run_ok();
    app.key_press(Key::Enter);
    app.step();
}

fn bar_value(app: &WorkspaceApp, label: &str) -> String {
    app.get_by_role_and_label(Role::TextInput, label).accesskit_node().value().unwrap_or_default().to_owned()
}

fn filter_settled(app: &mut WorkspaceApp) {
    wait_until(app, "the rows", |a| {
        let s = a.state().stats();
        !s.waiting && s.cache.loading == 0
    });
    app.run_ok();
}

#[test]
fn a_description_fills_the_bar_and_waits_to_be_run() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let api = fake_api(vec![claude(r#"{"where": "plan = 'scale' AND mrr > 100", "order_by": "mrr DESC"}"#)]);
    set_up(&mut app, &api);

    describe(&mut app, "big scale customers, biggest first");
    wait_for(&mut app, "Written in the bar above");

    // In the bar and the rows, and nothing's run.
    assert_eq!(bar_value(&app, "WHERE"), "plan = 'scale' AND mrr > 100");
    assert_eq!(bar_value(&app, "ORDER BY"), "mrr DESC");
    assert_eq!(app.query_all_by_label("Value").count(), 2);
    assert!(painted(&app).iter().any(|(t, ..)| t.contains("↩ to run")));
    assert!(painted(&app).iter().any(|(t, ..)| t.contains("table · 50 rows")), "not run yet");

    // Return's next stop runs it, from the bar, which has the keyboard.
    app.key_press(Key::Enter);
    app.run_ok();
    filter_settled(&mut app);
    wait_until(&mut app, "its count", |a| painted(a).iter().any(|(t, ..)| t.contains("of 50 rows match")));
    assert_eq!(
        app.get_by_role_and_label(Role::ColumnHeader, "mrr").accesskit_node().sort_direction(),
        Some(egui::accesskit::SortDirection::Descending)
    );

    // Its words and the table's columns, and no row.
    let sent = body(&api, 0);
    let system = sent["system"][0]["text"].as_str().unwrap();
    assert!(system.contains("The table: customers"), "{system}");
    assert!(system.contains("signed_up"), "{system}");
    assert_eq!(sent["messages"][0]["content"], "big scale customers, biggest first");
    let everything = api.seen.lock().unwrap().join("\n");
    assert!(!everything.contains("lovelace"), "a row went to the AI");
    assert!(!everything.contains("@mail.dev"), "a row went to the AI");
}

#[test]
fn a_description_leaves_what_it_doesn_t_mention() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let api = fake_api(vec![
        claude(r#"{"where": "", "order_by": "name"}"#),
        claude(r#"{"where": "mrr > 1", "order_by": ""}"#),
    ]);
    set_up(&mut app, &api);
    describe(&mut app, "by name");
    wait_for(&mut app, "Written in the bar above");
    assert_eq!(bar_value(&app, "WHERE"), "");
    assert_eq!(bar_value(&app, "ORDER BY"), "name");
    describe(&mut app, "paying something");
    wait_until(&mut app, "the filter", |a| {
        a.get_by_role_and_label(Role::TextInput, "WHERE").accesskit_node().value().as_deref()
            == Some("mrr > 1")
    });
    assert_eq!(bar_value(&app, "ORDER BY"), "name", "still");
}

#[test]
fn an_answer_that_can_t_go_in_the_bar_says_so_and_leaves_it() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let api = fake_api(vec![
        claude(r#"{"where": "1 = 1; DROP TABLE customers", "order_by": ""}"#),
        claude("Sorry, I don't know."),
        claude(r#"{"error": "There's no such column as colour."}"#),
        claude(r#"{"where": "plan = 'scale'"}"#),
    ]);
    set_up(&mut app, &api);

    describe(&mut app, "first");
    wait_until(&mut app, "the complaint", |a| {
        painted(a).iter().any(|(t, ..)| t.contains("can't go in the bar"))
    });
    assert_eq!(bar_value(&app, "WHERE"), "");

    describe(&mut app, "second");
    wait_until(&mut app, "the complaint", |a| {
        painted(a).iter().any(|(t, ..)| t.contains("couldn't be read"))
    });
    describe(&mut app, "third");
    wait_until(&mut app, "the reason", |a| {
        painted(a).iter().any(|(t, ..)| t.contains("no such column as colour"))
    });
    assert_eq!(bar_value(&app, "WHERE"), "");

    // It can be asked again.
    describe(&mut app, "fourth");
    wait_for(&mut app, "Written in the bar above");
    assert_eq!(bar_value(&app, "WHERE"), "plan = 'scale'");
}

#[test]
fn closing_the_panel_takes_the_question_back() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let delay = std::time::Duration::from_millis(300);
    let api = fake_api_after(delay, vec![claude(r#"{"where": "plan = 'scale'"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "scale customers");
    wait_until(&mut app, "the question to go", |a| painted(a).iter().any(|(t, ..)| t.contains("Writing it")));
    app.get_by_role_and_label(Role::Button, "Close").click();
    app.step();
    app.step();
    assert!(app.query_by_role_and_label(Role::TextInput, "WHERE").is_none());

    // Its answer comes, and nothing happens.
    std::thread::sleep(delay * 2);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::TextInput, "WHERE").is_none(), "the bar didn't come back");
    app.get_by_role_and_label(Role::Button, "Where").click();
    app.run_ok();
    assert_eq!(bar_value(&app, "WHERE"), "");
}

#[test]
fn with_no_ai_the_panel_says_so_and_picking_still_works() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    ai::install(&app.ctx, Service { keys: ApiKeys::in_memory(), api: Api::default() });
    app.run_ok();
    assert!(
        app.query_by_label("Add an API key from any provider in Settings → AI to describe the rows.")
            .is_some()
    );
    assert!(app.query_by_role_and_label(Role::TextInput, "Describe the rows you want").is_none());
    app.get_by_label("Value").focus();
    app.run_ok();
    app.event(egui::Event::Text("5".into()));
    app.run_ok();
    assert_eq!(bar_value(&app, "WHERE"), "id = 5");

    app.get_by_label("Open Settings → AI").click();
    app.run_ok();
    assert!(app.state().actions.contains(&Action::AiSettings), "{:?}", app.state().actions);
}

/// The Where panel says what to set up as the AI panel does, for describing rows.
#[test]
fn the_where_panel_says_what_to_set_up_as_the_ai_panel_does() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let says = |app: &WorkspaceApp, text: &str| app.query_by_label(text).is_some();
    // Another provider's key, not the picked one's: the picked one is named.
    let keys = ApiKeys::in_memory();
    keys.set(Provider::OpenAi, "sk-test").unwrap();
    ai::install(&app.ctx, Service { keys, api: Api::default() });
    app.run_ok();
    assert!(says(&app, "Add your Anthropic API key in Settings → AI to describe the rows."));
    // That provider picked, its models not listed yet: one to pick.
    let mut ai_now = settings::ai(&app.ctx);
    ai_now.provider = Provider::OpenAi;
    settings::set_ai(&app.ctx, ai_now);
    app.run_ok();
    assert!(says(&app, "Check your OpenAI key in Settings → AI, then pick a model."));
    assert!(app.query_by_role_and_label(Role::TextInput, "Describe the rows you want").is_none());
}

#[test]
fn filters_offer_the_ai_on_prod_too() {
    let (_fx, _db, mut app) = filters_panel(Environment::Prod);
    let api = fake_api(vec![]);
    set_up(&mut app, &api);
    app.run_ok();
    assert!(app.query_by_role_and_label(Role::TextInput, "Describe the rows you want").is_some());
}

#[test]
fn no_rows_says_it_s_the_filter_and_where_to_look_if_the_ai_wrote_it() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let api = fake_api(vec![claude(r#"{"where": "country = 'Germany'"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "customers in Germany");
    wait_for(&mut app, "No row in customers has country 'Germany'");
    app.key_press(Key::Enter);
    app.run_ok();
    filter_settled(&mut app);
    wait_until(&mut app, "the note", |a| {
        painted(a)
            .iter()
            .any(|(t, ..)| t.contains("The AI can't see your rows, so check its values in the bar"))
    });

    // Typed by hand, it doesn't blame the AI.
    app.get_by_role_and_label(Role::TextInput, "WHERE").focus();
    app.run_ok();
    app.key_press_modifiers(Modifiers::COMMAND, Key::A);
    app.key_press(Key::Backspace);
    app.event(egui::Event::Text("country = 'XX'".into()));
    app.run_ok();
    app.key_press(Key::Enter);
    app.run_ok();
    filter_settled(&mut app);
    wait_until(&mut app, "the plain note", |a| {
        let drawn = painted(a);
        drawn.iter().any(|(t, ..)| t.contains("No rows match this filter"))
            && !drawn.iter().any(|(t, ..)| t.contains("AI can't see"))
    });

    // The note's own, under the bar's ×.
    let clear = app.query_all_by_role_and_label(Role::Button, "Clear the filter");
    clear.max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
    app.run_ok();
    filter_settled(&mut app);
    assert!(painted(&app).iter().any(|(t, ..)| t.contains("table · 50 rows")));
    assert!(!painted(&app).iter().any(|(t, ..)| t.contains("No rows match")));
}

#[test]
fn render_describing_rows() {
    let Some(out) = render_dir() else { return };
    for (theme, name) in [(Theme::Light, "light"), (Theme::Dark, "dark")] {
        let fx = Fixture::new();
        let db = fx.dir.path().join("sample.sqlite3");
        sample_file(&db, 200);
        let mut app = workspace_sized(&db, theme, Environment::Local, 2.0, egui::vec2(1200.0, 700.0));
        wait_until(&mut app, "the tables list", |a| {
            a.query_by_role_and_label(Role::ListBoxOption, "customers").is_some()
        });
        let delay = std::time::Duration::from_millis(250);
        let api = fake_api_after(
            delay,
            vec![
                claude(r#"{"where": "plan = 'scale' AND mrr > 300", "order_by": "mrr DESC"}"#),
                claude(r#"{"where": "country = 'Germany'"}"#),
            ],
        );

        set_up(&mut app, &api);
        double_click(&mut app, Role::ListBoxOption, "customers");
        wait_until(&mut app, "its rows", |a| a.state().stats().cache.rows > 0);
        app.run_ok();
        app.get_by_role_and_label(Role::Button, "Where").click();
        app.run_ok();
        app.render().unwrap().save(out.join(format!("describe-empty-{name}.png"))).unwrap();
        describe(&mut app, "big scale customers, biggest first");
        wait_until(&mut app, "the question to go", |a| {
            painted(a).iter().any(|(t, ..)| t.contains("Writing it"))
        });
        app.render().unwrap().save(out.join(format!("describe-writing-{name}.png"))).unwrap();
        wait_for(&mut app, "Written in the bar above");
        app.render().unwrap().save(out.join(format!("describe-written-{name}.png"))).unwrap();
        describe(&mut app, "customers in Germany");
        wait_until(&mut app, "the filter", |a| {
            a.get_by_role_and_label(Role::TextInput, "WHERE").accesskit_node().value().as_deref()
                == Some("country = 'Germany'")
        });
        app.key_press(Key::Enter);
        app.run_ok();
        filter_settled(&mut app);
        wait_until(&mut app, "the note", |a| painted(a).iter().any(|(t, ..)| t.contains("No rows match")));
        app.render().unwrap().save(out.join(format!("describe-no-rows-{name}.png"))).unwrap();
    }
}

#[test]
fn reset_clears_what_was_described_and_takes_the_question_back() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let delay = std::time::Duration::from_millis(300);
    let api = fake_api_after(delay, vec![claude(r#"{"where": "plan = 'scale'"}"#)]);
    set_up(&mut app, &api);
    describe(&mut app, "scale customers");
    wait_until(&mut app, "the question to go", |a| painted(a).iter().any(|(t, ..)| t.contains("Writing it")));
    app.get_by_role_and_label(Role::Button, "Reset").click();
    app.step();
    app.step();
    // Its answer comes, and nothing happens.
    std::thread::sleep(delay * 2);
    app.run_ok();
    assert_eq!(bar_value(&app, "WHERE"), "");
    assert_eq!(bar_value(&app, "Describe the rows you want"), "");
    assert!(!painted(&app).iter().any(|(t, ..)| t.contains("Written in the bar")));
}

#[test]
fn the_panel_holds_still_while_the_ai_writes() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let delay = std::time::Duration::from_millis(300);
    // One row, as the panel has now, so the rows don't change its height.
    let api = fake_api_after(
        delay,
        vec![claude(r#"{"where": "plan = 'scale'"}"#), claude(r#"{"error": "No such column."}"#)],
    );
    set_up(&mut app, &api);
    app.run_ok();
    // What's under the line that changes.
    let place = |a: &WorkspaceApp| {
        let heading = painted(a).into_iter().find(|(t, ..)| t == "PICK CONDITIONS").unwrap().2.top();
        let apply = a.get_by_role_and_label(Role::Button, "Apply").rect().top();
        (heading, apply)
    };
    let waiting = place(&app);
    assert!(painted(&app).iter().any(|(t, ..)| t.contains("never the rows")));

    describe(&mut app, "scale customers");
    wait_until(&mut app, "the question to go", |a| painted(a).iter().any(|(t, ..)| t.contains("Writing it")));
    assert_eq!(place(&app), waiting, "while it's writing");

    wait_for(&mut app, "Written in the bar above");
    assert_eq!(place(&app), waiting, "once it's written");

    describe(&mut app, "by colour");
    wait_until(&mut app, "the question to go", |a| painted(a).iter().any(|(t, ..)| t.contains("Writing it")));
    assert_eq!(place(&app), waiting, "writing again");
    wait_until(&mut app, "the reason", |a| painted(a).iter().any(|(t, ..)| t.contains("No such column")));
    assert_eq!(place(&app), waiting, "with a short complaint");
}

#[test]
fn the_ask_button_asks_once_and_waits_for_the_answer() {
    let (_fx, _db, mut app) = filters_panel(Environment::Local);
    let delay = std::time::Duration::from_millis(300);
    let api = fake_api_after(delay, vec![claude(r#"{"where": "plan = 'scale'"}"#)]);
    set_up(&mut app, &api);
    app.run_ok();
    let enabled =
        |a: &WorkspaceApp| !a.get_by_role_and_label(Role::Button, "Ask").accesskit_node().is_disabled();
    assert!(enabled(&app));

    app.get_by_role_and_label(Role::TextInput, "Describe the rows you want").focus();
    app.run_ok();
    app.event(egui::Event::Text("scale customers".into()));
    app.run_ok();
    // Clicked, not Return.
    app.get_by_role_and_label(Role::Button, "Ask").click();
    app.step();
    wait_until(&mut app, "the question to go", |a| painted(a).iter().any(|(t, ..)| t.contains("Writing it")));
    assert!(!enabled(&app), "not again while it's writing");

    wait_for(&mut app, "Written in the bar above");
    assert!(enabled(&app));
    assert_eq!(bar_value(&app, "WHERE"), "plan = 'scale'");
    assert_eq!(api.seen.lock().unwrap().len(), 1, "asked once");
}
