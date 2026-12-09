# TableMaster

A standalone desktop SQL table editor in the spirit of DataGrip, written in
Rust on [GPUI](https://www.gpui.rs) (the GPU-accelerated UI framework behind
Zed). It is built around two ideas:

- **Speed.** The result grid is custom-painted and virtualized on both axes,
  rows are streamed from the server while they are being painted, and every
  query runs on its own thread. A million-row result is as smooth to scroll as
  a ten-row one.
- **Many contexts at once.** Every tab has its own database session and every
  tab can live in its own window. A switcher (`Ctrl+P`) jumps between all tabs
  of all windows.

Databases: **PostgreSQL**, **MySQL / MariaDB** and **Oracle** behind one
driver interface.

## Features

- Connection manager with a schema / table / view tree.
- SQL editor with syntax highlighting, undo/redo, and "run the statement under
  the cursor" (`Ctrl+Enter`), run selection, run all (`Ctrl+Shift+Enter`).
- Streaming results: the first rows appear after one small round trip; the
  rest keeps arriving while you scroll. Fetching stops at a row limit
  (1,000,000 by default, `TM_MAX_ROWS` to change) and says so.
- Grid: sort by clicking a header (numeric-aware, NULLs last), filter loaded
  rows (`Ctrl+F`), resize columns, rectangular selection, copy as TSV
  (`Ctrl+C`, `Ctrl+Shift+C` with headers). Sorting and filtering run on a
  background thread.
- Table editing: double-click or `Enter` to edit a cell, `Delete` sets NULL,
  add and delete rows, then save everything in one transaction (`Ctrl+S`).
  If any statement fails nothing is saved and the edits stay on screen.
  Editing needs a primary key; tables without one open read-only.
- Multi-window: new window on the same connection (`Ctrl+Shift+N`), detach the
  current tab into its own window with its session, results and unsaved edits
  (`Ctrl+Shift+M`), `Ctrl+click` or middle-click a table to open it in a new
  window, and a cross-window switcher (`Ctrl+P`).
- Cancel a running query (`Ctrl+F2` or Stop).
- Schema views: for one database with several schemas, open a **console and
  a table data view side by side for each schema** (⊞ next to a schema in the
  sidebar, or double-click the schema). Both panes have their own session
  scoped to that schema (`search_path` on PostgreSQL, `USE` on MySQL,
  `CURRENT_SCHEMA` on Oracle), so unqualified names in the console resolve
  there and a long console query never blocks the data view. Each view lists
  its schema's tables; double-clicking a table in the sidebar loads it into
  that schema's data view.
- Multiview: ⊞ next to a connection opens a schema view for every schema (up
  to nine) and tiles them in one window, so all schemas are visible at once.
  `Ctrl+Shift+L` (or ⊞ Tile / ▣ Single) switches any window between tiles and
  one tab at a time; `Alt+1..9` jumps to a tab. If the current window already
  holds other tabs, the multiview opens in a window of its own.

### Schema views

```
┌ ⊞ sales ─────────────────────────────────────────────────────┐
│ tables  │ console (search_path = sales)  │ data view         │
│ deals   │ select stage, sum(amount)      │ SELECT * FROM     │
│ ...     │ from deals group by 1          │ "sales"."deals"   │
└──────────────────────────────────────────────────────────────┘
```

In a tile the view is stacked (console above data) and the toolbars are
hidden; every action stays on its key. `F7` moves between console and data
inside a schema view, `Ctrl+Shift+B` shows or hides its table list, and the
divider between the panes can be dragged.

### Keys

| Keys | Action |
| --- | --- |
| `Ctrl+Enter` | Run statement under cursor, or the selection |
| `Ctrl+Shift+Enter` | Run the whole editor |
| `Ctrl+F2` | Cancel the running query |
| `F5` | Re-run the last query |
| `Ctrl+Shift+R` | Reconnect this tab |
| `Ctrl+P` | Switcher across all windows |
| `Ctrl+T` / `Ctrl+W` | New tab / close tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Alt+1` … `Alt+9` | Jump to tab 1 … 9 |
| `Ctrl+Shift+L` | Tile all tabs of the window / back to one tab |
| `F7` | Schema view: switch between console and data view |
| `Ctrl+Shift+B` | Schema view: show / hide its table list |
| `Ctrl+Shift+N` | New window on the same connection |
| `Ctrl+Shift+M` | Move the tab to a new window |
| `Ctrl+Alt+N` | New connection |
| `Ctrl+B` | Toggle the sidebar |
| `F6` | Switch between editor and grid |
| `Enter` / `F2` | Edit the selected cell |
| `Delete` | Set selected cells to NULL |
| `Alt+Insert` / `Ctrl+Delete` | Add row / mark rows for deletion |
| `Ctrl+S` / `Ctrl+Shift+Backspace` | Save edits / revert edits |
| `Ctrl+F` | Filter loaded rows |
| `Ctrl+C` / `Ctrl+Shift+C` | Copy selection / with column names |

## Running

```sh
tablemaster                                             # saved connections
tablemaster postgres://user:password@host:5432/dbname   # connect right away
tablemaster mysql://user:password@host:3306/dbname
tablemaster oracle://user:password@host:1521/service
```

Append `?sslmode=require` (verified TLS) or `?sslmode=no-verify` (TLS without
certificate verification). Several URLs open several windows.

Saved connections live in `~/.config/tablemaster/connections.json`. Passwords
are stored there as entered; the file is created with mode `0600`.

Runtime requirements on Linux: glibc 2.27 or newer, a Vulkan-capable GPU
driver (or Mesa's software Vulkan, `lavapipe`), X11 or Wayland, and the
`libxcb`, `libxkbcommon` and `libxkbcommon-x11` libraries that every desktop
already has.

**Oracle** additionally needs
[Oracle Instant Client](https://www.oracle.com/database/technologies/instant-client.html)
on the machine (it is loaded on demand, the app starts fine without it). To
build without Oracle support: `--no-default-features --features postgres,mysql`.

## Example database

`example-db/` holds a PostgreSQL and a MariaDB server with seeded data, run by
Docker Compose:

```sh
docker compose -f example-db/docker-compose.yml up -d --wait   # first start seeds, ~15 s
docker compose -f example-db/docker-compose.yml down -v        # stop and drop the data
```

| Connection | URL | Contents |
| --- | --- | --- |
| Example PG | `postgres://tm:tm@127.0.0.1:15432/tmexample` | schemas `shop` (1M-row `orders`), `sales`, `hr`, `inventory` |
| Example MariaDB | `mysql://tm:tm@127.0.0.1:13306/shop` | databases `shop` (200k-row `orders`), `sales`, `hr` |

