//! Rename, truncate and delete a table, from the tables list's right-click
//! menu (proposal 15, WS-11). The dialog says what each will do on this
//! database, offers what the database needs to let it go ahead as a box to
//! tick (never ticked for you), shows the SQL, and stages it like any other
//! change, for Commit to run.

use std::collections::HashSet;

use egui::{Frame, Id, Key, Margin, Modal, RichText};

use super::{COMMIT, Loadable, Workspace, plural};
use crate::db::alter::key_id;
use crate::db::browse::{Dialect, TableInfo, TableRef};
use crate::db::can::Can;
use crate::db::tables::TableAction;
use crate::grid::thousands;
use crate::model::Environment;
use crate::theme::{Palette, sans, semibold};
use crate::widgets::{self, InputOpts, Kind};

/// Which menu item opened the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pick {
    Rename,
    Truncate,
    Delete,
}

/// The boxes ticked so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Choices {
    /// Truncate: empty the tables pointing at it too.
    pub also: bool,
    /// Truncate: numbering starts again.
    pub restart: bool,
    /// Delete, PostgreSQL: what depends on it goes too.
    pub cascade: bool,
    /// Delete, MySQL and SQLite: the keys pointing at it are dropped first.
    pub drop_keys: bool,
    /// Delete, MySQL and SQLite: the views reading it go too.
    pub drop_views: bool,
}

pub(super) struct TableDialog {
    pick: Pick,
    info: TableInfo,
    name: String,
    /// On Prod, the table's name typed out.
    typed: String,
    choices: Choices,
    /// Why what it needs to know couldn't be read.
    pub failed: Option<String>,
    focused: bool,
}

impl TableDialog {
    pub(super) fn new(pick: Pick, info: TableInfo) -> Self {
        let name = info.table.name.clone();
        TableDialog {
            pick,
            info,
            name,
            typed: String::new(),
            choices: Choices::default(),
            failed: None,
            focused: false,
        }
    }
}

/// How many rows a table has, as far as is known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Rows {
    /// PostgreSQL's and MySQL's estimate, as the list shows it.
    About(u64),
    /// Counted, read-only (SQLite).
    Exactly(u64),
    Counting,
    Unknown,
}

impl Rows {
    fn phrase(self) -> Option<String> {
        let rows = |n: u64| if n == 1 { "1 row".to_owned() } else { format!("{} rows", thousands(n)) };
        match self {
            Rows::About(n) => Some(format!("about {}", rows(n))),
            Rows::Exactly(n) => Some(rows(n)),
            Rows::Counting | Rows::Unknown => None,
        }
    }
}

/// A table with a key pointing at the one the dialog is for.
#[derive(Clone, Debug)]
pub(super) struct Pointer {
    pub table: TableRef,
    pub label: String,
    pub rows: Rows,
    /// Its staged cell edits, added and deleted rows.
    pub edits: usize,
    /// Its keys pointing at the table, by key id.
    pub keys: Vec<String>,
}

