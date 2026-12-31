<p align="center">
  <a href="https://sqlmate.io">
    <img src="assets/sqlmate-logo.svg" width="300" alt="SqlMate" />
  </a>
</p>

<p align="center">
  A free, open-source database client for macOS and Windows.<br />
  PostgreSQL, MySQL, MariaDB, SQLite, DuckDB, Redis, Valkey and MongoDB, with read-only previews for SQL Server and ClickHouse.
</p>

<p align="center">
  <a href="https://sqlmate.io/download/"><b>Download</b></a> ·
  <a href="https://sqlmate.io">Website</a> ·
  <a href="https://sqlmate.io/release-notes/">Release notes</a> ·
  <a href="https://github.com/Nitish27/sqlMate/issues">Report a bug</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/main-window-dark.webp" />
    <img src="assets/screenshots/main-window-light.webp" width="880" alt="SqlMate showing the orders table of a staging database, with three edited totals waiting as pending changes. The footer lists the exact UPDATE statements that will run on Commit." />
  </picture>
</p>

## Download

- **macOS**, for Apple Silicon and Intel Macs: the `.dmg` is signed and notarized by Apple.
- **Windows** (64-bit): an `.exe` installer or an `.msi`. They aren't code-signed yet, so Windows SmartScreen may warn before installing; choose **More info**, then **Run anyway**.
- **Linux**: not yet. Follow [#84](https://github.com/Nitish27/sqlMate/issues/84).

Get them from [sqlmate.io/download](https://sqlmate.io/download/) or [GitHub Releases](https://github.com/Nitish27/sqlMate/releases/latest). SqlMate checks GitHub Releases for a newer version after it starts. Updates are signed, and you choose when to install them.

## Screenshots

<table>
  <tr>
    <td width="50%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/confirm-prompt-dark.webp" /><img src="assets/screenshots/confirm-prompt-light.webp" alt="SqlMate asking for confirmation before an UPDATE runs on a production database, showing the connection and the statement." /></picture><br /><sub>Writes ask first, showing the connection and the exact statement.</sub></td>
    <td width="50%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/structure-editor-dark.webp" /><img src="assets/screenshots/structure-editor-light.webp" alt="The structure of a bikes table with a new warranty_until column. The footer shows the ALTER TABLE statement waiting to be applied." /></picture><br /><sub>Structure changes wait in a footer that shows the SQL.</sub></td>
  </tr>
  <tr>
    <td width="50%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/mongodb-document-dark.webp" /><img src="assets/screenshots/mongodb-document-light.webp" alt="A bike document in tree view, with its colour changed. The footer shows the exact updateOne that will run." /></picture><br /><sub>MongoDB edits show the exact update before it runs.</sub></td>
    <td width="50%"><picture><source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/redis-keys-dark.webp" /><img src="assets/screenshots/redis-keys-light.webp" alt="The keys of a Redis database: carts and sessions with expiry times, a stream, a set and a sorted set. A stream is open, showing its entries." /></picture><br /><sub>Redis keys, found with SCAN, and their values.</sub></td>
  </tr>
</table>

## Features

- **Multi-Database Support**: Connect to PostgreSQL, MySQL, SQLite, local DuckDB files, Microsoft SQL Server, ClickHouse, Redis or Valkey, and MongoDB.
- **Connection-Aware Write Protection**: New writable connections default to **Confirm queries & writes**. Review the target and SQL before execution. **Read-only** allows one read-only `SELECT` at a time and blocks row edits and other writes; use a read-only database account for stronger protection. **No confirmation** runs operations without an approval prompt.
- **Redis and Valkey**: Browse the keys of each database with filters by pattern and type, view and edit strings, hashes, lists, sets, and sorted sets, view streams, and run commands in a console. Changes follow the connection's safety setting. See [Redis](#redis).
- **MongoDB**: Browse databases and collections, page through documents in grid, JSON, or tree views, edit them with a review of the exact update and a check that nobody changed them first, run shell statements in a console, and export to JSON or CSV. Works with MongoDB 4.4 and later, including replica sets, sharded clusters, and Atlas. See [MongoDB](#mongodb).
- **ClickHouse (read-only preview)**: Use verified HTTPS to browse tables and views, inspect columns, page through rows, and run bounded SELECT queries. Chart and export loaded query results using the existing result tools.
- **SQL Server (read-only preview)**: Connect to one database per profile using a SQL login with read-only permissions. Browse schema-qualified tables and views, inspect columns, page through rows, and run one bounded T-SQL `SELECT` at a time.
- **DuckDB**: Open an existing `.duckdb` file to run any SQL, filter and edit rows, inspect query plans, import CSV and SQL files, and export tables as CSV, JSON, SQL, or Parquet. See [DuckDB Files](#duckdb-files).
- **Table Structure Editor**: Create tables and change their columns, primary key, indexes, and foreign keys from the **Structure** view, on PostgreSQL, MySQL, MariaDB, SQLite, and DuckDB. Changes wait in a footer that shows the exact SQL; nothing runs until you apply it. See [Editing Table Structure](#editing-table-structure).
- **Transactions per Tab**: Each query tab keeps its own database session on PostgreSQL, MySQL, MariaDB, SQLite, and DuckDB. `BEGIN`, `COMMIT`, `ROLLBACK`, temporary tables, and session settings work as they do in the database's own client. An open transaction is marked on the tab, with **Commit** and **Roll back** in the editor.
- **AI Assistant**: Generate, explain, and fix SQL with your own Gemini, Groq, Claude, or OpenAI API key. Review the outbound request and proposed SQL before use.
- **Sidebar**:
  - **Items**: Explore your databases, schemas, and tables.
  - **Queries**: Manage your saved SQL scripts.
  - **History**: A persistent, searchable log of all executed queries, grouped by date.
- **Query History**:
  - **Automatic Tracking**: Every query executed (manually or via table browsing) is recorded.
  - **Date Grouping**: Queries are logically grouped by day with collapsible sections.
  - **Search & Filter**: Quickly find past queries using the integrated search.
  - **Replay**: Open any past query in a new editor tab.
- **Unified Quick Open**: Press `Cmd+P` on macOS or `Ctrl+P` on Windows to find open connections, databases, tables, tabs, saved SQL, and recent history. Opening a query fills an editor for review; it never runs automatically.
- **Persistence**: Your connection settings and query history are saved on this computer. Query history is encrypted with a key in the OS keychain; you can pause it or clear it at any time.
- **Bulk Connection Import**: On the welcome screen, paste up to 100 PostgreSQL, MySQL, MariaDB, Redis, or MongoDB URLs (one per line), including `mongodb+srv://` URLs. Preview new profiles and skipped lines before saving. Passwords are discarded and nothing connects automatically. Imported profiles verify the server identity by default; use `sslmode` to specify a different TLS mode.
- **Unsaved SQL Protection**: Modified query tabs show a dot and offer to save a library copy before closing. Use `Cmd/Ctrl+W` to close the active tab and `Cmd/Ctrl+Shift+T` to reopen a recently closed tab in the current database during the same session.
- **Connection Removal Review**: Deleting a saved connection requires confirmation and review of unsaved SQL. It removes the profile and stored credentials, not the database or local database file.
- **SSH Host Verification**: SqlMate checks the server's host key before it sends SSH credentials. Keys already in `~/.ssh/known_hosts` are trusted without asking; a new server takes one click. A changed key blocks the connection until your administrator confirms it.
- **Sensitive Data Guard**: Likely secret columns are masked in table and query results. Hold the eye control to reveal one value, or use a column's eye toggle to correct a classification or mask an alias. Raw copying and potentially sensitive table exports require confirmation.
- **Export Query Results**: Use **Export Results** in the SQL result pane to save selected or all loaded rows as CSV or JSON without rerunning the query. The dialog flags capped results, and files redact likely-sensitive and manually masked columns even if revealed in the grid. Exports are limited to 32 MiB per file.
- **Query Result Charts**: Open **Chart** in the SQL result pane to plot a numeric column as bars or a line. Choose an X label or use row numbers. Charts use the first 200 loaded rows in result order, skip nonnumeric values, and exclude sensitive and manually masked columns. No query is rerun.
- **Cell Value Inspector**: Press `Space` on a focused table or query-result cell, or choose **Inspect value** from its context menu, to read the full value and explore searchable JSON. Large or deeply nested values remain available as raw text. Sensitive values stay hidden by default; persistent reveal and raw copying require separate confirmations.
- **Query Plan Inspector**: Explain the selected or cursor `SELECT` without executing it. Inspect estimated plan steps or raw output for PostgreSQL, MySQL/MariaDB, SQLite, and DuckDB. `EXPLAIN ANALYZE` is intentionally unavailable.
- **Foreign-Key Navigation**: Follow declared references from table cells into a separate, browse-only filtered tab, then return to the source. Composite keys are supported; masked source values must be revealed before following.
- **Schema-Aware PostgreSQL Browsing**: The sidebar shows one schema at a time, picked at its bottom (`public` first, or **All schemas**), and remembers the choice per connection. Search still finds `schema.table` in every schema. Same-named tables stay distinct in tabs, relationships, metadata, edits, and exports. SQL Server and DuckDB work the same way.
- **Read-Only Schema Compare**: Compare open same-engine connections to spot table and column drift. Review types, nullability, defaults, and primary keys side by side without reading rows or applying migrations.
- **PostgreSQL Migration Preview**: After Schema Compare, preview SQL for adding supported plain nullable columns to existing standalone tables on the target. Copy it or save a `.sql` file for review. Other detected differences are flagged for manual review. SqlMate does not run the script; confirm the target and recheck its schema before using it.
- **Read-Only Data Compare**: Compare up to 200 primary-key-ordered rows per side across open same-engine connections. For a single-column integer primary key, set an inclusive lower bound, upper bound, or both to compare a specific range. Incomplete samples are marked as unchecked, and sensitive values stay masked.
- **Relationship Map**: Explore a table's declared foreign-key links to nearby tables in a read-only, pannable diagram. Follow a linked table without loading database rows into the map.

## Privacy

SqlMate needs no account. This is what leaves your computer:

- **Database traffic** goes straight from your computer to your databases, never through a SqlMate server.
- **Update checks** ask GitHub Releases whether there is a newer version.
- **Usage data**: when SqlMate starts, and every three minutes while it's open, it sends a random installation ID, the app version, your operating system and how SqlMate was installed to SqlMate's own server, whose code is in [sqlMate-telemetry](https://github.com/Nitish27/sqlMate-telemetry). It never sends database contents, queries, hostnames or credentials. From version 0.24.2 you can turn it off in **Preferences > Privacy**, or by setting `DO_NOT_TRACK=1` in the environment or in the per-user `.env` described under [AI Assistant](#ai-assistant).
- **AI requests** go only to the provider you chose, only when you use the assistant, and only after you have seen the request.

## Build from source

### Prerequisites

- [Node.js](https://nodejs.org/)
- [Rust](https://www.rust-lang.org/)
- [Tauri prerequisites](https://tauri.app/start/prerequisites/)

### Installation

1. Clone the repository:
   ```bash
   git clone https://github.com/Nitish27/sqlMate.git
   cd sqlMate
   ```

2. Install dependencies:
   ```bash
   npm install
   ```

3. Run in development mode:
   ```bash
   npm run tauri dev
   ```

## Using SqlMate

### SSH Connections

In the connection editor, enable SSH and enter the host and port. **Test Connection** and **Save & Connect** check the server's host key first; **Check server key** does the same on its own. The check does not send SSH credentials.

- If `~/.ssh/known_hosts` already has the server's key, as it does after you have connected with `ssh`, SqlMate trusts it without asking.
- For a server you have never connected to, SqlMate shows its key. Choose **Trust this key** if you expected to reach this server. If your administrator gave you a SHA256 fingerprint, paste it and choose **Compare** instead; it may be the fingerprint of any of the server's keys (Ed25519, ECDSA or RSA).
- If the key differs from the one saved with the connection, or from `known_hosts`, the connection is blocked until you paste a fingerprint your administrator confirmed. If you cannot confirm it, do not connect.

SqlMate saves the trusted key with the connection after a successful connection, and never changes your `known_hosts` file. Connections saved by earlier versions keep their key and need no new review.

To sign in, use a password, a private key file (with a passphrase if it has one), or the keys in your running SSH agent.

### Editing Table Structure

Open a table's **Structure** view to rename, add, drop, or change columns, set the primary key, and add or drop indexes and foreign keys. To create a table, select **+** next to the object search in the sidebar. Changes wait in the footer at the bottom, which shows the SQL that will run. Nothing changes until you select **Apply** (or **Create table**).

- Applying follows the connection's safety setting. With **Confirm queries & writes**, you review the SQL first. Dropping a column, index, foreign key, or primary key always asks again, because dropped data cannot be recovered. **Read-only** connections show the structure without editing.
- Before applying, SqlMate reads the table again. If someone else changed it since you started editing, nothing is applied; reload the structure and make your changes again.
- PostgreSQL, SQLite, and DuckDB apply all changes in one transaction: if one fails, none are kept. MySQL and MariaDB apply them in a single `ALTER TABLE` statement, which cannot be undone once it has run. On PostgreSQL, MySQL, and MariaDB, if another session is holding the table, SqlMate stops after five seconds instead of waiting for it.
- **SQLite** can create tables, add, rename, and drop columns, and add and drop indexes. Other changes require SQLite to rebuild the table, which SqlMate does not do yet; those fields are shown as unavailable, with the reason.
- **DuckDB** cannot add or drop foreign keys on an existing table or drop a primary key. It cannot rename, drop, or change the type of a column while the table has an index; drop the indexes in the same change, and add them again afterwards. New DuckDB tables cannot have automatically numbered columns yet.
- Changing a column type can rewrite the whole table, which locks a large table for a long time. The footer warns about this before you apply.

### DuckDB Files

Choose **DuckDB** in the connection picker and select an existing database file. The connection's safety setting decides how the file is opened:

- **Read-only** opens the file read-only. SQL cannot read or write any other file on your computer.
- **Confirm queries & writes** and **No confirmation** open it for reading and writing. SQL such as `read_csv(...)` and `COPY` can also use other files.

DuckDB lets only one program write to a file at a time. While SqlMate has a file open for writing, other programs cannot open it; disconnect to release it. DuckDB connections saved by an earlier version stay read-only until you change this setting.

Extensions are not downloaded or loaded automatically. Schema Compare, Data Compare, and the Relationship Map do not support DuckDB yet. A result in the editor shows up to 10,000 rows; table exports are complete.

### Redis

Choose **Redis** in the connection picker, or paste a `redis://` or `rediss://` URL (`rediss://` turns on TLS). SqlMate works with Redis 6.0 and later and with Valkey, on a single server. Redis Cluster and Sentinel are not supported.

- **Signing in**: Enter the password, and a username if the server uses ACL users; without a username, SqlMate signs in as `default`. With TLS, the server certificate is always checked, against your own CA file or the certificates your system trusts; add a client certificate and key if the server asks for one. SSH tunnels work, but not together with TLS yet: the tunnel ends on your computer, so the server certificate cannot be checked.
- **Browsing keys**: The sidebar lists the databases and how many keys each holds. Select one to open its keys tab, which finds keys with `SCAN` a page at a time and never with `KEYS`. Filter by a pattern such as `user:*` and by type. A tab holds up to 50,000 keys; narrow the pattern to find others. Select a key to see its value: strings as text, JSON, or hex; hashes, lists, sets, and sorted sets as tables; streams as entries. Long collections load more items on request, and only the first 512 KB of a string is shown. Other types, such as those added by Redis modules, cannot be viewed yet.
- **Editing**: Edit strings, hash fields, list items, set members, and sorted-set scores in the value panel, then select **Save**. The edits to a key are saved together, and only if nobody changed the key since you loaded it; otherwise your edits are kept and SqlMate asks you to reload. Create keys with **New key**; rename, delete, or set a time to live from the value panel. Renaming never overwrites an existing key, and deleting always asks first. Streams, binary strings, and strings over 512 KB cannot be edited here; use the console.
- **Console**: A query tab on a Redis connection is a console. Type one command per line (lines starting with `#` are comments). Press `Cmd+Enter` (`Ctrl+Enter` on Windows) to run the current line or the selection, or `Cmd+Shift+Enter` to run every line. Replies print the way `redis-cli` prints them, and commands are saved in query history. Each console keeps the database it was opened on. `SELECT`, transactions (`MULTI`, `EXEC`, `WATCH`), `SUBSCRIBE` and other streaming commands, `MONITOR`, and commands that change the console's connection (`AUTH`, `HELLO`, `RESET`, `QUIT`) are not available. `KEYS` asks before it runs, because it can stall a large server.
- **Safety settings**: Commands that only read run in every mode. Commands that change data follow the connection's safety setting: **Read-only** blocks them, **Confirm queries & writes** shows the command first, and **No confirmation** runs it. SqlMate asks the server which commands only read; a command the server does not describe counts as a change.

The AI Assistant, Schema Compare, Data Compare, and the Relationship Map do not support Redis.

### MongoDB

Choose **MongoDB** in the connection picker, or paste a `mongodb://` or `mongodb+srv://` URL into the form. SqlMate works with MongoDB 4.4 and later: a single server, a replica set, or a sharded cluster, including MongoDB Atlas. Compatible services such as Amazon DocumentDB, Azure Cosmos DB for MongoDB, and FerretDB are not blocked, but what they lack fails with their own error.

- **Connecting**: Enter one host or a list such as `h1:27017,h2:27017`, or an SRV name, which turns TLS on. Sign in with a username and password (SCRAM), an X.509 client certificate, or LDAP (which requires TLS, because it sends the password as plain text). With TLS, the server certificate is always checked, against the certificates your system trusts or your own CA file; options that skip the check are refused. Encrypted client keys are not supported yet. Extra connection-string options, such as `readPreference`, go in **Options**.
- **SSH**: Choose a route. **Replica set** (the default) passes every connection through the SSH server, so SqlMate finds all members, follows a failover, and can check TLS certificates against each member's real name. **Single host** forwards one port to the first host only, with no failover, and cannot use TLS, because the certificate cannot be checked against a forwarded port. SRV records are looked up on this computer, so Atlas works through a bastion.
- **Browsing**: The sidebar lists databases and their collections, with badges for views, time series, capped collections, and GridFS buckets. Opening a collection opens a **Documents** tab with **Filter**, **Sort**, and **Projection** boxes in MongoDB shell syntax and a filter builder for those who prefer fields and operators. Pages hold 25 to 200 documents. Counts are exact when the server answers within five seconds, with an estimate first when there is no filter; a slower count can be run again without the limit. Switch between **Grid**, **JSON** (in shell syntax, such as `ObjectId("...")` and `Long("...")`), and **Tree** views. Values keep their BSON types: a 64-bit integer is never rounded.
- **Editing**: Change values, types, and fields in any view, and insert, clone, or delete documents. Changes wait in the footer, which shows the exact `updateOne`, `insertMany`, or `deleteMany` that will run. Each update only applies if the fields you changed still hold the values you loaded; if someone else changed them, SqlMate shows both versions and lets you reload or overwrite your fields only. Views, GridFS buckets, system collections, encrypted fields, and pages loaded with a projection are read-only. On time-series collections, **Attempt edit** allows inserts and deletes, because MongoDB refuses updates to a time-series document found by `_id`. Field names that are whole numbers, such as `"2024"`, must come before other fields in what you type (so they cannot follow another field in a sort yet), and objects that mix them with other fields are edited one field at a time.
- **Console**: A query tab on a MongoDB connection is a console for MongoDB shell statements: `show dbs`, `use`, `db.orders.find({...}).sort({...})`, `aggregate`, the insert, update, delete, and index methods, `db.runCommand`, and others. Press `Cmd+Enter` (`Ctrl+Enter` on Windows) to run the current statement or the selection, or `Cmd+Shift+Enter` to run every statement. Finds and aggregates show 50 documents at a time, with **More**, and a find can open in the Documents tab. The console runs statements, not JavaScript programs: variables, functions, and loops are refused with the line and the reason. **Stop** ends a running statement on the server.
- **Export**: **Export...** in the Documents tab or on a console find writes every document the filter returns, with its sort and projection, to a file: a JSON array or JSON Lines (the `mongoexport` format), both in canonical Extended JSON so types survive, or CSV with the columns you choose. Results are written as they arrive, so a large collection does not fill memory, and a stopped export leaves no file.
- **Safety settings**: Reads run in every mode. Changes follow the connection's safety setting: **Read-only** blocks them, **Confirm queries & writes** shows them first, and **No confirmation** runs them. Deleting documents, truncating or dropping a collection, and dropping a database always ask first.

Not supported yet: managing indexes and explain plans, an aggregation pipeline editor, importing documents, the GridFS file browser, change streams, transactions in the console, AWS IAM, OIDC, and Kerberos sign-in, and decrypting encrypted fields. The AI Assistant, Schema Compare, Data Compare, and the Relationship Map do not support MongoDB.

### ClickHouse Preview

Choose **ClickHouse** in the connection picker. Enter the server hostname (not a URL), HTTPS port (default `8443`), database, username, and password. ClickHouse Cloud and self-hosted servers use the HTTPS interface, not the native TCP port. If the server uses a private CA, choose its PEM or DER certificate. TLS verification cannot be disabled.

Use a dedicated account with `readonly = 1` and SELECT grants limited to the intended tables or views. Do not give the account writes, administrative access, or external-source privileges. The preview checks the read-only setting when connecting and requests it on subsequent queries. It caps displayed results at 10,000 rows and rejects responses over 16 MiB. These are client limits, not server scan limits; use server-side execution limits for busy or production instances.

Each profile browses one database. Paged browsing without a sort has no guaranteed row order; use explicit ordering in the SQL editor for repeatable results. Writes, server administration, SQL parameters, plans, and compare tools are not available in the preview. **Export Results** and **Chart** work on loaded SELECT results without rerunning them.

To run a local HTTPS smoke test with Docker and OpenSSL, use `bash scripts/clickhouse-smoke.sh`. It creates and cleans up its own fixture. Add `--demo` to leave a localhost-only fixture running for manual testing in SqlMate. It prints the path to a private connection-details file and the command to stop the container. The demo certificate expires after seven days.

### SQL Server Preview

Choose **Microsoft SQL Server** in the connection picker. Enter the hostname from the server certificate, the TCP port (default `1433`), a database name, and a SQL login with only the read permissions you need in that database. For a private CA, choose a single CA certificate (`.pem`, `.crt`, or `.der`). SqlMate does not offer a certificate-verification bypass, and its SELECT restrictions are not a substitute for database permissions.

The preview supports one database per profile and one SELECT at a time, with up to 10,000 rows and 16 MiB per query result. Use T-SQL in the editor for filters. SSH, integrated authentication, Entra ID, named instance discovery, Azure SQL routing, and write operations are not supported in this preview.

For integration testing on x86-64 Linux with Docker and OpenSSL, review Microsoft's [SQL Server container setup and license terms](https://learn.microsoft.com/sql/linux/quickstart-install-connect-docker). After accepting the terms, run `ACCEPT_EULA=Y bash scripts/sql-server-smoke.sh` to start a disposable fixture, verify certificate trust and read-only browsing, and stop the fixture. Do not point the smoke test at a production server.

### AI Assistant

Open **Preferences > AI** from the sidebar, welcome screen, or SQL assistant. Choose Gemini, Groq, Claude, or OpenAI, save your own developer API key in the OS keychain, and use **Prepare test** to review a small outbound request before sending it. A successful test lets you make that provider and model the default. API usage may incur charges separate from a consumer-app subscription.

For advanced local setup, `GEMINI_API_KEY`, `GROQ_API_KEY`, `ANTHROPIC_API_KEY`, and `OPENAI_API_KEY` remain supported in `.env` (see [.env.example](.env.example)); `YOUR_GROQ_API_KEY` is also accepted. A key saved in the app takes precedence over an environment key. An installed app does not read the repository's `.env`: put a per-user `.env` in the app config directory instead (on macOS, `~/Library/Application Support/com.sqlmate.db/.env`) and restart. `SQLMATE_AI_PROVIDER` sets the default only until one is saved in Preferences. Never bundle or commit an API key.

Generate, Explain, and Fix always show the exact request body and destination for review before sending. They may send selected schema metadata, SQL, errors, or text you entered, but not database rows or connection credentials. Proposed SQL is never run automatically. AI is disabled by default for connections tagged `production` until explicitly enabled for that connection.

For moderated connection testing, use the [disposable database fixture and session script](usability/README.md).

For automated PostgreSQL, MySQL, MariaDB, Redis, Valkey, and MongoDB (4.4, 7.0, 8.0, 9.0, a TLS server, and a replica set behind SSH) release checks, use the [cross-engine smoke gate](smoke/README.md).

## Tech Stack

- **Frontend**: React, TypeScript, Tailwind CSS, Monaco Editor, Lucide Icons.
- **Backend**: Rust (`sqlx` for PostgreSQL, MySQL, and SQLite; `duckdb` for local DuckDB files; `redis` for Redis and Valkey; `mongodb` for MongoDB).
- **Framework**: [Tauri](https://tauri.app/).

## Recommended IDE Setup

- [VS Code](https://code.visualstudio.com/) + [Tauri](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode) + [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)

## Distribution

- Windows installers (NSIS `.exe` + MSI) via GitHub Actions: [docs/windows-distribution.md](docs/windows-distribution.md)
- macOS signing and notarization workflow: [docs/macos-distribution.md](docs/macos-distribution.md)
- In-app updates through GitHub Releases: [docs/updates.md](docs/updates.md)
- Automatic Hostinger website downloads after release publication: [docs/hostinger-downloads.md](docs/hostinger-downloads.md)
- Mac App Store scaffolding and upload flow: [docs/mac-app-store.md](docs/mac-app-store.md)

Pushing a `v*` tag builds signed macOS bundles, Windows installers, and updater artifacts and attaches them to a single GitHub release draft.

## License

[MIT](LICENSE)
