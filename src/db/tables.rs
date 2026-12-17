//! Changes to a whole table, from the tables list's right-click menu
//! (proposal 15, WS-11): rename it, empty it or delete it, written as each
//! database needs. They're staged with the others, and Commit runs them last.

use super::browse::{Dialect, TableRef};
use super::write::literal;

/// A change to a whole table.
#[derive(Clone, Debug, PartialEq)]
pub enum TableAction {
    Rename {
        to: String,
    },
    /// Every row goes. `also`: the tables with a key pointing at this one,
    /// directly or through each other, emptied with it, nearest first.
    Truncate {
        also: Vec<TableRef>,
        /// Numbering starts again: PostgreSQL's identities and sequences,
        /// SQLite's AUTOINCREMENT. MySQL's always does.
        restart: bool,
    },
    Delete {
        /// PostgreSQL: the keys and views that depend on it go too.
        cascade: bool,
        /// MySQL and SQLite: views that read it, deleted first.
        views: Vec<TableRef>,
        /// MySQL and SQLite: other tables' keys pointing at it, by key id,
        /// dropped first as those tables' own schema changes.
        keys: Vec<(TableRef, String)>,
    },
}

impl TableAction {
    /// What the tables list and the preview call it.
    pub fn verb(&self) -> &'static str {
        match self {
            TableAction::Rename { .. } => "rename",
            TableAction::Truncate { .. } => "truncate",
            TableAction::Delete { .. } => "delete",
        }
    }

    /// The statements that make it, without semicolons, in the order they run.
    pub fn statements(&self, d: Dialect, table: &TableRef) -> Vec<String> {
        let t = d.qualified(table);
        match self {
            TableAction::Rename { to } => match d {
                Dialect::Mysql => {
                    let renamed = TableRef { name: to.clone(), ..table.clone() };
                    vec![format!("RENAME TABLE {t} TO {}", d.qualified(&renamed))]
                }
                Dialect::Postgres | Dialect::Sqlite => {
                    vec![format!("ALTER TABLE {t} RENAME TO {}", d.quote(to))]
                }
            },
            TableAction::Truncate { also, restart } => {
                // The tables pointing at it first, farthest first.
                let all: Vec<&TableRef> = also.iter().rev().chain([table]).collect();
                match d {
                    Dialect::Postgres => {
                        let list: Vec<String> = all.iter().map(|x| d.qualified(x)).collect();
                        let restart = if *restart { " RESTART IDENTITY" } else { "" };
                        vec![format!("TRUNCATE TABLE {}{restart}", list.join(", "))]
                    }
                    Dialect::Mysql => {
                        // MySQL won't truncate a table a key points at, even
                        // from an empty table, unless key checks are off.
                        let truncates = all.iter().map(|x| format!("TRUNCATE TABLE {}", d.qualified(x)));
                        if also.is_empty() {
                            truncates.collect()
                        } else {
                            ["SET FOREIGN_KEY_CHECKS = 0".to_owned()]
                                .into_iter()
                                .chain(truncates)
                                .chain(["SET FOREIGN_KEY_CHECKS = 1".to_owned()])
                                .collect()
                        }
                    }
                    Dialect::Sqlite => {
                        let mut out = Vec::new();
                        if !also.is_empty() {
                            // Keys are checked at COMMIT, so the order the tables empty in doesn't matter.
                            out.push("PRAGMA defer_foreign_keys = ON".to_owned());
                        }
                        out.extend(all.iter().map(|x| format!("DELETE FROM {}", d.qualified(x))));
                        if *restart {
                            let names: Vec<String> =
                                all.iter().map(|x| literal(d, Some(&x.name), false)).collect();
                            out.push(format!(
                                "DELETE FROM \"sqlite_sequence\" WHERE \"name\" IN ({})",
                                names.join(", ")
                            ));
                        }
                        out
                    }
                }
            }
            TableAction::Delete { cascade, views, .. } => match d {
                Dialect::Postgres => {
                    vec![format!("DROP TABLE {t}{}", if *cascade { " CASCADE" } else { "" })]
                }
                Dialect::Mysql | Dialect::Sqlite => views
                    .iter()
                    .map(|v| format!("DROP VIEW {}", d.qualified(v)))
                    .chain([format!("DROP TABLE {t}")])
                    .collect(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(schema: Option<&str>, name: &str) -> TableRef {
        TableRef { schema: schema.map(String::from), name: name.into(), is_view: false }
    }

    #[test]
    fn a_rename_is_written_as_each_database_has_it() {
        let rename = TableAction::Rename { to: "clients".into() };
        assert_eq!(
            rename.statements(Dialect::Postgres, &table(Some("public"), "customers")),
            [r#"ALTER TABLE "public"."customers" RENAME TO "clients""#]
        );
        assert_eq!(
            rename.statements(Dialect::Mysql, &table(Some("shop"), "customers")),
            ["RENAME TABLE `shop`.`customers` TO `shop`.`clients`"]
        );
        assert_eq!(
            rename.statements(Dialect::Sqlite, &table(None, "customers")),
            [r#"ALTER TABLE "customers" RENAME TO "clients""#]
        );
    }

    #[test]
    fn a_truncate_empties_the_tables_pointing_at_it_first() {
        let pg = TableAction::Truncate {
            also: vec![table(Some("public"), "customers"), table(Some("public"), "documents")],
            restart: true,
        };
        assert_eq!(
            pg.statements(Dialect::Postgres, &table(Some("public"), "plans")),
            [
                r#"TRUNCATE TABLE "public"."documents", "public"."customers", "public"."plans" RESTART IDENTITY"#
            ]
        );

        let my = TableAction::Truncate { also: vec![table(Some("shop"), "documents")], restart: false };
        assert_eq!(
            my.statements(Dialect::Mysql, &table(Some("shop"), "customers")),
            [
                "SET FOREIGN_KEY_CHECKS = 0",
                "TRUNCATE TABLE `shop`.`documents`",
                "TRUNCATE TABLE `shop`.`customers`",
                "SET FOREIGN_KEY_CHECKS = 1",
            ]
        );
        let alone = TableAction::Truncate { also: Vec::new(), restart: false };
        assert_eq!(
            alone.statements(Dialect::Mysql, &table(Some("shop"), "documents")),
            ["TRUNCATE TABLE `shop`.`documents`"],
            "key checks stay on when nothing points at it"
        );

        let sq = TableAction::Truncate { also: vec![table(None, "customers")], restart: true };
        assert_eq!(
            sq.statements(Dialect::Sqlite, &table(None, "plans")),
            [
                "PRAGMA defer_foreign_keys = ON",
                r#"DELETE FROM "customers""#,
                r#"DELETE FROM "plans""#,
                r#"DELETE FROM "sqlite_sequence" WHERE "name" IN ('customers', 'plans')"#,
            ]
        );
    }

    #[test]
    fn a_delete_cascades_on_postgres_and_drops_views_first_elsewhere() {
        let pg = TableAction::Delete { cascade: true, views: Vec::new(), keys: Vec::new() };
        assert_eq!(
            pg.statements(Dialect::Postgres, &table(Some("public"), "customers")),
            [r#"DROP TABLE "public"."customers" CASCADE"#]
        );
        let alone = TableAction::Delete { cascade: false, views: Vec::new(), keys: Vec::new() };
        assert_eq!(
            alone.statements(Dialect::Postgres, &table(Some("public"), "documents")),
            [r#"DROP TABLE "public"."documents""#]
        );

        // The keys pointing at it are dropped as their own tables' changes, not here.
        let documents_key = (table(Some("shop"), "documents"), "documents_ibfk_1".to_owned());
        let my = TableAction::Delete {
            cascade: false,
            views: vec![TableRef { is_view: true, ..table(Some("shop"), "scale_customers") }],
            keys: vec![documents_key],
        };
        assert_eq!(
            my.statements(Dialect::Mysql, &table(Some("shop"), "customers")),
            ["DROP VIEW `shop`.`scale_customers`", "DROP TABLE `shop`.`customers`"]
        );
        let sq = TableAction::Delete { cascade: false, views: Vec::new(), keys: Vec::new() };
        assert_eq!(sq.statements(Dialect::Sqlite, &table(None, "documents")), [r#"DROP TABLE "documents""#]);
    }
}
