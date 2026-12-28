#!/bin/sh
# Writes duckdb/sales_2026.duckdb from build.sql, replacing any earlier copy.
# Needs only Docker: DuckDB runs in a container at the version sqlMate bundles (see Dockerfile).
set -eu
here=$(cd "$(dirname "$0")" && pwd)
docker compose -f "$here/../compose.yml" run --rm --build -T duckdb python -c "
import os, duckdb
for name in ('sales_2026.duckdb', 'sales_2026.duckdb.wal'):
    if os.path.exists(name): os.remove(name)
con = duckdb.connect('sales_2026.duckdb')
con.execute(open('build.sql').read())
con.execute('CHECKPOINT')
count, revenue = con.execute('SELECT count(*), sum(total) FROM sales').fetchone()
con.close()
print(f'Wrote sales_2026.duckdb with DuckDB {duckdb.__version__}: {count} sales, {revenue} in all.')
"
