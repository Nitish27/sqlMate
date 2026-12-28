#!/bin/sh
# Checks the running Larkspur fixture against what the website and SHOTS.md show.
# Usage, after the README's start steps: sh marketing-demo/larkspur/check.sh
# Prints one line per check and exits 1 if any fails.
set -u

here=$(cd "$(dirname "$0")" && pwd)
compose() { docker compose -f "$here/compose.yml" "$@"; }
failures=0

check() { # name, expected, actual
  if [ "$2" = "$3" ]; then
    echo "ok   $1"
  else
    echo "FAIL $1"
    printf '     expected: %s\n     actual:   %s\n' "$2" "$3"
    failures=$((failures + 1))
  fi
}

same() { # name, value, other value, pattern the value must match, so two errors never pass as equal
  if printf '%s' "$2" | grep -Eq "$4"; then check "$1" "$2" "$3"; else check "$1" "a value matching $4" "$2"; fi
}

sql() { # database, query
  compose exec -T postgres psql -X -U larkspur -d "$1" -tA -F '|' -c "$2" 2>&1
}
redis() {
  compose exec -T redis redis-cli -a larkspur-demo-only --no-auth-warning "$@" 2>&1
}
mongo() {
  compose exec -T mongodb mongosh --quiet -u larkspur -p larkspur-demo-only --authenticationDatabase admin catalog --eval "$1" 2>&1
}

# PostgreSQL: the home page hero shows these seven rows, "Rows 1 to 7 of 1,284".
hero='4817|Mara Okafor|Gold tune-up|open|85.00|Added bar tape
4818|Dev Patel|Tubeless conversion|open|60.00|
4819|Ines Laurent|Hydraulic brake bleed|waiting_parts|45.00|Needed a second bleed
4820|Tom Becker|Rear wheel true|done|25.00|One spoke replaced
4821|Ana Ruiz|Chain and cassette|open|112.40|Brought her own cassette
4822|Sam Whitfield|Squeak diagnosis|open|0.00|Squeaks only when it rains.
4823|Lena Novak|Fit and saddle swap|done|70.00|'
first_rows='SELECT id, customer, service, status, total, notes FROM orders ORDER BY id LIMIT 7'
for db in larkspur_staging larkspur_production; do
  check "$db: the hero's seven orders come first" "$hero" "$(sql $db "$first_rows")"
  check "$db: 1,284 orders" "1284" "$(sql $db 'SELECT count(*) FROM orders')"
  check "$db: seven tables" "bikes,customers,job_parts,orders,parts,repair_jobs,suppliers" \
    "$(sql $db "SELECT string_agg(table_name, ',' ORDER BY table_name) FROM information_schema.tables WHERE table_schema = 'public'")"
  check "$db: seven foreign keys" "7" \
    "$(sql $db "SELECT count(*) FROM information_schema.table_constraints WHERE constraint_type = 'FOREIGN KEY' AND table_schema = 'public'")"
  check "$db: the revenue query covers twelve months" "12" \
    "$(sql $db "SELECT count(*) FROM (SELECT date_trunc('month', finished_at) FROM repair_jobs WHERE finished_at IS NOT NULL GROUP BY 1) AS months")"
done

# Schema Compare, staging against production: two columns differ, and nothing else.
columns="SELECT string_agg(table_name || '.' || column_name || ' ' || data_type || ' ' || is_nullable || ' ' || coalesce(column_default, ''), ',' ORDER BY table_name, ordinal_position)
  FROM information_schema.columns WHERE table_schema = 'public'
  AND (table_name, column_name) NOT IN (('customers', 'preferred_contact'), ('parts', 'stock'))"
same "every other column matches" "$(sql larkspur_staging "$columns")" "$(sql larkspur_production "$columns")" '^bikes\.id integer NO'

contact="SELECT count(*) FROM information_schema.columns WHERE table_name = 'customers' AND column_name = 'preferred_contact'"
check "customers.preferred_contact is only in staging" "1 0" "$(sql larkspur_staging "$contact") $(sql larkspur_production "$contact")"
stock="SELECT format_type(atttypid, atttypmod) FROM pg_attribute WHERE attrelid = 'parts'::regclass AND attname = 'stock'"
check "parts.stock is integer in staging, smallint in production" "integer smallint" \
  "$(sql larkspur_staging "$stock") $(sql larkspur_production "$stock")"

# Data Compare on orders, ids 4817 to 4830: 4824 only in staging, 4826 only in production, 4825 changed.
range="SELECT string_agg(id::text, ',' ORDER BY id) FROM orders WHERE id BETWEEN 4817 AND 4830"
check "staging orders 4817 to 4830" "4817,4818,4819,4820,4821,4822,4823,4824,4825,4827,4828,4829,4830" "$(sql larkspur_staging "$range")"
check "production orders 4817 to 4830" "4817,4818,4819,4820,4821,4822,4823,4825,4826,4827,4828,4829,4830" "$(sql larkspur_production "$range")"
changed="SELECT total || ' ' || coalesce(notes, '-') FROM orders WHERE id = 4825"
check "order 4825 differs" "40.00 - 50.00 Price corrected at pickup" \
  "$(sql larkspur_staging "$changed") $(sql larkspur_production "$changed")"
