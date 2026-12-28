# Larkspur Cycles demo

Larkspur Cycles is a fictional neighbourhood bike shop and repair co-op. This fixture gives it one set of data across four engines, PostgreSQL, Redis, MongoDB and DuckDB, so that every screenshot on sqlmate.io shows the same shop. [SHOTS.md](SHOTS.md) lists the screenshots and how to take each one.

Everything here is made up. People have reserved `example.com`, `example.net` and `example.org` emails and phone numbers in the 555-0100 to 555-0199 range, which is set aside for fiction. Suppliers use `.example` addresses, and their API keys start with `not-a-real-key`. When the name was chosen in December 2026, no business called Larkspur Cycles turned up. If one appears, rename the shop.

The servers listen on `127.0.0.1` only, and all their data lives in memory: stopping the fixture discards it, and starting it again gives the same data. The passwords below are public demo values. Never reuse them anywhere else.

## Start

You need Docker Desktop. From the root of the sqlMate repository:

```sh
docker compose -f marketing-demo/larkspur/compose.yml up -d --wait
sh marketing-demo/larkspur/duckdb/build.sh
sh marketing-demo/larkspur/check.sh
```

`build.sh` writes `duckdb/sales_2026.duckdb`. You only need to run it again after you change `duckdb/build.sql` or delete the file. `check.sh` checks every story below and ends with `All checks passed.`

## Connect from sqlMate

Use these names and colours in every screenshot, so the shots look like one session. The password is `larkspur-demo-only` everywhere.

| Name | Colour | Engine | Details |
| --- | --- | --- | --- |
| Larkspur staging | Green | PostgreSQL | Host `127.0.0.1`, port `15434`, user `larkspur`, database `larkspur_staging`, TLS off |
| Larkspur production | Red | PostgreSQL | The same, with database `larkspur_production` |
| Larkspur cache | Orange | Redis | Host `127.0.0.1`, port `16390`, no user, database `0`, TLS off |
| Larkspur catalog | Purple | MongoDB | Host `127.0.0.1`, port `27018`, user `larkspur`, authentication database `admin`, database `catalog`, TLS off |
| Larkspur sales | Blue | DuckDB | The file `marketing-demo/larkspur/duckdb/sales_2026.duckdb` |

Leave each connection on its default safety setting, **Confirm queries & writes**.

To add the first four at once, choose **Bulk Import** on the welcome screen and paste these lines. Bulk import never saves passwords, so type the password into each connection the first time it connects. Then rename the connections and set their colours as in the table.

```text
postgres://larkspur@127.0.0.1:15434/larkspur_staging?sslmode=disable
postgres://larkspur@127.0.0.1:15434/larkspur_production?sslmode=disable
redis://127.0.0.1:16390/0
mongodb://larkspur@127.0.0.1:27018/catalog?authSource=admin
```

The SSH server on `127.0.0.1:12223` exists only for the SSH host-key screenshot; [SHOTS.md](SHOTS.md) says how to use it.

## What is in it

**PostgreSQL** (`larkspur_staging` and `larkspur_production`)

- Seven tables: `customers` (141), `bikes` (188), `orders` (1,284 in each database), `repair_jobs`, `job_parts`, `parts` (24) and `suppliers` (5). Seven foreign keys connect them, for the Relationship Map.
- `orders` opens on orders 4817 to 4823, the seven rows in the home page's hero. They are the same in both databases. If you change them, change `src/app/heroModel.ts` in the website repository too.
- **Data Compare story:** between 4817 and 4830, order 4824 exists only in staging, 4826 only in production, and 4825 has a different total and note.
- **Schema Compare story:** `customers.preferred_contact` exists only in staging, and `parts.stock` is `integer` in staging but `smallint` in production. Nothing else differs.
- Repair jobs run from January to December 2026, busiest from spring to summer, so a monthly revenue query has twelve months.
- `repair_jobs.checklist` is JSON. Order 4822's ("Squeaks only when it rains.") has the most to explore.
- `suppliers.api_key` is masked by sqlMate because of its name.
- Twelve parts have 4 or fewer in stock.

**Redis**: 40 keys of every type. Among them are carts (`cart:*` hashes) and sessions (`session:*` strings), both with expiry times, plus the `repair-queue` stream, `parts:low` (the same twelve low-stock parts) and the `rank:spring` leaderboard. Expiry times count down from the moment the fixture starts.

**MongoDB**: `catalog.bikes`, ten bikes with nested specs and arrays. "Wren 2" is the bike in the website's MongoDB example, in "Moss green" before its change to "Harbour blue".

**DuckDB**: `sales_2026.duckdb`, written by DuckDB 2.0.0, the version sqlMate bundles. It holds the tables `models` and `sales`: 118 bike sales from September to December 2026, whose monthly totals match the website's DuckDB example.

## One query each

These run inside the containers, so you do not need the database tools installed:

```sh
cd marketing-demo/larkspur
docker compose exec -T postgres psql -U larkspur -d larkspur_staging -c 'SELECT id, customer, service, status, total FROM orders ORDER BY id LIMIT 7;'
docker compose exec -T redis redis-cli -a larkspur-demo-only --no-auth-warning XRANGE repair-queue - +
docker compose exec -T mongodb mongosh --quiet -u larkspur -p larkspur-demo-only --authenticationDatabase admin catalog --eval 'db.bikes.findOne({ name: "Wren 2" })'
docker compose run --rm -T duckdb python -c "import duckdb; print(duckdb.connect('sales_2026.duckdb', read_only=True).sql('SELECT model, count(*) AS sold FROM sales GROUP BY 1 ORDER BY 2 DESC'))"
```

## Stop and start again

```sh
docker compose -f marketing-demo/larkspur/compose.yml down
```

Starting again restores every record and resets the Redis expiry times. The SSH server gets a new host key on every start, so a connection that trusted the old key will report a changed key; delete that connection and check the new key.

If a port is taken, change only the host side of it in `compose.yml` (for example `127.0.0.1:15435:5432`) and in your connections. The smoke tests already use 15433, 16379 to 16382, 27080 and 12222.

## Change the data

Edit the files in `postgres/`, `redis/`, `mongodb/` or `duckdb/build.sql`, restart the fixture, and run `check.sh`. Keep every name fictional. `duckdb/build.sql` was generated once so its monthly totals match the website; if you change a sale, keep each month's total.
