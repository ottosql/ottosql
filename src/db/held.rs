//! What a query connection holds that goes with it if it drops: a transaction,
//! settings made with SET or USE, temporary tables (design/reconnect.html).
//! Read from each statement's first words as it runs, so a run that has to
//! stop because the connection's gone can say what was lost.

use std::time::{Duration, Instant};

/// What a connection holds, as far as the statements that ran on it tell.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    pub transaction: Option<Open>,
    /// Settings as written: `SET search_path`, `USE shop`.
    pub settings: Vec<String>,
    /// Temporary tables, by name.
    pub temporary: Vec<String>,
}

/// An open transaction: what began it (`BEGIN`, `START TRANSACTION`), when,
/// and the statements since that changed something, by first word and line.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub word: String,
    pub began: Instant,
    pub changes: Vec<(String, usize)>,
}

/// What a run that stopped for a dropped connection lost: a transaction,
/// said in red as a failed run is, or only settings, in amber.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lost {
    Transaction,
    Settings,
}

/// Statements MySQL and MariaDB commit any open transaction before, as their
/// manuals list them (a temporary table's CREATE and DROP aside).
const COMMITS_FIRST: [&str; 10] =
    ["ALTER", "CREATE", "DROP", "GRANT", "LOCK", "RENAME", "REVOKE", "TRUNCATE", "UNLOCK", "ANALYZE"];

/// Statements that only read, or only steer: they change nothing a rollback undoes.
const CHANGES_NOTHING: [&str; 14] = [
    "SELECT",
    "SHOW",
    "EXPLAIN",
    "DESCRIBE",
    "DESC",
    "VALUES",
    "TABLE",
    "SAVEPOINT",
    "RELEASE",
    "SET",
    "RESET",
    "USE",
    "PRAGMA",
    "WITH",
];

impl Held {
    pub fn is_empty(&self) -> bool {
        self.transaction.is_none() && self.settings.is_empty() && self.temporary.is_empty()
    }

    /// Takes in a statement that ran without failing; `line` is where it starts
    /// in the editor.
    pub fn ran(&mut self, sql: &str, line: usize, mysql: bool) {
        let words = words(sql, mysql);
        let word = |i: usize| words.get(i).map(|w| w.to_ascii_uppercase()).unwrap_or_default();
        let first = word(0);
        match first.as_str() {
            "BEGIN" => return self.begin("BEGIN"),
            "START" if word(1) == "TRANSACTION" => return self.begin("START TRANSACTION"),
            "COMMIT" | "END" | "ABORT" => {
                self.transaction = None;
                return;
            }
            "ROLLBACK" if !words.iter().any(|w| w.eq_ignore_ascii_case("TO")) => {
                self.transaction = None;
                return;
            }
            _ => {}
        }
        let temporary = [word(1), word(2)].iter().any(|w| w == "TEMP" || w == "TEMPORARY");
        if mysql && COMMITS_FIRST.contains(&first.as_str()) && !temporary {
            self.transaction = None;
        }
        if let Some(open) = &mut self.transaction
            && let Some(kind) = change(&words)
        {
            open.changes.push((kind, line));
        }
        match first.as_str() {
            "SET" => self.set(&words),
            "RESET" if word(1) == "ALL" => self.settings.clear(),
            "RESET" => {
                let name = format!("SET {}", words[1..].join(" "));
                self.settings.retain(|s| !s.eq_ignore_ascii_case(&name));
            }
            "USE" if mysql && words.len() > 1 => {
                self.settings.retain(|s| !s.starts_with("USE "));
                self.settings.push(format!("USE {}", words[1]));
            }
            "DISCARD" if word(1) == "ALL" => {
                self.settings.clear();
                self.temporary.clear();
            }
            "DISCARD" if word(1).starts_with("TEMP") => self.temporary.clear(),
            "CREATE" if temporary => {
                // CREATE [GLOBAL | LOCAL] TEMP[ORARY] TABLE [IF NOT EXISTS] name
                let at = words.iter().position(|w| w.eq_ignore_ascii_case("TABLE"));
                let rest = at.map_or(&[][..], |at| &words[at + 1..]);
                let skip = if rest.len() > 3 && rest[0].eq_ignore_ascii_case("IF") { 3 } else { 0 };
                if let Some(name) = rest.get(skip)
                    && !self.temporary.iter().any(|t| t.eq_ignore_ascii_case(name))
                {
                    self.temporary.push(name.clone());
                }
            }
            "DROP" => {
                // DROP [TEMPORARY] TABLE [IF EXISTS] a, b
                let at = words.iter().position(|w| w.eq_ignore_ascii_case("TABLE"));
                for name in at.map_or(&[][..], |at| &words[at + 1..]) {
                    let name = name.rsplit('.').next().unwrap_or(name);
                    self.temporary.retain(|t| !t.eq_ignore_ascii_case(name));
                }
            }
            _ => {}
        }
    }