Both include views and a table without a primary key (opens read-only), and
the ports are offset so they do not clash with a local server.

Development builds (`cargo run`, any build with debug assertions) list both
as saved connections, so a fresh checkout needs no setup. They are not written
to `connections.json` unless you edit one; a deleted one comes back on the next
start. `TM_EXAMPLE_DB=0` hides them, `TM_EXAMPLE_DB=1` shows them in a release
build. Release builds do not list them by default.

The driver tests also run against it:

```sh
TM_TEST_PG=tm:tm@127.0.0.1:15432/tmexample TM_TEST_MYSQL=tm:tm@127.0.0.1:13306/shop cargo test -p tm-core
```

## Building

```sh
# Development build (needs the usual GPUI system libraries, see docker/glibc-builder-setup.sh)
docker compose -f example-db/docker-compose.yml up -d --wait
cargo run -p tablemaster          # opens with the example connections listed

# Portable Linux release binary, linked against glibc 2.27, with a symbol check
scripts/build-linux.sh        # -> dist/tablemaster
```

### glibc compatibility

Release binaries must run on glibc 2.30 or lower. `scripts/build-linux.sh`
builds inside an Ubuntu 18.04 container (glibc 2.27), which also proves the
app links against the old `libxcb` / `libxkbcommon` of that era, and then runs
`scripts/check-glibc.sh`, which fails the build if the binary references any
`GLIBC_x.y` symbol newer than 2.30. CI runs the same script.

## Tests

```sh
cargo test --workspace

# Driver tests against live servers (skipped when the variables are unset)
createdb tmdemo && psql tmdemo -f scripts/demo-db.sql
TM_TEST_PG=user:password@localhost:5432/tmdemo \
TM_TEST_MYSQL=user:password@127.0.0.1:3306/tmdemo \
cargo test -p tm-core
```

`scripts/demo-db.sql` creates a small shop schema with a two-million-row
`orders` table, which is handy for trying the grid.

## Layout

```
crates/core   tm-core: driver abstraction, result storage, session worker
  driver.rs       the Connection trait every database implements
  pg_driver.rs    PostgreSQL (server-side cursor, streamed in growing batches)
  mysql_driver.rs MySQL / MariaDB
  oracle_driver.rs Oracle (ODPI-C)
  chunk.rs        compact columnar-ish row storage shared with the UI by Arc
  session.rs      one worker thread per tab, commands in, events out
  sql.rs          statement splitter
example-db    docker-compose.yml and seed SQL for the example databases
crates/app    tablemaster: the GPUI application
  grid.rs         virtualized result grid, editing, sort/filter
  editor.rs       text editor element (SQL editor and all inputs)
  query_tab.rs    a tab: editor + grid + its own session
  schema_view.rs  a schema's console + data view, both scoped to the schema
  workspace.rs    a window: sidebar, tabs, multi-window plumbing
  switcher.rs     cross-window switcher
  form.rs         connection dialog
vendor/xattr  one-line patch of a transitive GPUI dependency (see vendor/README.md)
```

### Adding a database

Implement `tm_core::Connection` (connect, `execute` streaming `Chunk`s,
`list_schemas`, `primary_key`, a cancel hook), add the variant to `DbKind` and
its quoting rules to `Dialect`, and register it in `driver::connect`. The UI
needs no changes.

## Status and known gaps

- PostgreSQL and MySQL/MariaDB drivers are covered by integration tests
  against live servers. The Oracle driver compiles and follows the same
  interface but has not been run against an Oracle server yet.
- An Oracle PL/SQL block (`BEGIN`, `DECLARE`, `CREATE PROCEDURE` ...) has to be
  run on its own: select just the block, or keep it alone in the editor.
- No autocomplete, no query history, no export, no SSH tunnels, light theme
  or macOS/Windows packaging yet (GPUI supports both platforms; only Linux has
  been built and run).
