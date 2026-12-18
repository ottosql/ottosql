//! Sample SQLite databases. The tests' one: a `customers` table of any size,
//! plus `plans`, `documents` (long, multi-line values) and a view, to exercise
//! the grid's edge cases. And a small shop, made on the first launch for
//! trying OttoSQL with nothing installed (design/sample-database.html, A).

use std::path::{Path, PathBuf};

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{AssertSqlSafe, Connection as _};

use crate::library::Library;
use crate::model::{Draft, Driver, Environment};

/// The shop's file: beside the library, in OttoSQL's own folder.
pub fn shop_path(library: &Library) -> PathBuf {
    library.path().with_file_name("sample.sqlite3")
}

/// Why the first launch's sample isn't there, for Connections to say over
/// its form: what happened, and the reason in its own words.
#[derive(Clone, Debug, PartialEq)]
pub struct ShopFailure {
    pub heading: &'static str,
    pub reason: String,
}

impl ShopFailure {
    fn made(reason: impl ToString) -> Self {
        Self { heading: "The sample database couldn't be made", reason: reason.to_string() }
    }
}

/// SQLite's own words, without the database library's around them.
fn reason_of(e: &sqlx::Error) -> String {
    match e {
        sqlx::Error::Database(db) => format!("SQLite: {}", db.message()),
        other => other.to_string(),
    }
}

/// The first launch, with no library yet: the shop, made beside it and saved
/// as its one connection, "sample", which Connections then opens on. A file
/// already there is used as it is.
pub fn add_shop(library: &mut Library) -> Result<(), ShopFailure> {
    let path = shop_path(library);
    if !path.exists() {
        // On a new computer the folder isn't there until the library's saved.
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(ShopFailure::made)?;
        }
        let runtime =
            tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(ShopFailure::made)?;
        runtime.block_on(create_shop(&path)).map_err(|e| {
            // Half a file would be opened next time as if it were whole.
            let _ = std::fs::remove_file(&path);
            ShopFailure::made(reason_of(&e))
        })?;
    }
    let mut draft = Draft::new();
    draft.set_driver(Driver::Sqlite);
    draft.name = "sample".into();
    draft.path = path.display().to_string();
    draft.environment = Environment::Local;
    let config = draft.to_config(false).map_err(|e| ShopFailure::made(e.message))?;
    library.upsert(config);
    library
        .save()
        .map_err(|e| ShopFailure { heading: "The sample database couldn't be saved", reason: e.to_string() })
}

/// The shop: customers, products, their orders and the orders' lines, joined
/// by foreign keys, with a view, indexes, checks and a trigger; about 2,300
/// rows, generated inside SQLite, the same every time.
pub async fn create_shop(path: &Path) -> Result<(), sqlx::Error> {
    let opts = SqliteConnectOptions::new().filename(path).create_if_missing(true).foreign_keys(true);
    let mut conn = SqliteConnection::connect_with(&opts).await?;
    sqlx::raw_sql(SHOP).execute(&mut conn).await?;
    conn.close().await
}

const SHOP: &str = "
BEGIN;
CREATE TABLE customers (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    email TEXT NOT NULL UNIQUE,
    country TEXT,
    signed_up DATE NOT NULL
);
CREATE TABLE products (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    category TEXT NOT NULL,
    price NUMERIC NOT NULL CHECK (price >= 0),
    in_stock INTEGER NOT NULL DEFAULT 0 CHECK (in_stock >= 0)
);
CREATE TABLE orders (
    id INTEGER PRIMARY KEY,
    customer_id INTEGER NOT NULL REFERENCES customers (id),
    ordered_at DATETIME NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'paid', 'shipped', 'delivered', 'cancelled'))
);
CREATE INDEX orders_customer_idx ON orders (customer_id);
CREATE TABLE order_items (
    id INTEGER PRIMARY KEY,
    order_id INTEGER NOT NULL REFERENCES orders (id) ON DELETE CASCADE,
    product_id INTEGER NOT NULL REFERENCES products (id),
    quantity INTEGER NOT NULL DEFAULT 1 CHECK (quantity > 0),
    unit_price NUMERIC
);
CREATE INDEX order_items_order_idx ON order_items (order_id);
-- A new line takes its product's price, unless it's given one.
CREATE TRIGGER order_items_price AFTER INSERT ON order_items
WHEN NEW.unit_price IS NULL
BEGIN
    UPDATE order_items SET unit_price = (SELECT price FROM products WHERE id = NEW.product_id)
    WHERE id = NEW.id;