/// What the dialog needs to know, from the table's structure and those of
/// the tables pointing at it.
#[derive(Clone, Debug)]
pub(super) struct Facts {
    pub dialect: Dialect,
    /// The database, as the dialog names it: "MariaDB".
    pub server: &'static str,
    /// What the database can do.
    pub can: Can,
    pub table: TableRef,
    pub label: String,
    pub rows: Rows,
    /// Its staged cell edits, added and deleted rows.
    pub edits: usize,
    /// Everything staged on it, schema changes too.
    pub changes: usize,
    /// Tables with a key pointing straight at it.
    pub pointing: Vec<Pointer>,
    /// Every table pointing at it, directly or through another, nearest first.
    pub closure: Vec<Pointer>,
    /// Who points at whom in `closure`, by label, nearest first.
    pub chain: Vec<(String, String)>,
    pub views: Vec<(TableRef, String)>,
    /// SQLite: whether this connection enforces foreign keys.
    pub enforced: bool,
    /// SQLite: the table uses AUTOINCREMENT, which remembers the last id.
    pub autoincrement: bool,
    /// PostgreSQL: index and sequence names made from the table's, which a rename leaves.
    pub kept: Vec<String>,
    /// Other tables' and views' names, which a new name can't take.
    pub taken: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Which {
    Also,
    Restart,
    Cascade,
    DropKeys,
    DropViews,
}

#[derive(Clone, Debug)]
pub(super) struct Opt {
    pub which: Which,
    pub label: String,
    pub sub: Option<String>,
    /// The database refuses without it.
    pub needed: bool,
    pub on: bool,
}

/// What the dialog shows, and what it stages.
#[derive(Clone, Debug)]
pub(super) struct Content {
    pub title: String,
    pub paras: Vec<String>,
    pub warns: Vec<String>,
    pub options: Vec<Opt>,
    /// The SQL, as Commit will run it; other tables' key drops first.
    pub sql: Vec<String>,
    pub action: TableAction,
    /// Everything needed is ticked, and a new name is a good one.
    pub ready: bool,
    pub bad_name: Option<String>,
    /// Rolled back with the rest if anything at Commit fails.
    pub rolled_back: bool,
    pub foot: String,
    /// The button, which stages: "Stage delete". Amber, not red: nothing
    /// runs until Commit (decided 2026-10-29).
    pub ok: &'static str,
}

/// "a, b and c".
pub(super) fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn possessive(name: &str) -> String {
    if name.ends_with('s') { format!("{name}'") } else { format!("{name}'s") }
}

/// A sentence's first letter, unless it starts with a table's name, which keeps its case.
fn sentence(text: String) -> String {
    match text.strip_prefix("the ") {
        Some(rest) => format!("The {rest}"),
        None => text,
    }
}

fn staged(n: usize, what: &str) -> String {
    plural(n, &format!("staged {what}"))
}

/// What the dialog says and stages, for what's known and what's ticked.
pub(super) fn compose(f: &Facts, pick: Pick, c: &Choices, name: &str) -> Content {
    let d = f.dialect;
    let db = f.server;
    let label = &f.label;
    let keys: Vec<String> =
        f.pointing.iter().map(|p| format!("{} key to it", possessive(&p.label))).collect();
    let views: Vec<String> = f.views.iter().map(|(_, v)| format!("the view {v}")).collect();
    let rolled = "Part of the commit's transaction: if anything in it fails, nothing changes.".to_owned();
    let mut paras = Vec::new();
    let mut warns = Vec::new();
    let mut options = Vec::new();
    let mut sql = Vec::new();
    let mut ready = true;
    let mut bad_name = None;
    let (title, action, foot, ok) = match pick {
        Pick::Rename => {
            let to = name.trim();
            if to.is_empty() || to == f.table.name {
                ready = false;
            } else if f.taken.iter().any(|t| t.eq_ignore_ascii_case(to)) {
                ready = false;
                bad_name = Some(format!("{to} is taken."));
            }
            let along = |things: Vec<String>| match things.len() {
                0 => String::new(),
                1 => format!(", and so does {}", things[0]),
                _ => format!(", and so do {}", list(&things)),
            };
            match d {
                Dialect::Postgres => {
                    paras.push(format!(
                        "Its indexes, triggers and keys go with it{}.",
                        along([keys.clone(), views.clone()].concat())
                    ));
                    if !f.kept.is_empty() {
                        paras.push(format!(
                            "Names made from the old one stay as they are: {}.",
                            list(&f.kept)
                        ));
                    }
                }
                Dialect::Mysql => {
                    paras.push(format!("Its indexes, triggers and keys go with it{}.", along(keys.clone())));
                    for (_, v) in &f.views {
                        warns.push(format!(
                            "The view {v} uses {label} by name, and fails until it's changed: {db} doesn't \
                             rewrite views."
                        ));
                    }
                }
                Dialect::Sqlite => {
                    let rewritten = [keys.clone(), views.clone()].concat();
                    let rewrites = if rewritten.is_empty() {
                        String::new()
                    } else {
                        format!(", and SQLite rewrites {} to the new name", list(&rewritten))
                    };
                    paras.push(format!("Its indexes, triggers and keys go with it{rewrites}."));
                }
            }
            if f.changes > 0 {
                paras.push(format!(
                    "Its {} kept, and made first, under the old name.",
                    staged_are(f.changes, "change")
                ));
            }
            let foot = if f.can.roll_back_schema_changes {
                rolled.clone()
            } else {
                format!("{db} commits a rename as it runs: it can't be rolled back.")
            };
            let to = if to.is_empty() { f.table.name.clone() } else { to.to_owned() };
            (format!("Rename {label}"), TableAction::Rename { to }, foot, "Stage rename")
        }
        Pick::Truncate => {
            paras.push(match (d, f.rows.phrase()) {
                (Dialect::Sqlite, Some(rows)) => format!(
                    "SQLite has no TRUNCATE, so this deletes every row: {rows}. The table, its columns, keys and \
                     indexes stay."
                ),
                (Dialect::Sqlite, None) => "SQLite has no TRUNCATE, so this deletes every row. The table, its \
                                            columns, keys and indexes stay."
                    .to_owned(),
                (Dialect::Postgres | Dialect::Mysql, Some(rows)) => {
                    format!("All {rows} go. The table, its columns, keys and indexes stay.")
                }
                (Dialect::Postgres | Dialect::Mysql, None) => {
                    "Every row goes. The table, its columns, keys and indexes stay.".to_owned()
                }
            });
            if !f.closure.is_empty() {
                let why = f
                    .chain
                    .iter()
                    .enumerate()
                    .map(|(i, (from, to))| {
                        if i == 0 {
                            format!("{from} has a key pointing at {to}")
                        } else {
                            format!("{from} one at {to}")
                        }
                    })
                    .collect::<Vec<_>>();
                let why = list(&why);
                let names: Vec<String> = f.closure.iter().map(|p| p.label.clone()).collect();
                let counts: Vec<String> = f
                    .closure
                    .iter()
                    .map(|p| match p.rows.phrase() {
                        Some(rows) => format!("{}, {rows}", p.label),
                        None => p.label.clone(),
                    })
                    .collect();
                let needed = !f.can.optional_foreign_keys || f.enforced;
                let (warn, option) = match d {
                    Dialect::Postgres => (
                        format!("{why}, so PostgreSQL won't truncate {label} alone."),
                        format!("Truncate {} too", list(&names)),
                    ),
                    Dialect::Mysql => (
                        format!(
                            "{why}. {db} won't truncate a table a key points at, even when the other table is \
                             empty."
                        ),
                        format!("Truncate {} too, with key checks off while they run", list(&names)),
                    ),
                    Dialect::Sqlite if f.enforced => (
                        format!(
                            "{why}, and with foreign keys on, SQLite won't delete rows still pointed at."
                        ),
                        format!("Empty {} first", list(&names)),
                    ),
                    Dialect::Sqlite => (
                        format!(
                            "{why}. Foreign keys are off on this connection, so their rows would point at nothing."
                        ),
                        format!("Empty {} too", list(&names)),
                    ),
                };
                warns.push(sentence(warn));
                options.push(Opt {
                    which: Which::Also,
                    label: option,
                    sub: Some(counts.join("; ")),
                    needed,
                    on: c.also,
                });
                ready &= c.also || !needed;
            }
            match d {
                Dialect::Postgres => options.push(Opt {
                    which: Which::Restart,
                    label: "Restart ID numbering".into(),
                    sub: Some("The next row gets id 1 (RESTART IDENTITY).".into()),
                    needed: false,
                    on: c.restart,
                }),
                Dialect::Mysql => {
                    paras.push("AUTO_INCREMENT starts again at 1, as it always does after a truncate.".into())
                }
                Dialect::Sqlite if f.autoincrement => options.push(Opt {
                    which: Which::Restart,
                    label: "Restart ID numbering".into(),
                    sub: Some(format!("{label} uses AUTOINCREMENT, which remembers the last id.")),
                    needed: false,
                    on: c.restart,
                }),
                Dialect::Sqlite => {
                    paras.push("Its ids start at 1 again by themselves once it's empty.".into())
                }
            }
            if f.edits > 0 {
                paras.push(format!("Its {} thrown away.", staged_are(f.edits, "edit")));
            }
            if c.also {
                for p in f.closure.iter().filter(|p| p.edits > 0) {
                    paras.push(format!(
                        "{} {} thrown away.",
                        possessive(&p.label),
                        staged_are(p.edits, "edit")
                    ));
                }
            }
            let foot = if f.can.roll_back_schema_changes {
                rolled.clone()
            } else {
                format!("{db} commits a truncate as it runs: it can't be rolled back.")
            };
            let also = if c.also { f.closure.iter().map(|p| p.table.clone()).collect() } else { Vec::new() };
            // PostgreSQL restarts numbering when asked; SQLite only has a number to restart
            // with AUTOINCREMENT, and MySQL always does.
            let restart = c.restart
                && match d {
                    Dialect::Postgres => true,
                    Dialect::Mysql | Dialect::Sqlite => f.autoincrement,
                };
            (format!("Truncate {label}?"), TableAction::Truncate { also, restart }, foot, "Stage truncate")
        }
        Pick::Delete => {
            paras.push(match f.rows.phrase() {
                Some(rows) => format!("{label} and its {rows} go, with its indexes and triggers."),
                None => format!("{label} and all its rows go, with its indexes and triggers."),
            });
            let mut cascade = false;
            let mut drop_keys = Vec::new();
            let mut drop_views = Vec::new();
            match d {
                Dialect::Postgres => {
                    let deps: Vec<String> = f
                        .pointing
                        .iter()
                        .map(|p| format!("{} has a key pointing at it", p.label))
                        .chain(f.views.iter().map(|(_, v)| format!("the view {v} uses it")))
                        .collect();
                    if !deps.is_empty() {
                        warns.push(sentence(format!(
                            "{}, so PostgreSQL won't delete {label} on its own.",
                            list(&deps)
                        )));
                        let stay = match f.pointing.len() {
                            0 => String::new(),
                            n => {
                                let names: Vec<String> = f.pointing.iter().map(|p| p.label.clone()).collect();
                                format!(
                                    " {} and {} rows stay.",
                                    list(&names),
                                    if n == 1 { "its" } else { "their" }
                                )
                            }
                        };
                        options.push(Opt {
                            which: Which::Cascade,
                            label: "Drop what depends on it too (CASCADE)".into(),
                            sub: Some(format!(
                                "{}.{stay}",
                                sentence(list(&[keys.clone(), views.clone()].concat()))
                            )),
                            needed: true,
                            on: c.cascade,
                        });
                        ready &= c.cascade;
                        cascade = c.cascade;
                    }
                }
                Dialect::Mysql | Dialect::Sqlite => {
                    if !f.pointing.is_empty() {
                        let names: Vec<String> = f.pointing.iter().map(|p| p.label.clone()).collect();
                        let has: Vec<String> = f
                            .pointing
                            .iter()
                            .map(|p| format!("{} has a key pointing at it", p.label))
                            .collect();
                        let needed = !f.can.optional_foreign_keys || f.enforced;
                        warns.push(match d {
                        Dialect::Mysql => {
                            format!("{}, and {db} won't drop a table a key points at.", list(&has))
                        }
                        _ if f.enforced => format!(
                            "{}, and with foreign keys on, SQLite won't drop a table rows still point at.",
                            list(&has)
                        ),
                        Dialect::Postgres | Dialect::Sqlite => format!(
                            "{}. Foreign keys are off on this connection, so the key would point at nothing.",
                            list(&has)
                        ),
                    });
                        options.push(Opt {
                            which: Which::DropKeys,
                            label: format!("Drop {} first", list(&keys)),
                            sub: Some(match d {
                                Dialect::Mysql => {
                                    format!(
                                        "{} and {} rows stay.",
                                        list(&names),
                                        if names.len() == 1 { "its" } else { "their" }
                                    )
                                }
                                Dialect::Postgres | Dialect::Sqlite => format!(
                                    "SQLite does this by rebuilding {}, as Structure does; {} rows stay.",
                                    list(&names),
                                    if names.len() == 1 { "its" } else { "their" }
                                ),
                            }),
                            needed,
                            on: c.drop_keys,
                        });
                        ready &= c.drop_keys || !needed;
                        if c.drop_keys {
                            drop_keys = f
                                .pointing
                                .iter()
                                .flat_map(|p| p.keys.iter().map(|k| (p.table.clone(), k.clone())))
                                .collect();
                        }
                    }
                    if !f.views.is_empty() {
                        let names: Vec<String> = f.views.iter().map(|(_, v)| v.clone()).collect();
                        let (uses, them, it) = if names.len() == 1 {
                            (format!("The view {} uses {label}.", names[0]), "it", "it fails")
                        } else {
                            (format!("The views {} use {label}.", list(&names)), "them", "they fail")
                        };
                        paras.push(format!("{uses} {db} leaves {them}, and {it} until changed or deleted."));
                        options.push(Opt {
                            which: Which::DropViews,
                            label: if names.len() == 1 {
                                format!("Delete the view {} too", names[0])
                            } else {
                                format!("Delete the views {} too", list(&names))
                            },
                            sub: None,
                            needed: false,
                            on: c.drop_views,
                        });
                        if c.drop_views {
                            drop_views = f.views.iter().map(|(v, _)| v.clone()).collect();
                        }
                    }
                }
            }
            if f.changes > 0 {
                paras.push(format!("Its {} thrown away.", staged_are(f.changes, "change")));
            }
            for (child, key) in &drop_keys {
                sql.push(match d {
                    Dialect::Mysql => {
                        format!("ALTER TABLE {} DROP FOREIGN KEY {}", d.qualified(child), d.quote(key))
                    }
                    Dialect::Postgres | Dialect::Sqlite => {
                        format!("-- {} is rebuilt without its key to {label}", child.name)
                    }
                });
            }
            let foot = if f.can.roll_back_schema_changes {
                rolled.clone()
            } else {
                format!("{db} commits each statement as it runs: none of it can be rolled back.")
            };
            let action = TableAction::Delete { cascade, views: drop_views, keys: drop_keys };
            (format!("Delete {label}?"), action, foot, "Stage delete")
        }
    };
    sql.extend(action.statements(d, &f.table));
    Content {
        title,
        paras,
        warns,
        options,
        sql,
        action,
        ready,
        bad_name,
        rolled_back: f.can.roll_back_schema_changes,
        foot,
        ok,
    }
}

fn staged_are(n: usize, what: &str) -> String {
    staged(n, what) + if n == 1 { " is" } else { " are" }
}

impl Workspace {
    /// What the dialog needs to know about `info`'s table, read as needed;
    /// `None` while something is still being read.
    fn table_facts(&mut self, info: &TableInfo, ctx: &egui::Context) -> Option<Facts> {
        let d = self.session.dialect();
        let Loadable::Ready(list) = &self.tables else { return None };
        let list = list.clone();
        let structure = self.wanted(&info.table, ctx)?;
        let find = |t: &TableRef| list.iter().find(|i| &i.table == t).cloned();

        // Who points at it, then at them, read as far as it goes.
        let mut pointing = Vec::new();
        let mut closure: Vec<Pointer> = Vec::new();
        let mut chain = Vec::new();
        let mut seen: HashSet<TableRef> = HashSet::from([info.table.clone()]);
        let mut queue = vec![(info.table.clone(), structure.clone(), info.label.clone())];
        let mut waiting = false;
        while !queue.is_empty() {
            let (parent, s, parent_label) = queue.remove(0);
            for r in &s.referenced_by {
                if !seen.insert(r.table.clone()) {
                    continue;
                }
                let Some(child) = self.wanted(&r.table, ctx) else {
                    waiting = true;
                    continue;
                };
                let keys: Vec<String> = child
                    .foreign_keys
                    .iter()
                    .filter(|k| {
                        k.target.name == parent.name
                            && (k.target.schema == parent.schema
                                || k.target.schema.is_none()
                                || parent.schema.is_none())
                    })
                    .map(key_id)
                    .collect();
                let label = find(&r.table).map_or_else(|| r.label.clone(), |i| i.label);
                let pointer = Pointer {
                    table: r.table.clone(),
                    label: label.clone(),
                    rows: self.rows_of(&r.table, &list, ctx),
                    edits: self.changes.edits_in(&r.table),
                    keys,
                };
                if parent == info.table {
                    pointing.push(pointer.clone());
                }
                chain.push((label.clone(), parent_label.clone()));
                closure.push(pointer);
                queue.push((r.table.clone(), child, label));
            }
        }
        if waiting {
            return None;
        }

        let views = structure
            .views
            .iter()
            .filter_map(|v| {
                list.iter()
                    .find(|i| i.table.is_view && i.label == v.label)
                    .map(|i| (i.table.clone(), i.label.clone()))
            })
            .collect();
        // PostgreSQL's names made from the table's: they stay as they are after a rename.
        let kept = match d {
            Dialect::Postgres => {
                let prefix = format!("{}_", info.table.name);
                structure
                    .indexes
                    .iter()
                    .map(|i| i.name.clone())
                    .chain(structure.columns.iter().filter_map(|c| {
                        let default = c.default.as_deref()?;
                        let name = default.strip_prefix("nextval('")?.split('\'').next()?;
                        Some(name.rsplit('.').next().unwrap_or(name).trim_matches('"').to_owned())
                    }))
                    .filter(|n| n.starts_with(&prefix))
                    .collect()
            }
            Dialect::Mysql | Dialect::Sqlite => Vec::new(),
        };
        let taken = list
            .iter()
            .filter(|i| i.table != info.table && i.table.schema == info.table.schema)
            .map(|i| i.table.name.clone())
            .collect();
        Some(Facts {
            dialect: d,
            server: self.session.server(),
            can: self.session.can(),
            table: info.table.clone(),
            label: info.label.clone(),
            rows: self.rows_of(&info.table, &list, ctx),
            edits: self.changes.edits_in(&info.table),
            changes: self.changes.count_in(&info.table),
            pointing,
            closure,
            chain,
            views,
            enforced: structure.foreign_keys_enforced.unwrap_or(true),
            autoincrement: structure
                .create_sql
                .as_deref()
                .is_some_and(|sql| sql.to_ascii_uppercase().contains("AUTOINCREMENT")),
            kept,
            taken,
        })
    }

