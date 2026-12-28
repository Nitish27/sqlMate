# Screenshots for sqlmate.io

These are the screenshots the website needs, in the order to take them. Each one uses the Larkspur Cycles data from this folder. Take every shot twice, once in light and once in dark, from the same state.

## Before you start

1. **Use a clean macOS user account if you can.** Then no real connection, query history or file name can appear in a shot, and the app has its default font sizes. Otherwise, check every shot for real names before you share it.
2. Start the fixture and add the five connections, with their names and colours, as in [README.md](README.md). Restart the fixture shortly before the Redis shot, so the expiry times look fresh.
3. In **System Settings > Appearance**, set the accent colour to blue.
4. Use a Retina display. Set the sqlMate window to **1440 × 900 points**. This command does it; Terminal needs Accessibility permission, which macOS asks for the first time:

   ```sh
   osascript -e 'tell application "System Events" to tell process "SqlMate"' \
     -e 'set position of front window to {40, 60}' -e 'set size of front window to {1440, 900}' -e 'end tell'
   ```

5. Close every tab the shot does not need.

## Taking and naming a shot

- Press **⇧⌘4**, then **Space**, then hold **⌥** and click the sqlMate window. Holding ⌥ leaves out the window shadow.
- For a shot that needs the mouse held down, use **⇧⌘5**, choose **Options > Timer > 5 Seconds**, then capture the window.
- Switch between light and dark in sqlMate's **Preferences > Appearance** (from the sidebar), choosing **Light** and then **Dark**, without changing anything else.
- Rename each file `NN-name-light.png` and `NN-name-dark.png`, using the names below, and put both in `sqlMate-landing/screenshots/`. That folder is not committed; the website's conversion script reads it.
- Undo what each shot changed before the next one: discard edits, cancel dialogs, roll back transactions.

## The shots, in order

### 01-main-window: edited rows waiting to be committed

- **Connection:** Larkspur staging.
- **On screen:** the sidebar with the tables, and the `orders` table open on its first rows (4817 to 4823). Edit three **total** cells: 4817 to `95.00`, 4819 to `55.00` and 4821 to `98.40`. The footer shows "3 changes" and the three `UPDATE` statements. Do not select a cell; leave the footer expanded; do not commit.
- **Afterwards:** choose **Discard**.
- **Alt text:** "sqlMate with the orders table of the Larkspur Cycles staging database open. Three totals are edited, and the footer shows the three UPDATE statements waiting to be committed."
- **Used on:** the home page hero and the image shown when the site is shared.

### 16-bulk-import: URLs checked before anything is saved

- **Where:** the welcome screen. Choose **Bulk Import** and paste these five lines. Nothing connects to these hosts; they only need to look real.

  ```text
  postgres://reader@db.larkspur.internal:5432/larkspur_production
  postgres://larkspur@localhost:5432/larkspur_staging?sslmode=disable
  rediss://cache.larkspur.internal:6379/0
  mongodb://catalog_reader@catalog.larkspur.internal:27017/catalog?tls=true
  https://larkspur.example/admin
  ```

- **On screen:** after **Preview Connections**, four profiles ready to import and the last line skipped, because it is not a database URL.
- **Afterwards:** **Cancel**.
- **Alt text:** "The Bulk Import Connections dialog previewing four Larkspur Cycles connections, PostgreSQL, Redis and MongoDB, with one line skipped."
- **Used on:** the home page, "Connect".

### 16-ssh-host-key: a new server's key, before any credentials are sent

- **Where:** a new PostgreSQL connection named `Larkspur staging over SSH`: host `postgres`, port `5432`, user `larkspur`, database `larkspur_staging`. Turn on SSH with host `127.0.0.1`, port `12223`, user `tunnel` and password `larkspur-demo-only`, then choose **Check server key**.
- **On screen:** SSH host verification showing the server's key, with **Trust this key**.
- **Afterwards:** close the editor without saving.
- **Alt text:** "sqlMate showing the SSH server's key for a new Larkspur Cycles connection and asking whether to trust it, before any credentials are sent."
- **Used on:** the home page, "Connect", and the Safety page.