END;
CREATE VIEW order_totals AS
SELECT o.id AS order_id, c.name AS customer, o.ordered_at, o.status,
       round(sum(i.quantity * i.unit_price), 2) AS total
FROM orders o
JOIN customers c ON c.id = o.customer_id
JOIN order_items i ON i.order_id = o.id
GROUP BY o.id;

INSERT INTO products (name, category, price) VALUES
    ('Ethiopia Yirgacheffe 250g', 'Coffee', 14.50), ('Colombia Huila 250g', 'Coffee', 12.90),
    ('Kenya AA 250g', 'Coffee', 15.40), ('Guatemala Antigua 250g', 'Coffee', 13.20),
    ('Sumatra Mandheling 250g', 'Coffee', 13.80), ('House Espresso 1kg', 'Coffee', 32.00),
    ('Decaf Brazil 250g', 'Coffee', 12.40), ('Costa Rica Tarrazu 250g', 'Coffee', 14.90),
    ('Darjeeling First Flush 100g', 'Tea', 11.50), ('Assam Breakfast 250g', 'Tea', 9.80),
    ('Sencha 100g', 'Tea', 10.20), ('Jasmine Pearls 100g', 'Tea', 16.00),
    ('Earl Grey 250g', 'Tea', 9.40), ('Rooibos 250g', 'Tea', 8.60),
    ('Chamomile 100g', 'Tea', 7.90), ('Matcha 30g', 'Tea', 18.50),
    ('Pour-over Dripper', 'Brewing', 24.00), ('Paper Filters x100', 'Brewing', 5.50),
    ('French Press 1L', 'Brewing', 34.00), ('Burr Grinder', 'Brewing', 89.00),
    ('Gooseneck Kettle', 'Brewing', 59.00), ('Moka Pot 6-cup', 'Brewing', 39.00),
    ('Cold Brew Jar', 'Brewing', 29.00), ('Kitchen Scale', 'Brewing', 27.00),
    ('Stoneware Mug', 'Cups', 16.00), ('Glass Cup 300ml', 'Cups', 12.00),
    ('Travel Tumbler', 'Cups', 24.00), ('Espresso Cups x2', 'Cups', 18.00),
    ('Teapot 800ml', 'Cups', 38.00), ('Latte Bowl', 'Cups', 19.00),
    ('Enamel Camp Mug', 'Cups', 14.00), ('Double-wall Glasses x2', 'Cups', 26.00),
    ('Almond Biscotti', 'Snacks', 6.50), ('Dark Chocolate 70%', 'Snacks', 4.80),
    ('Shortbread Tin', 'Snacks', 9.90), ('Stroopwafels x8', 'Snacks', 5.90),
    ('Ginger Cookies', 'Snacks', 5.40), ('Hazelnut Spread', 'Snacks', 7.20),
    ('Oat Cookies', 'Snacks', 4.90), ('Salted Caramels', 'Snacks', 6.80);
UPDATE products SET in_stock = (id * 37) % 120;

WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200),
first(k, name) AS (VALUES (0, 'Maya'), (1, 'Arjun'), (2, 'Sofia'), (3, 'Kenji'), (4, 'Amara'),
    (5, 'Lucas'), (6, 'Priya'), (7, 'Noah'), (8, 'Leila'), (9, 'Mateo'), (10, 'Hana'),
    (11, 'Oliver'), (12, 'Zara'), (13, 'Diego'), (14, 'Ingrid'), (15, 'Kwame'), (16, 'Elena'),
    (17, 'Tomas'), (18, 'Aisha'), (19, 'Felix')),
last(k, name) AS (VALUES (0, 'Okafor'), (1, 'Sharma'), (2, 'Rossi'), (3, 'Tanaka'), (4, 'Silva'),
    (5, 'Novak'), (6, 'Haddad'), (7, 'Larsen'), (8, 'Mendes'), (9, 'Kim'), (10, 'Fischer'),
    (11, 'Moreau'), (12, 'Walsh'), (13, 'Ivanova'), (14, 'Nguyen'), (15, 'Costa'), (16, 'Berg'),
    (17, 'Patel'), (18, 'Garcia'), (19, 'Yilmaz'))
INSERT INTO customers (id, name, email, country, signed_up)
SELECT i,
    f.name || ' ' || l.name,
    lower(f.name) || '.' || lower(l.name) || CASE WHEN i > 20 THEN i ELSE '' END || '@' ||
        CASE i % 5 WHEN 0 THEN 'example.com' WHEN 1 THEN 'mail.dev' WHEN 2 THEN 'post.org'
                   WHEN 3 THEN 'inbox.net' ELSE 'corp.io' END,
    CASE i % 9 WHEN 0 THEN 'US' WHEN 1 THEN 'IN' WHEN 2 THEN 'DE' WHEN 3 THEN 'BR' WHEN 4 THEN 'JP'
               WHEN 5 THEN 'GB' WHEN 6 THEN 'NG' WHEN 7 THEN NULL ELSE 'FR' END,
    date('2023-01-05', '+' || (i * 4) || ' days')