    /// A table's structure, asked for if it hasn't been.
    pub(super) fn wanted(
        &mut self,
        table: &TableRef,
        ctx: &egui::Context,
    ) -> Option<std::sync::Arc<crate::db::structure::Structure>> {
        match self.others.get(table) {
            Some(found) => found.clone(),
            None => {
                self.load_other(table, ctx);
                None
            }
        }
    }

    /// How many rows a table has: the list's estimate, or on SQLite a count,
    /// read-only, started the first time it's asked for.
    fn rows_of(&mut self, table: &TableRef, list: &[TableInfo], ctx: &egui::Context) -> Rows {
        match self.session.dialect() {
            Dialect::Postgres | Dialect::Mysql => {
                return list
                    .iter()
                    .find(|i| &i.table == table)
                    .and_then(|i| i.estimated_rows)
                    .map_or(Rows::Unknown, Rows::About);
            }
            // No estimate to give, so it's counted.
            Dialect::Sqlite => {}
        }
        if let Some(rows) = self.counts.get(table) {
            return *rows;
        }
        self.counts.insert(table.clone(), Rows::Counting);
        let (session, tx, ctx, viewport) =
            (self.session.clone(), self.tx.clone(), ctx.clone(), self.viewport);
        let table = table.clone();
        self.runtime.spawn(async move {
            let query = format!("SELECT count(*) FROM {}", Dialect::Sqlite.qualified(&table));
            let result = crate::db::check::count(&session, &query).await;
            let _ = tx.send(super::Msg::Counted { table, result });
            ctx.request_repaint_of(viewport);
        });
        Rows::Counting
    }

