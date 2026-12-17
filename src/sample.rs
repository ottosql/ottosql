//! A sample SQLite database for trying the client and for tests: a
//! `customers` table of any size, plus `plans`, `documents` (long, multi-line
//! values) and a view, to exercise the grid's edge cases.

use std::path::Path;

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{AssertSqlSafe, Connection as _};

/// Creates (or replaces) the sample database at `path`.
pub async fn create_sqlite(path: &Path, customers: u64) -> Result<(), sqlx::Error> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    let opts = SqliteConnectOptions::new().filename(path).create_if_missing(true);
    let mut conn = SqliteConnection::connect_with(&opts).await?;
    sqlx::query(
        "CREATE TABLE plans (
            id INTEGER PRIMARY KEY, name TEXT NOT NULL, monthly_price NUMERIC NOT NULL, seats INTEGER);
         INSERT INTO plans VALUES (1, 'starter', 49, 3), (2, 'growth', 149, 10), (3, 'scale', 499, NULL);
         CREATE TABLE customers (
            id INTEGER PRIMARY KEY,
            email TEXT NOT NULL,
            name TEXT NOT NULL,
            plan TEXT NOT NULL,
            country TEXT,
            signed_up DATE NOT NULL,
            mrr NUMERIC NOT NULL,
            tags JSON,
            notes TEXT);
         CREATE TABLE documents (id INTEGER PRIMARY KEY, title TEXT NOT NULL, body TEXT NOT NULL);
         CREATE VIEW scale_customers AS SELECT id, email, mrr FROM customers WHERE plan = 'scale';",
    )
    .execute(&mut conn)
    .await?;

    // Deterministic but varied rows, generated inside SQLite in one statement.
    let fill = format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {customers})
         INSERT INTO customers
         SELECT i,
            lower(f.name) || '.' || lower(l.name) || i || '@' ||
                CASE i % 4 WHEN 0 THEN 'example.com' WHEN 1 THEN 'mail.dev' WHEN 2 THEN 'corp.io' ELSE 'post.org' END,
            f.name || ' ' || l.name,
            CASE WHEN i % 10 < 6 THEN 'starter' WHEN i % 10 < 9 THEN 'growth' ELSE 'scale' END,
            CASE i % 7 WHEN 0 THEN 'IN' WHEN 1 THEN 'US' WHEN 2 THEN 'DE' WHEN 3 THEN 'BR'
                       WHEN 4 THEN 'JP' WHEN 5 THEN NULL ELSE 'GB' END,
            date('2019-01-01', '+' || (i * 37 % 2400) || ' days'),
            round((i * 7919 % 60000) / 100.0, 2),
            CASE i % 5 WHEN 0 THEN '[\"beta\"]' WHEN 1 THEN '[\"vip\", \"annual\"]' WHEN 2 THEN '[]' ELSE NULL END,
            CASE WHEN i % 17 = 0 THEN 'Asked for an invoice in ' || (2019 + i % 6) ELSE NULL END
         FROM n
         JOIN (SELECT 0 k, 'Ada' name UNION ALL SELECT 1, 'Grace' UNION ALL SELECT 2, 'Alan'
               UNION ALL SELECT 3, 'Katherine' UNION ALL SELECT 4, 'Linus' UNION ALL SELECT 5, 'Barbara'
               UNION ALL SELECT 6, 'Edsger' UNION ALL SELECT 7, 'Radia') f ON f.k = i % 8
         JOIN (SELECT 0 k, 'Lovelace' name UNION ALL SELECT 1, 'Hopper' UNION ALL SELECT 2, 'Turing'
               UNION ALL SELECT 3, 'Johnson' UNION ALL SELECT 4, 'Torvalds' UNION ALL SELECT 5, 'Liskov'
               UNION ALL SELECT 6, 'Dijkstra' UNION ALL SELECT 7, 'Perlman' UNION ALL SELECT 8, 'Knuth') l
           ON l.k = (i / 8) % 9"
    );
    sqlx::query(AssertSqlSafe(fill)).execute(&mut conn).await?;

    sqlx::query(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50)
         INSERT INTO documents
         SELECT i, 'Release notes ' || i,
                'Line one of document ' || i || char(10) ||
                replace(hex(zeroblob(400 + i * 40)), '00', 'lorem ')
         FROM n",
    )
    .execute(&mut conn)
    .await?;
    conn.close().await
}
