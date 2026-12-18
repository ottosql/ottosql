//! A query tab's conversation with the AI (REQUIREMENTS.md AI-8): what was
//! asked, what came back, and the SQL cards cut from each reply. A thread
//! lasts as long as its tab; nothing is saved.

use std::ops::Range;
use std::time::Instant;

use serde_json::Value;

use super::provider::{Provider, Turn};
use crate::editor::sql::{self, Dialect, Kind};

/// SQL picked in the editor and sent along with a question.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    /// Where it was in the editor's text, as bytes, when it was picked.
    pub range: Range<usize>,
    pub text: String,
    /// Its first and last lines, from 1.
    pub lines: (usize, usize),
    /// A statement that failed, sent by Fix with AI, rather than a selection.
    pub failed: bool,
}

impl Attached {
    /// The selection `range` of `text`, unless it's only blank space.
    pub fn new(text: &str, range: Range<usize>) -> Option<Self> {
        let picked = text.get(range.clone())?;
        if picked.trim().is_empty() {
            return None;
        }
        let first = sql::line_col(text, range.start).0;
        // A selection that ends just past a line's end ends on that line.
        let end = if picked.ends_with('\n') { range.end - 1 } else { range.end };
        let last = sql::line_col(text, end).0;
        Some(Self { range, text: picked.to_owned(), lines: (first, last), failed: false })
    }

    /// A statement that failed, for Fix with AI, with the `;` that ends it
    /// (a statement's range stops short of it), so a fix that ends in one
    /// differs only where it should.
    pub fn failed_statement(text: &str, range: Range<usize>) -> Option<Self> {
        let semicolon = text.get(range.end..).is_some_and(|rest| rest.starts_with(';'));
        let end = if semicolon { range.end + 1 } else { range.end };
        Self::new(text, range.start..end).map(|a| Self { failed: true, ..a })
    }

    /// "lines 2–8", or "line 4".
    pub fn label(&self) -> String {
        match self.lines {
            (a, b) if a == b => format!("line {a}"),
            (a, b) => format!("lines {a}–{b}"),
        }
    }
}