    pub(super) fn open_table_dialog(&mut self, pick: Pick, info: TableInfo) {
        self.table_dialog = Some(TableDialog::new(pick, info));
    }

    /// The dialog, while one is open: Enter or the main button stages, Esc or
    /// Cancel closes it.
    pub(super) fn table_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(info) = self.table_dialog.as_ref().map(|d| d.info.clone()) else { return };
        let facts = self.table_facts(&info, ctx);
        let prod = self.environment == Environment::Prod;
        // Delete, Truncate and Rename change the database at commit: on
        // Staging and Prod the connection's tag follows the title.
        let environment = Some(self.environment).filter(|e| e.is_guarded());
        let commit_key = widgets::shortcut_label(ctx, &COMMIT);
        let dialect = self.session.dialect();
        let font = crate::fonts::look(ctx).editor.clone();
        let Some(dialog) = self.table_dialog.as_mut() else { return };
        let content = facts.as_ref().map(|f| compose(f, dialog.pick, &dialog.choices, &dialog.name));
        let ask_name = prod && dialog.pick != Pick::Rename;
        let typed_ok = !ask_name || dialog.typed.trim() == info.table.name;
        let frame = Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.border_strong))
            .corner_radius(10)
            .inner_margin(Margin::same(20));
        let mut answer = None;
        let modal = Modal::new(Id::unique(("ws-table-action", self.viewport))).frame(frame).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            let title = content.as_ref().map_or_else(|| info.label.clone(), |c| c.title.clone());
            widgets::dialog_title(ui, p, &title, environment);
            if dialog.pick == Pick::Rename {
                let label = widgets::field_label(ui, p, "New name");
                let invalid = content.as_ref().is_some_and(|c| c.bad_name.is_some());
                let response = widgets::input(
                    ui,
                    p,
                    &mut dialog.name,
                    InputOpts { mono: false, invalid, labelled_by: Some(label.id), ..Default::default() },
                );
                if !dialog.focused {
                    response.request_focus();
                    dialog.focused = true;
                }
                if let Some(bad) = content.as_ref().and_then(|c| c.bad_name.as_ref()) {
                    ui.label(RichText::new(bad).font(sans(11.5)).color(p.err));
                }
            }
            let Some(content) = &content else {
                match &dialog.failed {
                    Some(why) => widgets::banner(ui, (p.err, p.err_tint), why, None),
                    None => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(12.0).color(p.accent));
                            ui.label(
                                RichText::new("Reading what depends on it…").font(sans(12.5)).color(p.muted),
                            );
                        });
                    }
                }
                ui.add_space(8.0);
                widgets::button_row(ui, |ui| {
                    if widgets::button(ui, p, Kind::Outline, "Cancel", true).clicked() {
                        answer = Some(false);
                    }
                });
                return;
            };
            for para in &content.paras {
                ui.add(egui::Label::new(RichText::new(para).font(sans(13.0)).color(p.muted)).wrap());
            }
            for warn in &content.warns {
                widgets::banner(ui, p.env(Environment::Staging), warn, None);
            }
            for opt in &content.options {
                let mut on = opt.on;
                widgets::option_box(ui, p, &mut on, &opt.label, opt.needed, opt.sub.as_deref());
                if on != opt.on {
                    let c = &mut dialog.choices;
                    match opt.which {
                        Which::Also => c.also = on,
                        Which::Restart => c.restart = on,
                        Which::Cascade => c.cascade = on,
                        Which::DropKeys => c.drop_keys = on,
                        Which::DropViews => c.drop_views = on,
                    }
                }
            }
            widgets::caps(ui, p, "Will run");
            Frame::new()
                .fill(p.panel)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(7)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let text = content
                        .sql
                        .iter()
                        .map(|s| if s.starts_with("--") { s.clone() } else { format!("{s};") });
                    let mut job =
                        crate::editor::highlight(&text.collect::<Vec<_>>().join("\n"), p, dialect, &font);
                    job.wrap.max_width = ui.available_width();
                    ui.add(egui::Label::new(job).selectable(true));
                });
            let (mark, color) = if content.rolled_back { ("↺", p.ok) } else { ("!", p.err) };
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(mark).font(semibold(12.0)).color(color));
                ui.add(egui::Label::new(RichText::new(&content.foot).font(sans(12.0)).color(p.muted)).wrap());
            });
            if ask_name {
                let label = widgets::field_label(ui, p, &format!("Type {} to confirm", info.table.name));
                widgets::input(
                    ui,
                    p,
                    &mut dialog.typed,
                    InputOpts { mono: true, labelled_by: Some(label.id), ..Default::default() },
                );
            }
            ui.add_space(4.0);
            let ready = content.ready && typed_ok;
            widgets::button_row(ui, |ui| {
                if widgets::button(ui, p, Kind::Primary, content.ok, ready).clicked() {
                    answer = Some(true);
                }
                if widgets::button(ui, p, Kind::Outline, "Cancel", true).clicked() {
                    answer = Some(false);
                }
                // Beside the button, read as it's clicked: it only stages.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let note = format!("Runs when you commit ({commit_key})");
                    ui.label(RichText::new(note).font(sans(12.0)).color(p.muted));
                });
            });
            if ready && ui.input(|i| i.key_pressed(Key::Enter)) {
                answer = Some(true);
            }
        });
        if answer.is_none() && modal.should_close() {
            answer = Some(false);
        }
        match answer {
            Some(true) => {
                if let Some(content) = content {
                    self.table_dialog = None;
                    self.stage_table_action(&info, content.action);
                }
            }
            Some(false) => self.table_dialog = None,
            None => {}
        }
    }

    /// Stages a rename, truncate or delete; with a delete, the keys pointing at
    /// the table are dropped first, as their tables' own schema changes.
    fn stage_table_action(&mut self, info: &TableInfo, action: TableAction) {
        let before = self.changes.clone();
        if let TableAction::Delete { keys, .. } = &action {
            let Loadable::Ready(list) = &self.tables else { return };
            for (child, key) in keys {
                let child_info = list.iter().find(|i| &i.table == child).cloned();
                let structure = self.others.get(child).cloned().flatten();
                if let (Some(child_info), Some(structure)) = (child_info, structure) {
                    self.changes.edit_alter(&child_info, &structure, true, |a| {
                        a.dropped_keys.insert(key.clone());
                    });
                }
            }
        }
        let verb = action.verb();
        self.changes.stage_action(info, action);
        self.history.record(before, &self.changes, &info.table);
        self.notify(format!("Staged: {verb} {}. Commit to run it.", info.label));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(schema: Option<&str>, name: &str) -> TableRef {
        TableRef { schema: schema.map(String::from), name: name.into(), is_view: false }
    }

    /// Only MySQL and MariaDB commit a rename, truncate or delete as it runs;
    /// elsewhere it's part of the commit's transaction.
    #[test]
    fn only_mysql_can_t_roll_back_a_table_action() {
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            for pick in [Pick::Rename, Pick::Truncate, Pick::Delete] {
                let c = compose(&customers(d), pick, &Choices::default(), "clients");
                assert_eq!(c.rolled_back, d != Dialect::Mysql, "{d:?} {pick:?}");
                if d == Dialect::Mysql {
                    assert!(c.foot.starts_with("MySQL commits"), "{d:?} {pick:?}: {}", c.foot);
                    assert!(c.foot.ends_with("rolled back."), "{d:?} {pick:?}: {}", c.foot);
                } else {
                    assert_eq!(
                        c.foot,
                        "Part of the commit's transaction: if anything in it fails, nothing changes."
                    );
                }
            }
        }
    }

    /// customers, with documents pointing at it and the view scale_customers reading it.
    fn customers(d: Dialect) -> Facts {
        let schema = match d {
            Dialect::Postgres => Some("public"),
            Dialect::Mysql => Some("shop"),
            Dialect::Sqlite => None,
        };
        let rows = |n| if d == Dialect::Sqlite { Rows::Exactly(n) } else { Rows::About(n) };
        let documents = Pointer {
            table: table(schema, "documents"),
            label: "documents".into(),
            rows: rows(12_400),
            edits: 0,
            keys: vec!["documents_customer_id_fkey".into()],
        };
        Facts {
            dialect: d,
            can: Can::of(d),
            server: match d {
                Dialect::Postgres => "PostgreSQL",
                Dialect::Mysql => "MySQL",
                Dialect::Sqlite => "SQLite",
            },
            table: table(schema, "customers"),
            label: "customers".into(),
            rows: rows(500_000),
            edits: 2,
            changes: 2,
            pointing: vec![documents.clone()],
            closure: vec![documents],
            chain: vec![("documents".into(), "customers".into())],
            views: vec![(
                TableRef { is_view: true, ..table(schema, "scale_customers") },
                "scale_customers".into(),
            )],
            enforced: true,
            autoincrement: true,
            kept: if d == Dialect::Postgres { vec!["customers_pkey".into()] } else { Vec::new() },
            taken: vec!["documents".into(), "plans".into(), "scale_customers".into()],
        }
    }

    #[test]
    fn a_rename_says_what_follows_and_refuses_a_taken_name() {
        let pg = compose(&customers(Dialect::Postgres), Pick::Rename, &Choices::default(), "clients");
        assert!(pg.ready);
        assert_eq!(
            pg.paras[0],
            "Its indexes, triggers and keys go with it, and so do documents' key to it and the view scale_customers."
        );
        assert_eq!(pg.sql, [r#"ALTER TABLE "public"."customers" RENAME TO "clients""#]);

        let my = compose(&customers(Dialect::Mysql), Pick::Rename, &Choices::default(), "clients");
        assert!(my.warns[0].contains("MySQL doesn't rewrite views"), "{:?}", my.warns);
        assert!(!my.rolled_back);

        let taken = compose(&customers(Dialect::Sqlite), Pick::Rename, &Choices::default(), "Plans");
        assert!(!taken.ready);
        assert_eq!(taken.bad_name.as_deref(), Some("Plans is taken."));
        let same = compose(&customers(Dialect::Sqlite), Pick::Rename, &Choices::default(), "customers");
        assert!(!same.ready, "the same name isn't a rename");
    }

    #[test]
    fn a_truncate_waits_for_the_tables_pointing_at_it() {
        for d in [Dialect::Postgres, Dialect::Mysql, Dialect::Sqlite] {
            let facts = customers(d);
            let blocked = compose(&facts, Pick::Truncate, &Choices::default(), "");
            assert!(!blocked.ready, "{d:?}: documents points at it");
            assert!(
                blocked.warns[0].starts_with("documents has a key pointing at customers"),
                "{:?}",
                blocked.warns
            );
            let ticked = compose(&facts, Pick::Truncate, &Choices { also: true, ..Default::default() }, "");
            assert!(ticked.ready, "{d:?}");
            let TableAction::Truncate { also, .. } = &ticked.action else { panic!() };
            assert_eq!(also, &[facts.closure[0].table.clone()]);
        }
        let my = compose(
            &customers(Dialect::Mysql),
            Pick::Truncate,
            &Choices { also: true, ..Default::default() },
            "",
        );
        assert_eq!(my.sql.first().map(String::as_str), Some("SET FOREIGN_KEY_CHECKS = 0"));
        assert!(my.paras.iter().any(|p| p.starts_with("AUTO_INCREMENT starts again")));

        let mut off = customers(Dialect::Sqlite);
        off.enforced = false;
        assert!(
            compose(&off, Pick::Truncate, &Choices::default(), "").ready,
            "SQLite with keys off lets it go"
        );
    }

    #[test]
    fn a_delete_cascades_on_postgres_and_drops_keys_first_elsewhere() {
        let pg = compose(&customers(Dialect::Postgres), Pick::Delete, &Choices::default(), "");
        assert!(!pg.ready);
        assert_eq!(
            pg.warns[0],
            "documents has a key pointing at it and the view scale_customers uses it, so PostgreSQL won't delete \
             customers on its own."
        );
        let pg = compose(
            &customers(Dialect::Postgres),
            Pick::Delete,
            &Choices { cascade: true, ..Default::default() },
            "",
        );
        assert!(pg.ready);
        assert_eq!(pg.sql, [r#"DROP TABLE "public"."customers" CASCADE"#]);

        let ticked = Choices { drop_keys: true, drop_views: true, ..Default::default() };
        let my = compose(&customers(Dialect::Mysql), Pick::Delete, &ticked, "");
        assert!(my.ready);
        assert_eq!(
            my.sql,
            [
                "ALTER TABLE `shop`.`documents` DROP FOREIGN KEY `documents_customer_id_fkey`",
                "DROP VIEW `shop`.`scale_customers`",
                "DROP TABLE `shop`.`customers`",
            ]
        );
        let sq = compose(
            &customers(Dialect::Sqlite),
            Pick::Delete,
            &Choices { drop_keys: true, ..Default::default() },
            "",
        );
        assert!(sq.ready, "the view is left, which SQLite allows");
        assert_eq!(sq.sql[0], "-- documents is rebuilt without its key to customers");
        assert!(sq.paras.iter().any(|p| p == "Its 2 staged changes are thrown away."), "{:?}", sq.paras);
    }
}