### 12-redis-keys: keys, types and expiry times

- **Connection:** Larkspur cache, restarted within the last few minutes.
- **On screen:** the key list with every type shown and the pattern `*`, and `repair-queue` selected, so the value panel shows its six stream entries.
- **Alt text:** "The keys of the Larkspur Cycles Redis database: carts and sessions with expiry times, a stream, a set and a sorted set. The repair-queue stream is open, showing six entries."
- **Used on:** the home page, "Redis, MongoDB and DuckDB", and the Databases page, Redis section.

### 13-mongodb-document: an edit shown as the exact command

- **Connection:** Larkspur catalog, database `catalog`, collection `bikes`.
- **On screen:** the Tree view of the bike named "Wren 2" (type the filter `{ name: "Wren 2" }` and choose **Find**). Change `colour` from "Moss green" to `Harbour blue` and do not apply it. The footer shows the pending `updateOne`, which applies only if `colour` is still "Moss green".
- **Afterwards:** discard the change.
- **Alt text:** "A Larkspur Cycles bike document in tree view, with its colour changed from Moss green to Harbour blue. The footer shows the exact updateOne that will run."
- **Used on:** the home page, "Redis, MongoDB and DuckDB", and the Databases page, MongoDB section.

### 14-duckdb-query: a local file queried in the editor

- **Connection:** Larkspur sales.
- **On screen:** a query tab with this query run, and its four rows (September to December 2026):

  ```sql
  SELECT date_trunc('month', sold_at)::DATE AS month,
         count(*) AS bikes,
         sum(total) AS revenue
  FROM sales
  GROUP BY 1
  ORDER BY 1;
  ```

- **Alt text:** "A query over the Larkspur Cycles sales file in DuckDB, with bikes sold and revenue for each month from September to December 2026."
- **Used on:** the home page, "Redis, MongoDB and DuckDB", and the Databases page, DuckDB section.

### 14-duckdb-parquet: exporting a table as Parquet

- **Connection:** Larkspur sales.
- **On screen:** the export dialog for the `sales` table, with **Parquet** chosen as the format.
- **Afterwards:** **Cancel**.
- **Alt text:** "Exporting the sales table of a DuckDB file, with Parquet chosen as the format."
- **Used on:** the Databases page, DuckDB section.

### 05-structure-editor: a column added, with its SQL waiting

- **Connection:** Larkspur staging, table `bikes`, **Structure** view.
- **On screen:** a new column `warranty_until` of type `date`, nullable. The footer shows the pending `ALTER TABLE`. Do not apply it.
- **Afterwards:** discard the change.
- **Alt text:** "The structure of the bikes table with a new warranty_until column. The footer shows the ALTER TABLE statement waiting to be applied."
- **Used on:** the home page, "Change structure".

### 04-quick-open: tables, saved SQL and history in one list

- **Connection:** Larkspur staging. First run the revenue query from shot 03 once, so it is in the history, and save it as a query named `Monthly repair revenue`.
- **On screen:** Quick Open (**⌘P**) with a few letters typed, such as `re`, so the list shows at least one table, the saved query and a history entry. Try other letters until all three kinds appear.
- **Alt text:** "Quick Open listing tables, a saved query and recent history from the Larkspur Cycles database."
- **Used on:** the home page, "Edit and query".

### 08-schema-compare: staging against production

- **Connections:** Larkspur staging and Larkspur production, both open. Choose the **Compare schemas** toolbar button, with staging as the source and production as the target.
- **On screen:** the two differences: `customers.preferred_contact` only in staging, and `parts.stock` as `integer` against `smallint`.
- **Alt text:** "Schema Compare between the Larkspur Cycles staging and production databases: a column only in staging, and a column whose type differs."
- **Used on:** the home page, "Compare".