FROM n
JOIN first f ON f.k = i % 20
JOIN last l ON l.k = (i * 7) % 20;

WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600)
INSERT INTO orders (id, customer_id, ordered_at, status)
SELECT i,
    1 + (i * 7919) % 200,
    datetime('2025-01-02 08:00', '+' || (i * 29) || ' hours', '+' || (i * 37 % 60) || ' minutes'),
    CASE WHEN i % 20 = 7 THEN 'cancelled' WHEN i > 590 THEN 'pending' WHEN i > 580 THEN 'paid'
         WHEN i > 565 THEN 'shipped' ELSE 'delivered' END
FROM n;

-- One to four lines an order, each a different product; the trigger prices them.
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600),
line(k) AS (VALUES (1), (2), (3), (4))
INSERT INTO order_items (order_id, product_id, quantity)
SELECT i, 1 + (i * 13 + k * 17) % 40, 1 + (i + k) % 3
FROM n JOIN line ON k <= 1 + (i * 7) % 4
ORDER BY i, k;
COMMIT;
";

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

#[cfg(test)]
mod tests {
    use super::*;

    /// The first launch's shop: saved as "sample", Local, on a file beside the
    /// library, its rows all there, its keys kept and its lines priced.
    /// SQLite's reason, in its words alone, for the box over the form.
    #[tokio::test]
    async fn sqlite_s_reason_comes_in_its_own_words() {
        let dir = tempfile::tempdir().unwrap();
        let failed = create_shop(&dir.path().join("missing").join("sample.sqlite3")).await.unwrap_err();
        assert_eq!(reason_of(&failed), "SQLite: unable to open database file");
    }

    /// A folder that can't be made: no connection, so the first launch opens
    /// on a new PostgreSQL form, with the reason.
    #[test]
    fn a_sample_that_can_t_be_made_adds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("taken"), "a file, not a folder").unwrap();
        let (mut library, _) = Library::load(dir.path().join("taken").join("connections.json"));
        let failed = add_shop(&mut library).unwrap_err();
        assert_eq!(failed.heading, "The sample database couldn't be made");
        assert!(library.connections().is_empty());
    }

    /// On a new computer OttoSQL's folder isn't there yet: the shop makes it,
    /// rather than fail to open its file (found 2026-12-18, a first launch).
    #[test]
    fn the_shop_makes_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (mut library, _) = Library::load(dir.path().join("new").join("connections.json"));
        add_shop(&mut library).unwrap();
        assert!(dir.path().join("new").join("sample.sqlite3").exists());
    }

    #[test]
    fn the_first_launch_adds_the_shop() {
        let dir = tempfile::tempdir().unwrap();
        let (mut library, _) = Library::load(dir.path().join("connections.json"));
        add_shop(&mut library).unwrap();
        let saved = &library.connections()[0];
        assert_eq!((saved.name.as_str(), saved.driver), ("sample", Driver::Sqlite));
        assert_eq!(saved.environment, Environment::Local);
        let (reloaded, _) = Library::load(dir.path().join("connections.json"));
        assert_eq!(reloaded.connections(), library.connections(), "saved");

        let path = dir.path().join("sample.sqlite3");
        assert_eq!(saved.file.path, path.display().to_string());
        assert!(std::fs::metadata(&path).unwrap().len() < 400_000, "small");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            let opts = SqliteConnectOptions::new().filename(&path);
            let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
            let count = |sql: String| sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql));
            for (table, rows) in [
                ("customers", 200),
                ("products", 40),
                ("orders", 600),
                ("order_items", 1500),
                ("order_totals", 600),
            ] {
                let found =
                    count(format!("SELECT count(*) FROM {table}")).fetch_one(&mut conn).await.unwrap();
                assert_eq!(found, rows, "{table}");
            }
            let broken = sqlx::raw_sql("PRAGMA foreign_key_check").fetch_all(&mut conn).await.unwrap();
            assert!(broken.is_empty(), "every key points at a row");
            let unpriced = count("SELECT count(*) FROM order_items WHERE unit_price IS NULL".into())
                .fetch_one(&mut conn)
                .await
                .unwrap();
            assert_eq!(unpriced, 0, "the trigger priced every line");
            conn.close().await.unwrap();
        });
    }
}
