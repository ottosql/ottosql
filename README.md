# OttoSQL

**The AI-first database client, in pure Rust.** Describe the rows you want and Otto writes the
query, using your own AI. Every change waits until you've read its SQL and pressed Commit.

For PostgreSQL, MySQL, MariaDB and SQLite, on macOS, Windows and Linux. It's native code drawn on
the GPU, with no browser inside: on a Mac it opens in about a second and idles at around 100 MB.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/screenshots/readme-data-dark.png">
  <img alt="A customers table in OttoSQL with three edits and a deleted row waiting for Commit, and the row panel open on the right" src=".github/screenshots/readme-data.png">
</picture>

Otto, as in *auto*: it writes the SQL so you don't have to.

[ottosql.com](https://ottosql.com)

> **Status: early.** There are no ready-made downloads yet; they come with the first release.
> Until then, [build it from source](#build-from-source).

## A closer look

**Otto beside a query.** Optimize rewrote the selected query so it can use its index, and a
change asked for in words came back as a card that says how many rows it would touch, counted with
a read-only query.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/screenshots/readme-ai-dark.png">
  <img alt="A query tab with its results, and Otto's panel showing a rewrite of the query and an update counted before it runs" src=".github/screenshots/readme-ai.png">
</picture>

**Diagram.** A table in the middle, the tables that point at it on the left, and those it points
at on the right.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/screenshots/readme-diagram-dark.png">
  <img alt="The diagram of a lessons table, with attendance and homework pointing at it, and subjects, groups and teachers it points at" src=".github/screenshots/readme-diagram.png">
</picture>

**Structure.** Columns, indexes and foreign keys beside the table's DDL, each changed in place and
checked against the rows before it's staged.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset=".github/screenshots/readme-structure-dark.png">
  <img alt="The structure of a customers table: its columns, indexes and foreign key, beside its CREATE TABLE statement" src=".github/screenshots/readme-structure.png">
</picture>

## What it does

- **Otto, with your own AI.** Press ⌘L (Ctrl+L elsewhere) or Ask AI and say what you want: Otto
  writes the query, or explains, optimises or checks the SQL you've selected. Its answers come back
  as cards to insert, replace or copy, and a change says how many rows it would touch. Use your
  own key for Anthropic, OpenAI, Google, DeepSeek, Z.ai or OpenRouter, or a model on your own
  machine (Ollama) or your company's gateway.
- **Filters in plain words.** Describe the rows you want and Otto writes the Where condition,
  warning of values no row holds.
- **Otto sees your schema, never your rows.** It runs nothing but read-only checks: EXPLAIN, and
  counting the rows a change would touch.
- **Every change waits for you.** Edit cells across tables, add, duplicate and delete rows, change
  a table's structure: it's all staged, shown as the exact SQL it will run, and run in one
  transaction when you press Commit. Staging and Prod connections ask first, and a Prod
  connection's colour follows it into every window.
- **A grid that keeps up.** Half a million rows scroll as smoothly as fifty. Rows load in pages as
  you scroll, so memory stays flat. Sort from a column's header and filter with the Where bar.
- **Structure beside its DDL.** Columns, indexes, foreign keys, checks and triggers, linked line by
  line to the table's DDL, and changed in place. Each change is checked against the rows first,
  read-only.
- **Diagram.** A table in the middle, the tables pointing at it on one side and those it points at
  on the other.
- **Query tabs.** A SQL editor that follows each database's dialect, with autocomplete from the
  live schema, including joins written from foreign keys. Run the statement under the cursor or
  the whole script, with results per statement. History keeps what ran, searchable, on your
  computer.
- **Import and export.** CSV and TSV in, every row checked before anything is written. CSV, JSON,
  SQL INSERTs and Markdown out.
- **Connections.** Saved and grouped by environment (Local, Dev, Staging, Prod), tested with the
  real handshake, over TLS or SSH (an identity file, your SSH agent or a password).
- **Secrets stay sealed.** Passwords and AI keys are saved encrypted, locked to this computer or to
  your Keychain.
- **One look everywhere.** Light and dark, your choice of fonts for the grid and the editor, and
  the same layout on macOS, Windows and Linux, with ⌘ on macOS and Ctrl elsewhere.

## No server in between

OttoSQL connects to your databases straight from your computer, and Otto's requests go straight to
the AI you picked, with your key. Nothing about you or how you use OttoSQL is sent anywhere.

## Build from source

You need a recent stable Rust (1.95 or newer). Install it from [rustup.rs](https://rustup.rs).

```sh
cargo run --release
```

- **macOS**: needs the Xcode command-line tools.
- **Windows**: needs the Visual Studio C++ build tools; Rust's installer offers to set them up.
- **Linux**: eframe's README lists these packages for Debian and Ubuntu:
  `sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev`.
  The file picker needs `xdg-desktop-portal`.

To try the grid on something big, write a sample database with half a million rows, then add it in
OttoSQL as a SQLite connection:

```sh
cargo run --release --example sample_db -- ~/ottosql-sample.sqlite3
```

## Where it keeps things

| | macOS | Windows | Linux |
|---|---|---|---|
| Saved connections | `~/Library/Application Support/dev.ottosql.ottosql/connections.json` | `%APPDATA%\ottosql\ottosql\config\connections.json` | `~/.config/ottosql/connections.json` |
| Passwords and AI keys, encrypted | `passwords.json` and `ai-keys.json` beside it | the same | the same |
| Settings and query history | `settings.json` and `history.sqlite` beside it | the same | the same |

## Tests

```sh
cargo test
```

This runs the tests that need no database server: the model, the database code against temporary
SQLite files, and the screens, driven headlessly through their accessibility tree with
[egui_kittest](https://crates.io/crates/egui_kittest). `tests/workspace.rs` checks the grid against
a 500,000-row table; add `-- --nocapture` to see the measured numbers.

To test against real servers as well (read-only unless you add `OTTOSQL_TEST_WRITE=1`):

```sh
OTTOSQL_TEST_PG='user:password@localhost:5432/mydb' cargo test --test live_servers -- --nocapture
OTTOSQL_TEST_MYSQL='user:password@localhost:3306/mydb' cargo test --test live_servers -- --nocapture
```

`OTTOSQL_TEST_WRITE=1` adds a commit round trip that creates, edits and drops its own table, so
only point it at a throwaway server, such as a container:

```sh
docker run -d --name ottosql-mysql -e MYSQL_ROOT_PASSWORD=ottosql-test -e MYSQL_DATABASE=ottosql_test \
  -p 3306:3306 mysql:8.4
OTTOSQL_TEST_WRITE=1 OTTOSQL_TEST_MYSQL='root:ottosql-test@127.0.0.1:3306/ottosql_test' \
  cargo test --test live_servers -- --nocapture
```

The AI's tests reach real servers only when asked: `OTTOSQL_TEST_NETWORK=1` tries the providers'
APIs with keys that can't work, so it costs nothing, and `OTTOSQL_TEST_OLLAMA` names a local
OpenAI-compatible server:

```sh
OTTOSQL_TEST_NETWORK=1 cargo test --lib network -- --nocapture
OTTOSQL_TEST_OLLAMA=http://127.0.0.1:11434/v1 cargo test --lib network -- --nocapture
```

To test connections over SSH, against an SSH server with a PostgreSQL and a MySQL that only it can
reach, all in Docker (your own `~/.ssh` and SSH agent aren't touched):

```sh
task ssh-up     # says what to enter in the connection form, to try it by hand
task ssh-test
task ssh-down
```

`task` comes from [Taskfile](https://taskfile.dev) (`brew install go-task`). Without it, see
`scripts/ssh-test-env.sh`.

## Code

```
src/main.rs      window setup and launch
src/app/         the app shell: windows, the connections screen and form, Settings, the macOS menu
src/workspace/   a connection's window: tables list, grid, query tabs, structure, diagram, AI panel
src/grid.rs      the data grid: draws only what's on screen
src/editor/      the SQL editor: a lexer per dialect, and autocomplete
src/db/          talking to the databases: browsing, structure, changes, queries, import, SSH
src/ai/          the AI providers, and what Otto is told
tests/           headless screen tests, grid measurements, live-server tests
assets/          the bundled fonts and the app icon
scripts/         rebuilding the fonts and icons, and the SSH test setup
```

## Contributing

Bug reports and ideas are welcome as [issues](https://github.com/ottosql/ottosql/issues), and pull
requests too. Contributions are taken under the MIT License, with every commit signed off:
[CONTRIBUTING.md](CONTRIBUTING.md) says why and how. Please report security problems privately, from
the repository's **Security** tab.

## Licence

Copyright © 2026 Puneeta N.

OttoSQL is free software under the GNU General Public License, version 3 only (GPL-3.0-only); the
full text is in [LICENSE](LICENSE). Anyone may use it for any purpose, change it and share it, and
whoever shares a copy, changed or not, must offer its source under the same licence.

The bundled fonts are under the SIL Open Font License: Inter
([LICENSE-Inter.txt](assets/fonts/LICENSE-Inter.txt)), IBM Plex Sans and Mono
([LICENSE-IBMPlex.txt](assets/fonts/LICENSE-IBMPlex.txt)), JetBrains Mono
([LICENSE-JetBrainsMono.txt](assets/fonts/LICENSE-JetBrainsMono.txt)) and Lilex
([LICENSE-Lilex.txt](assets/fonts/LICENSE-Lilex.txt)).