    fn begin(&mut self, word: &str) {
        self.transaction = Some(Open { word: word.to_owned(), began: Instant::now(), changes: Vec::new() });
    }

    /// `SET name …` as a setting that lasts the session; not SET LOCAL, a
    /// transaction's own, or a server-wide one.
    fn set(&mut self, words: &[String]) {
        let word = |i: usize| words.get(i).map(|w| w.to_ascii_uppercase()).unwrap_or_default();
        let name = match word(1).as_str() {
            "" | "LOCAL" | "TRANSACTION" | "GLOBAL" | "PERSIST" | "PERSIST_ONLY" | "CONSTRAINTS" => return,
            w if w.starts_with("@@GLOBAL.") || w.starts_with("@@PERSIST") => return,
            "SESSION" => match word(2).as_str() {
                "" | "CHARACTERISTICS" => return,
                "AUTHORIZATION" => "SESSION AUTHORIZATION".to_owned(),
                _ => words[2].clone(),
            },
            "TIME" if word(2) == "ZONE" => "TIME ZONE".to_owned(),
            _ => words[1].clone(),
        };
        let name = format!("SET {name}");
        if !self.settings.iter().any(|s| s.eq_ignore_ascii_case(&name)) {
            self.settings.push(name);
        }
    }

    /// What went with the connection: the transaction first, then the rest,
    /// as a run that stopped says it. `None` when it held nothing.
    pub fn not_run(&self) -> Option<(Lost, String, String)> {
        let others = self.others();
        if let Some(open) = &self.transaction {
            let title = "Not run: the connection dropped, and its transaction with it";
            let mut body = rolled_back(open);
            if let Some(others) = others {
                body.push_str(&format!(" {others} went with it too."));
            }
            return Some((Lost::Transaction, title.to_owned(), body));
        }
        let title = "Not run: the connection dropped, and what you'd set on it";
        // "without that" for one, as "without it" would read as the connection.
        let them = if self.settings.len() + self.temporary.len() == 1 { "that" } else { "them" };
        others.map(|o| {
            (Lost::Settings, title.to_owned(), format!("{}. Running again goes on without {them}.", went(&o)))
        })
    }

    /// For a run the connection dropped during: what went with it, if anything.
    pub fn lost_note(&self) -> Option<String> {
        let others = self.others();
        match &self.transaction {
            Some(open) => {
                let mut note = rolled_back(open);
                if let Some(others) = others {
                    note.push_str(&format!(" {others} went with it too."));
                }
                Some(note)
            }
            None => others.map(|o| format!("{}.", went(&o))),
        }
    }

    /// The settings and temporary tables, in a sentence's middle: `SET
    /// search_path and the temporary table tmp_orders`.
    fn others(&self) -> Option<String> {
        let mut parts = self.settings.clone();
        match self.temporary.as_slice() {
            [] => {}
            [one] => parts.push(format!("the temporary table {one}")),
            many => parts.push(format!("the temporary tables {}", listed(many))),
        }
        (!parts.is_empty()).then(|| listed(&parts))
    }
}

/// "a, b and c".
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `others` went with it, opening a sentence.
fn went(others: &str) -> String {
    let mut chars = others.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
    format!("{first}{} went with it", chars.as_str())
}

/// The transaction's sentence: what the server rolled back, and what that undid.
fn rolled_back(open: &Open) -> String {
    let since = format!("since {} {}", open.word, ago(open.began.elapsed()));
    match open.changes.as_slice() {
        [] => format!(
            "The server rolled back the transaction it had open {since}; nothing in it had changed anything."
        ),
        [(kind, line)] => format!(
            "The server rolled back everything {since}, so the {kind} on line {line} wasn't saved. To redo it, run again from {}.",
            open.word
        ),
        [(_, line), ..] => format!(
            "The server rolled back everything {since}, so the {} changes from line {line} weren't saved. To redo them, run again from {}.",
            open.changes.len(),
            open.word
        ),
    }
}