others="SELECT md5(string_agg(o::text, ',' ORDER BY id)) FROM orders o WHERE id BETWEEN 4817 AND 4830 AND id NOT IN (4824, 4825, 4826)"
same "the other orders in that range match" "$(sql larkspur_staging "$others")" "$(sql larkspur_production "$others")" '^[0-9a-f]{32}$'

# Inspect value and the sensitive-data guard.
check "order 4822's checklist is searchable JSON" "wet roads only" \
  "$(sql larkspur_staging "SELECT checklist -> 'squeak' ->> 'heard_on' FROM repair_jobs WHERE order_id = 4822")"
check "suppliers.api_key, which sqlMate masks by its name, holds only fake keys" "5 5" \
  "$(sql larkspur_staging "SELECT count(*) FROM suppliers WHERE api_key LIKE 'not-a-real-key-%'") $(sql larkspur_production "SELECT count(*) FROM suppliers WHERE api_key LIKE 'not-a-real-key-%'")"
check "customer emails use reserved example domains" "0" \
  "$(sql larkspur_staging "SELECT count(*) FROM customers WHERE email !~ '@example\.(com|net|org)$'")"

# Redis: the eight keys drawn in the preview, among 40.
check "40 Redis keys" "40" "$(redis DBSIZE)"
for pair in cart:4817=hash cart:4822=hash cart:4830=hash session:a91f=string session:c07d=string \
  repair-queue=stream parts:low=set rank:spring=zset; do
  key=${pair%%=*}
  check "$key is a ${pair#*=}" "${pair#*=}" "$(redis TYPE "$key")"
done
check "cart sizes 3, 1, 2" "3 1 2" "$(redis HLEN cart:4817) $(redis HLEN cart:4822) $(redis HLEN cart:4830)"
check "repair-queue has 6 entries" "6" "$(redis XLEN repair-queue)"
check "rank:spring has 38 riders" "38" "$(redis ZCARD rank:spring)"
for key in cart:4817 cart:4822 cart:4830 session:a91f session:c07d rank:spring; do
  ttl=$(redis TTL "$key")
  check "$key expires" "yes" "$([ "$ttl" -gt 0 ] 2>/dev/null && echo yes || echo "no ($ttl)")"
done
check "repair-queue and parts:low never expire" "-1 -1" "$(redis TTL repair-queue) $(redis TTL parts:low)"
same "parts:low lists the parts PostgreSQL has 4 or fewer of" \
  "$(sql larkspur_staging "SELECT string_agg(sku, ',' ORDER BY sku) FROM parts WHERE stock <= 4")" \
  "$(redis SMEMBERS parts:low | sort | paste -sd, -)" '^LC-[A-Z0-9-]+(,LC-[A-Z0-9-]+){11}$'

# MongoDB: the bike in the preview's tree view, before its pending change.
check "10 bikes in catalog.bikes" "10" "$(mongo 'db.bikes.countDocuments()')"
check "Wren 2 reads back exactly" \
  '{"_id":{"$oid":"6759a1c2e4b0f1a2b3c4d5e6"},"name":"Wren 2","type":"gravel","colour":"Moss green","frame":{"material":"steel","fork":"carbon"},"sizes":["S","M","L","XL"]}' \
  "$(mongo 'EJSON.stringify(db.bikes.findOne({ name: "Wren 2" }))')"

# DuckDB: the preview's monthly sales query, run by the DuckDB version sqlMate bundles.
if [ -f "$here/duckdb/sales_2026.duckdb" ]; then
  duck=$(compose run --rm -T duckdb python -c "
import duckdb
con = duckdb.connect('sales_2026.duckdb', read_only=True)
rows = con.execute('''SELECT date_trunc('month', sold_at)::DATE AS month, count(*) AS bikes, sum(total) AS revenue
FROM sales GROUP BY 1 ORDER BY 1''').fetchall()
print(duckdb.__version__)
for month, bikes, revenue in rows: print(f'{month}|{bikes}|{revenue}')
" 2>&1)
else
  duck="sales_2026.duckdb missing: run duckdb/build.sh"
fi
check "DuckDB 2.0.0 gives the four monthly rows" '2.0.0
2026-09-01|41|52310.00
2026-10-01|37|46875.50
2026-11-01|22|25140.00
2026-12-01|18|21980.00' "$duck"

# SSH: a server for the host-key prompt, which can reach PostgreSQL inside the fixture.
check "the SSH server offers a host key on 127.0.0.1:12223" "yes" \
  "$(ssh-keyscan -T 5 -p 12223 127.0.0.1 2>/dev/null | grep -q ssh-ed25519 && echo yes || echo no)"
check "the SSH server reaches postgres:5432" "yes" \
  "$(compose exec -T ssh nc -z -w 3 postgres 5432 >/dev/null 2>&1 && echo yes || echo no)"

echo
if [ "$failures" -eq 0 ]; then echo "All checks passed."; else echo "$failures checks failed."; exit 1; fi
