//! What a connection's database can do. What OttoSQL offers, hides or warns
//! of follows these answers, not which database it is, so a new database is
//! described once, in [`Can::of`], where it has to answer every question.
//!
//! How each database writes its SQL is [`Dialect`]'s. The rules only one
//! database has, and how a feature goes about its work on each, stay with the
//! feature, in matches that name every database.

use super::dialect::Dialect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Can {
    /// Schema changes, and renaming, emptying or deleting a table, run in the
    /// commit's transaction and roll back with it. MySQL and MariaDB commit
    /// each as it runs.
    pub roll_back_schema_changes: bool,
    /// Columns can be put in another order. PostgreSQL keeps the order they
    /// were made in.
    pub move_columns: bool,
    /// A column has a comment of its own. SQLite's is the "--" after it in
    /// its CREATE TABLE, which stays as written.
    pub column_comments: bool,
    /// An index can cover only the rows a condition picks. MySQL has none.
    pub index_conditions: bool,
    /// A column takes only values of its type, and text only up to its
    /// length. SQLite keeps any value in any column.
    pub typed_columns: bool,
    /// Foreign keys are checked only while the connection turns them on, as
    /// SQLite's foreign_keys does.
    pub optional_foreign_keys: bool,
    /// A table's lone INTEGER PRIMARY KEY is its rowid, which the database
    /// fills in itself (SQLite).
    pub rowid_keys: bool,
}

impl Can {
    /// What each database can do.
    pub fn of(dialect: Dialect) -> Can {
        match dialect {
            Dialect::Postgres => Can {
                roll_back_schema_changes: true,
                move_columns: false,
                column_comments: true,
                index_conditions: true,
                typed_columns: true,
                optional_foreign_keys: false,
                rowid_keys: false,
            },
            Dialect::Mysql => Can {
                roll_back_schema_changes: false,
                move_columns: true,
                column_comments: true,
                index_conditions: false,
                typed_columns: true,
                optional_foreign_keys: false,
                rowid_keys: false,
            },
            Dialect::Sqlite => Can {
                roll_back_schema_changes: true,
                move_columns: true,
                column_comments: false,
                index_conditions: true,
                typed_columns: false,
                optional_foreign_keys: true,
                rowid_keys: true,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_database_answers_what_it_can_do() {
        let answers = |d: Dialect| {
            let c = Can::of(d);
            [
                c.roll_back_schema_changes,
                c.move_columns,
                c.column_comments,
                c.index_conditions,
                c.typed_columns,
                c.optional_foreign_keys,
                c.rowid_keys,
            ]
        };
        assert_eq!(answers(Dialect::Postgres), [true, false, true, true, true, false, false]);
        assert_eq!(answers(Dialect::Mysql), [false, true, true, false, true, false, false]);
        assert_eq!(answers(Dialect::Sqlite), [true, true, false, true, false, true, true]);
    }
}