/// How long ago, as said: "a moment ago", "4 minutes ago".
pub fn ago(elapsed: Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    match minutes {
        0 => "a moment ago".to_owned(),
        1 => "a minute ago".to_owned(),
        2..60 => format!("{minutes} minutes ago"),
        60..120 => "an hour ago".to_owned(),
        _ => format!("{} hours ago", minutes / 60),
    }
}

/// What a statement in a transaction changes, by its first word: `None` for
/// one that only reads. A WITH's change is the INSERT, UPDATE or DELETE in it.
fn change(words: &[String]) -> Option<String> {
    let first = words.first()?.to_ascii_uppercase();
    if first == "WITH" {
        return words
            .iter()
            .map(|w| w.to_ascii_uppercase())
            .find(|w| matches!(w.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE"));
    }
    (!CHANGES_NOTHING.contains(&first.as_str())).then_some(first)
}

/// The statement's words, in order: keywords and names, a quoted name without
/// its quotes, `@x` and `@@session.x` whole. Strings, numbers, comments and
/// punctuation are skipped (`#` starts one on MySQL and MariaDB). The first
/// 64 are plenty for what's read from them.
fn words(sql: &str, mysql: bool) -> Vec<String> {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let word_char = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '@' | '.');
    while i < chars.len() && out.len() < 64 {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() || c == ',' || c == ';' || c == '(' || c == ')' || c == '=' {
            i += 1;
        } else if (c == '-' && next == Some('-')) || (mysql && c == '#') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i += 2;
        } else if c == '\'' {
            i += 1;
            while i < chars.len() && chars[i] != '\'' {
                i += 1;
            }
            i += 1;
        } else if c == '"' || c == '`' {
            let close = c;
            let start = i + 1;
            i = start;
            while i < chars.len() && chars[i] != close {
                i += 1;
            }
            out.push(chars[start..i.min(chars.len())].iter().collect());
            i += 1;
        } else if word_char(c) && !c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && word_char(chars[i]) {
                i += 1;
            }
            out.push(chars[start..i].iter().collect());
        } else {
            i += 1;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(statements: &[&str], mysql: bool) -> Held {
        let mut held = Held::default();
        for (n, sql) in statements.iter().enumerate() {
            held.ran(sql, n + 1, mysql);
        }
        held
    }

    #[test]
    fn a_transaction_opens_and_closes_with_its_statements() {
        let held = after(&["BEGIN", "SELECT 1", "UPDATE orders SET status = 'paid'"], false);
        let open = held.transaction.as_ref().unwrap();
        assert_eq!((open.word.as_str(), open.changes.clone()), ("BEGIN", vec![("UPDATE".to_owned(), 3)]));
        assert!(after(&["BEGIN", "UPDATE t SET a = 1", "COMMIT"], false).is_empty());
        assert!(after(&["start transaction", "delete from t", "rollback"], true).is_empty());
        // Back to a savepoint is still inside it.
        let kept =
            after(&["BEGIN", "SAVEPOINT a", "INSERT INTO t VALUES (1)", "ROLLBACK TO SAVEPOINT a"], false);
        assert!(kept.transaction.is_some());
        assert!(after(&["SELECT 1", "UPDATE t SET a = 1"], false).is_empty(), "no transaction, nothing held");
    }

    #[test]
    fn mysql_commits_before_a_schema_change_but_not_a_temporary_table() {
        assert!(
            after(&["START TRANSACTION", "UPDATE t SET a = 1", "ALTER TABLE t ADD b INT"], true)
                .transaction
                .is_none()
        );
        assert!(
            after(&["BEGIN", "UPDATE t SET a = 1", "ALTER TABLE t ADD b INT"], false).transaction.is_some(),
            "PostgreSQL's DDL is transactional"
        );
        let temp = after(&["START TRANSACTION", "CREATE TEMPORARY TABLE x (a INT)"], true);
        assert!(temp.transaction.is_some());
        assert_eq!(temp.temporary, ["x"]);
    }

    #[test]
    fn settings_that_last_the_session_are_kept_by_name() {
        let held = after(
            &[
                "SET search_path TO billing",
                "SET LOCAL statement_timeout = 0",
                "set session sql_mode = ''",
                "SET @@GLOBAL.max_connections = 10",
                "SET TIME ZONE 'UTC'",
                "SET search_path = public",
            ],
            false,
        );
        assert_eq!(held.settings, ["SET search_path", "SET sql_mode", "SET TIME ZONE"]);
        assert_eq!(
            after(&["SET search_path TO x", "RESET search_path"], false).settings,
            Vec::<String>::new()
        );
        assert!(after(&["SET a = 1", "SET b = 2", "RESET ALL"], false).settings.is_empty());
        assert_eq!(after(&["USE shop", "USE other"], true).settings, ["USE other"]);
        assert_eq!(after(&["SET NAMES utf8mb4", "SET @mark = 1"], true).settings, ["SET NAMES", "SET @mark"]);
    }

    #[test]
    fn temporary_tables_come_and_go_by_name() {
        let held = after(
            &[
                "CREATE TEMP TABLE IF NOT EXISTS \"Tmp Orders\" (id int)",
                "CREATE LOCAL TEMPORARY TABLE b AS SELECT 1",
                "CREATE TABLE kept (id int)",
            ],
            false,
        );
        assert_eq!(held.temporary, ["Tmp Orders", "b"]);
        assert_eq!(
            after(&["CREATE TEMPORARY TABLE a (x INT)", "DROP TEMPORARY TABLE IF EXISTS a"], true).temporary,
            Vec::<String>::new()
        );
        assert!(after(&["CREATE TEMP TABLE a (x int)", "DISCARD TEMP"], false).is_empty());
    }

    #[test]
    fn comments_strings_and_a_with_s_change_are_read_right() {
        let held = after(
            &[
                "-- the month's\n/* first */ BEGIN",
                "WITH old AS (SELECT 1) DELETE FROM t WHERE 'UPDATE' = ''",
            ],
            false,
        );
        assert_eq!(held.transaction.unwrap().changes, [("DELETE".to_owned(), 2)]);
        assert!(
            after(&["BEGIN", "WITH a AS (SELECT 1) SELECT * FROM a"], false)
                .transaction
                .unwrap()
                .changes
                .is_empty()
        );
        assert_eq!(after(&["# a note\nUSE shop"], true).settings, ["USE shop"]);
    }

    #[test]
    fn a_lost_transaction_says_what_it_undid() {
        let held = after(&["BEGIN", "UPDATE orders SET status = 'shipped' WHERE id = 412"], false);
        let (lost, title, body) = held.not_run().unwrap();
        assert_eq!(lost, Lost::Transaction);
        assert_eq!(title, "Not run: the connection dropped, and its transaction with it");
        assert_eq!(
            body,
            "The server rolled back everything since BEGIN a moment ago, so the UPDATE on line 2 wasn't saved. To redo it, run again from BEGIN."
        );
        let many = after(
            &["START TRANSACTION", "INSERT INTO t VALUES (1)", "UPDATE t SET a = 2", "SET @x = 1"],
            true,
        );
        assert_eq!(
            many.not_run().unwrap().2,
            "The server rolled back everything since START TRANSACTION a moment ago, so the 2 changes from line 2 weren't saved. To redo them, run again from START TRANSACTION. SET @x went with it too."
        );
        assert_eq!(
            after(&["BEGIN", "SELECT 1"], false).not_run().unwrap().2,
            "The server rolled back the transaction it had open since BEGIN a moment ago; nothing in it had changed anything."
        );
    }

    #[test]
    fn lost_settings_say_what_s_gone_and_that_running_goes_on() {
        let held = after(&["SET search_path TO billing", "CREATE TEMP TABLE tmp_orders (id int)"], false);
        let (lost, title, body) = held.not_run().unwrap();
        assert_eq!(lost, Lost::Settings);
        assert_eq!(title, "Not run: the connection dropped, and what you'd set on it");
        assert_eq!(
            body,
            "SET search_path and the temporary table tmp_orders went with it. Running again goes on without them."
        );
        let one = after(&["SET search_path TO billing"], false).not_run().unwrap().2;
        assert_eq!(one, "SET search_path went with it. Running again goes on without that.");
        let temps = after(&["CREATE TEMP TABLE a (x int)", "CREATE TEMP TABLE b (x int)"], false);
        assert_eq!(temps.lost_note().unwrap(), "The temporary tables a and b went with it.");
        assert!(temps.not_run().unwrap().2.ends_with("without them."));
        assert!(Held::default().not_run().is_none());
        assert!(Held::default().lost_note().is_none());
    }

    #[test]
    fn how_long_ago_reads_as_said() {
        let said = |secs| ago(Duration::from_secs(secs));
        assert_eq!(said(20), "a moment ago");
        assert_eq!(said(70), "a minute ago");
        assert_eq!(said(4 * 60 + 5), "4 minutes ago");
        assert_eq!(said(65 * 60), "an hour ago");
        assert_eq!(said(3 * 3600 + 10), "3 hours ago");
    }
}