### 09-data-compare: one changed row, one on each side only

- **Connections:** both, as in shot 08. Choose the **Compare table data** toolbar button, **Load tables**, pick `orders`, and set the **Primary-key range** from `4817` to `4830`.
- **On screen:** order 4824 only in staging, 4826 only in production, and 4825 changed.
- **Alt text:** "Data Compare on the orders table between staging and production: one order only in staging, one only in production, and one with a different total."
- **Used on:** the home page, "Compare".

### 11-inspect-value: searching inside JSON

- **Connection:** Larkspur staging, table `repair_jobs`. Find the row whose `order_id` is `4822`, focus its `checklist` cell and press **Space**.
- **On screen:** the value inspector with the JSON expanded and `squeak` typed in its search.
- **Alt text:** "The value inspector showing a repair job's JSON checklist, searched for squeak."
- **Used on:** the home page, "Edit and query".

### 10-relationship-map: the tables around repair jobs

- **Connection:** Larkspur staging, table `repair_jobs`. Choose **Map** in the table's footer.
- **On screen:** `repair_jobs` with its declared links to `orders` and `job_parts`, and any further tables the map shows. Choose **Fit map** first.
- **Alt text:** "The Relationship Map around the repair_jobs table, showing its foreign-key links to orders and job_parts."
- **Used on:** the home page, "Compare".

### 03-sql-editor: a query inside an open transaction

- **Connection:** Larkspur staging, a new query tab. Run `BEGIN;` first, then this query; confirm each run when asked:

  ```sql
  SELECT date_trunc('month', j.finished_at)::date AS month,
         count(*) AS jobs,
         sum(o.total) AS revenue
  FROM repair_jobs AS j
  JOIN orders AS o ON o.id = j.order_id
  WHERE j.finished_at IS NOT NULL
  GROUP BY 1
  ORDER BY 1;
  ```

- **On screen:** the query, its twelve rows, and the tab marked as having an open transaction.
- **Afterwards:** run `ROLLBACK;`.
- **Alt text:** "The SQL editor with a monthly repair revenue query and its twelve rows. The tab is marked as having an open transaction."
- **Used on:** the home page, "Edit and query".

### 06-confirm-prompt: a write to production, shown before it runs

- **Connection:** Larkspur production (red), on **Confirm queries & writes**. In a query tab, run:

  ```sql
  UPDATE orders SET status = 'ready' WHERE id = 6097;
  ```

- **On screen:** the confirmation, naming Larkspur production and showing the statement.
- **Afterwards:** **Cancel**. Nothing is written.
- **Alt text:** "sqlMate asking for confirmation before an UPDATE runs on the Larkspur Cycles production database, showing the connection and the statement."
- **Used on:** the home page, safety section, and the Safety page.

### 07-sensitive-data: a secret column masked by default

- **Connection:** Larkspur staging, table `suppliers`.
- **On screen:** the `api_key` column masked, as sqlMate does for it by default. To show one value revealed as well, hold the eye control on Northgate Cycle Supply's key and capture with the **⇧⌘5** timer. The keys are fake.
- **Alt text:** "The suppliers table with its api_key column masked by default."
- **Used on:** the Safety page.

### 15-ai-review: the outbound request, reviewed before sending

- **Needs:** your own API key for one of the supported providers, saved in **Preferences > AI**. Skip this shot if you would rather not use one.
- **Connection:** Larkspur staging. In the AI assistant, ask: `Which customers have more than one bike?`
- **On screen:** the outbound request review, before it is sent. Take a second capture of the proposed SQL after it comes back, if it is clear.
- **Alt text:** "The AI assistant showing exactly what will be sent to the provider, before it is sent, for a question about Larkspur Cycles customers."
- **Used on:** the home page, AI section.

### 02-main-window-windows: shot 01 on Windows 11 (optional)

Needs a Windows 11 computer that can reach the fixture. Skip it for now; the website uses shot 01 until it exists.