#[derive(Default)]
pub struct Thread {
    pub messages: Vec<Message>,
    /// Counts New chats, so an answer to a cleared thread is dropped.
    pub generation: u64,
    /// What the thread is waiting on, and since when.
    pub busy: Option<(Instant, &'static str)>,
}

pub enum Message {
    User(UserMessage),
    Ai(AiMessage),
    /// A line from OttoSQL itself: "Ran EXPLAIN · 31 ms".
    Note {
        text: String,
        ok: bool,
        /// What pointing at it says, when there's more to it.
        tip: Option<&'static str>,
    },
    /// A question that got no answer; Try again asks it again.
    Failed {
        /// Why, or `STOPPED`.
        error: String,
        question: usize,
    },
}

/// What a question stopped while waiting says instead of an error.
pub const STOPPED: &str = "Stopped";

pub struct UserMessage {
    /// What the bubble shows: the words typed, or "Optimize".
    pub shown: String,
    /// What was asked, without the SQL: kept to ask again.
    pub words: String,
    /// What the AI is told: the question, the SQL, and EXPLAIN's plan.
    pub sent: String,
    pub attached: Option<Attached>,
    /// Unanswered, so it's left out of the conversation sent next time.
    pub failed: bool,
}

pub struct AiMessage {
    /// "Claude Opus 5.5"
    pub model: String,
    pub provider: Provider,
    pub text: String,
    pub raw: Option<Value>,
    /// Stopped at the length limit.
    pub cut: bool,
    pub parts: Vec<Part>,
    /// The SQL the question was about: what Replace selection replaces.
    pub about: Option<Attached>,
}

pub enum Part {
    Prose(String),
    /// A fenced block that isn't SQL.
    Code(String),
    Sql(Card),
}

/// SQL the AI wrote, which the user can put in the editor.
pub struct Card {
    pub sql: String,
    /// A read-only count of the rows a change would touch, from the AI.
    pub count_sql: Option<String>,
    pub effect: Effect,
    pub impact: Impact,
    pub done: Option<Done>,
    /// Line by line against the SQL it would replace, when they're alike.
    pub diff: Option<Vec<Diff>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Reads,
    ChangesData,
    ChangesSchema,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Impact {
    NotCounted,
    Counting,
    Rows(u64),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Done {
    Replaced,
    Inserted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Diff {
    Same(String),
    Removed(String),
    Added(String),
}

impl Thread {
    /// The conversation so far, for the next request: answered questions
    /// and their answers.
    pub fn turns(&self) -> Vec<Turn> {
        self.messages
            .iter()
            .filter_map(|m| match m {
                Message::User(u) if !u.failed => {
                    Some(Turn { from_user: true, text: u.sent.clone(), raw: None })
                }
                Message::Ai(a) => {
                    // Claude's own blocks go back as they came; to anyone else, its text.
                    let raw = a.raw.clone().filter(|_| a.provider == Provider::Anthropic);
                    Some(Turn { from_user: false, text: a.text.clone(), raw })
                }
                _ => None,
            })
            .collect()
    }

    /// Stop: the question waited on is left unanswered, as one that failed,
    /// and kept out of the conversation sent next time.
    pub fn stop(&mut self) {
        if self.busy.take().is_none() {
            return;
        }
        let Some(question) = self.messages.iter().rposition(|m| matches!(m, Message::User(_))) else {
            return;
        };
        if let Message::User(user) = &mut self.messages[question] {
            user.failed = true;
        }
        self.messages.push(Message::Failed { error: STOPPED.into(), question });
    }

    /// New chat.
    pub fn clear(&mut self) {
        self.messages.clear();
        self.busy = None;
        self.generation += 1;
    }

    pub fn card_mut(&mut self, message: usize, card: usize) -> Option<&mut Card> {
        let Some(Message::Ai(ai)) = self.messages.get_mut(message) else { return None };
        ai.cards_mut().nth(card)
    }
}

impl AiMessage {
    pub fn cards(&self) -> impl Iterator<Item = &Card> {
        self.parts.iter().filter_map(|p| match p {
            Part::Sql(card) => Some(card),
            _ => None,
        })
    }

    pub fn cards_mut(&mut self) -> impl Iterator<Item = &mut Card> {
        self.parts.iter_mut().filter_map(|p| match p {
            Part::Sql(card) => Some(card),
            _ => None,
        })
    }
}

impl Card {
    /// Replace selection is offered for SQL that does the same kind of thing
    /// as what was selected: a rewrite, not an index to go with it.
    pub fn replaces(&self, about: Option<&Attached>, dialect: Dialect) -> bool {
        about.is_some_and(|a| effect(&a.text, dialect) == self.effect)
    }
}

/// Cuts a reply into prose and SQL cards. Each `` ```sql `` block is a card; a
/// `` ```sql count `` block right after a change is that card's count query.
pub fn parse(text: &str, dialect: Dialect, about: Option<&Attached>) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut prose = String::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(info) = line.trim_start().strip_prefix("```") else {
            prose.push_str(line);
            prose.push('\n');
            continue;
        };
        flush(&mut prose, &mut parts);
        let info = info.trim().to_ascii_lowercase();
        let body: Vec<&str> = lines.by_ref().take_while(|l| !l.trim_start().starts_with("```")).collect();
        let code = body.join("\n").trim_matches('\n').to_owned();
        if code.trim().is_empty() {
            continue;
        }
        let is_count = matches!(info.as_str(), "sql count" | "sql-count" | "count");
        let is_sql =
            matches!(info.as_str(), "sql" | "postgresql" | "postgres" | "pgsql" | "mysql" | "sqlite");
        if is_count
            && let Some(Part::Sql(card)) = parts.last_mut()
            && card.count_sql.is_none()
        {
            card.count_sql = Some(code);
        } else if is_sql {
            let effect = effect(&code, dialect);
            let diff = about.and_then(|a| diff(&a.text, &code));
            parts.push(Part::Sql(Card {
                sql: code,
                count_sql: None,
                effect,
                impact: Impact::NotCounted,
                done: None,
                diff,
            }));
        } else {
            parts.push(Part::Code(code));
        }
    }
    flush(&mut prose, &mut parts);
    parts
}

fn flush(prose: &mut String, parts: &mut Vec<Part>) {
    let text = prose.trim();
    if !text.is_empty() {
        parts.push(Part::Prose(text.to_owned()));
    }
    prose.clear();
}

/// What running this SQL would do: the strongest of its statements.
pub fn effect(sql: &str, dialect: Dialect) -> Effect {
    const SCHEMA: &[&str] = &["CREATE", "ALTER", "DROP", "RENAME", "COMMENT", "GRANT", "REVOKE"];
    let mut strongest = Effect::Reads;
    for range in sql::statements(sql, dialect) {
        let statement = &sql[range];
        let first = sql::tokens(statement, dialect)
            .into_iter()
            .find(|t| matches!(t.kind, Kind::Keyword | Kind::Word))
            .map(|t| &statement[t.range]);
        if first.is_some_and(|w| SCHEMA.iter().any(|s| s.eq_ignore_ascii_case(w))) {
            return Effect::ChangesSchema;
        }
        if sql::is_write(statement, dialect) {
            strongest = Effect::ChangesData;
        }
    }
    strongest
}

/// A line diff from `old` to `new`, when enough of it is shared to help:
/// at least a third of the shorter one's lines.
pub fn diff(old: &str, new: &str) -> Option<Vec<Diff>> {
    let a: Vec<&str> = old.trim().lines().map(str::trim_end).collect();
    let b: Vec<&str> = new.trim().lines().map(str::trim_end).collect();
    if a == b || a.len() > 300 || b.len() > 300 {
        return None;
    }
    // Longest common subsequence, by dynamic programming over the lines.
    let mut lcs = vec![vec![0u16; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] { lcs[i + 1][j + 1] + 1 } else { lcs[i + 1][j].max(lcs[i][j + 1]) };
        }
    }
    let shared = lcs[0][0] as usize;
    let shared_text = a.iter().filter(|l| !l.trim().is_empty()).count().min(b.len());
    if shared == 0 || shared * 3 < shared_text {
        return None;
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            out.push(Diff::Same(a[i].to_owned()));
            (i, j) = (i + 1, j + 1);
        } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            out.push(Diff::Removed(a[i].to_owned()));
            i += 1;
        } else {
            out.push(Diff::Added(b[j].to_owned()));
            j += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPLY: &str = "Two things make it slow:\n- the subquery\n- the year filter\n\n\
        ```sql\nselect plan, count(*)\nfrom customers\ngroup by plan;\n```\n\
        An index helps too:\n```sql\ncreate index c_signed on customers (signed_up);\n```\n\
        And to move them:\n```sql\nupdate customers set plan = 'growth' where mrr > 300;\n```\n\
        ```sql count\nselect count(*) from customers where mrr > 300;\n```\n```text\nplan\n```";

    #[test]
    fn replies_are_cut_into_prose_and_cards() {
        let parts = parse(REPLY, Dialect::Postgres, None);
        let kinds: Vec<String> = parts
            .iter()
            .map(|p| match p {
                Part::Prose(t) => format!("prose:{}", t.lines().next().unwrap()),
                Part::Code(t) => format!("code:{t}"),
                Part::Sql(c) => format!("{:?}:{}", c.effect, c.count_sql.is_some()),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "prose:Two things make it slow:",
                "Reads:false",
                "prose:An index helps too:",
                "ChangesSchema:false",
                "prose:And to move them:",
                "ChangesData:true",
                "code:plan",
            ]
        );
    }

    #[test]
    fn a_reply_cut_off_mid_block_still_gives_its_card() {
        let parts = parse("Here:\n```sql\nselect 1", Dialect::Mysql, None);
        assert!(matches!(&parts[1], Part::Sql(c) if c.sql == "select 1"));
    }

    #[test]
    fn rewrites_are_diffed_against_the_selection() {
        let old = "select plan,\n  count(*)\nfrom customers\nwhere extract(year from signed_up) = 2026\ngroup by plan;";
        let new = "select plan,\n  count(*)\nfrom customers\nwhere signed_up >= '2026-01-01'\ngroup by plan;";
        let d = diff(old, new).unwrap();
        assert_eq!(d.iter().filter(|l| matches!(l, Diff::Removed(_))).count(), 1);
        assert_eq!(d[3], Diff::Removed("where extract(year from signed_up) = 2026".into()));
        assert_eq!(d[4], Diff::Added("where signed_up >= '2026-01-01'".into()));
        assert_eq!(diff("select 1;", "create index i on t (a);"), None);
    }

    #[test]
    fn attachments_know_their_lines() {
        let text = "-- report\nselect 1\nfrom t;\n";
        let a = Attached::new(text, 10..text.len()).unwrap();
        assert_eq!((a.lines, a.label().as_str()), ((2, 3), "lines 2–3"));
        assert_eq!(Attached::new(text, 9..10), None);
    }

    #[test]
    fn replace_is_offered_for_the_same_kind_of_sql() {
        let about = Attached::new("select 1", 0..8).unwrap();
        let parts = parse(REPLY, Dialect::Postgres, Some(&about));
        let offers: Vec<bool> = parts
            .iter()
            .filter_map(|p| match p {
                Part::Sql(c) => Some(c.replaces(Some(&about), Dialect::Postgres)),
                _ => None,
            })
            .collect();
        assert_eq!(offers, [true, false, false]);
    }

    #[test]
    fn failed_questions_are_left_out_of_the_conversation() {
        let mut thread = Thread::default();
        let user = |sent: &str, failed| {
            Message::User(UserMessage {
                shown: sent.into(),
                words: sent.into(),
                sent: sent.into(),
                attached: None,
                failed,
            })
        };
        thread.messages.push(user("lost", true));
        thread.messages.push(Message::Failed { error: "no".into(), question: 0 });
        thread.messages.push(user("asked", false));
        thread.messages.push(Message::Ai(AiMessage {
            model: "m".into(),
            provider: Provider::OpenAi,
            text: "answer".into(),
            raw: Some(Value::Null),
            cut: false,
            parts: Vec::new(),
            about: None,
        }));
        let turns = thread.turns();
        assert_eq!(turns.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(), ["asked", "answer"]);
        assert_eq!(turns[1].raw, None);
    }
}
