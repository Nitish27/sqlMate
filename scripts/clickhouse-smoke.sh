#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
if (( $# > 1 )) || [[ -n "${1:-}" && "$1" != --demo ]]; then
  printf 'Usage: bash scripts/clickhouse-smoke.sh [--demo]\n' >&2
  exit 2
fi
fixture=$(mktemp -d /tmp/sqlmate-clickhouse.XXXXXX)
container="$(basename "$fixture")"
running=false
cleanup() {
  if "$running"; then docker stop "$container" >/dev/null 2>&1 || true; fi
  rm -rf -- "$fixture"
}
trap cleanup EXIT

password=$(openssl rand -hex 20)
admin_password=$(openssl rand -hex 20)
openssl req -new -x509 -newkey rsa:2048 -nodes -days 7 -subj '/CN=SqlMate disposable ClickHouse CA' \
  -keyout "$fixture/ca.key" -out "$fixture/ca.pem" 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=localhost' \
  -keyout "$fixture/server.key" -out "$fixture/server.csr" 2>/dev/null
openssl x509 -req -in "$fixture/server.csr" -CA "$fixture/ca.pem" -CAkey "$fixture/ca.key" \
  -CAcreateserial -days 7 -out "$fixture/server.pem" \
  -extfile <(printf 'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n')

printf '%s\n' '<clickhouse>' '<https_port>8443</https_port>' \
  '<openSSL><server><certificateFile>/run/sqlmate/server.pem</certificateFile><privateKeyFile>/run/sqlmate/server.key</privateKeyFile></server></openSSL>' \
  '</clickhouse>' > "$fixture/https.xml"
# The parent is private; the unprivileged ClickHouse user can read just the mounted fixture key.
chmod 644 "$fixture/server.key"
docker run --rm -d --name "$container" -p 127.0.0.1::8443 \
  -v "$fixture/https.xml:/etc/clickhouse-server/config.d/sqlmate-https.xml:ro" \
  -v "$fixture/server.pem:/run/sqlmate/server.pem:ro" \
  -v "$fixture/server.key:/run/sqlmate/server.key:ro" \
  -e CLICKHOUSE_DEFAULT_ACCESS_MANAGEMENT=1 \
  -e "CLICKHOUSE_PASSWORD=$admin_password" \
  clickhouse/clickhouse-server:25.8 >/dev/null
running=true

sql() {
  docker exec -i "$container" sh -c 'exec clickhouse-client --password "$CLICKHOUSE_PASSWORD" "$@"' sh "$@"
}
for ((attempt = 0; ; attempt++)); do
  if sql --query 'SELECT 1' >/dev/null 2>&1; then break; fi
  if ((attempt >= 60)) || ! docker inspect -f '{{.State.Running}}' "$container" | grep -q true; then
    printf 'The disposable ClickHouse fixture did not start.\n' >&2
    exit 1
  fi
  sleep 2
done

sql --multiquery <<SQL
CREATE DATABASE sqlmate_smoke;
CREATE TABLE sqlmate_smoke."event.log" (id UInt64, note Nullable(String)) ENGINE = MergeTree ORDER BY id;
INSERT INTO sqlmate_smoke."event.log" VALUES (1, NULL), (2, 'fixture'), (3, 'last');
CREATE VIEW sqlmate_smoke.event_summary AS SELECT count() AS events FROM sqlmate_smoke."event.log";
CREATE USER sqlmate_reader IDENTIFIED BY '$password' SETTINGS readonly = 1;
GRANT SELECT ON sqlmate_smoke.* TO sqlmate_reader;
SQL

mapping=$(docker port "$container" 8443/tcp)
if [[ "${1:-}" == --demo ]]; then
  port="${mapping##*:}"
  result=$(curl --noproxy '*' --fail --silent --show-error --max-time 10 \
    --cacert "$fixture/ca.pem" --user "sqlmate_reader:$password" \
    --data-binary "SELECT concat(toString(getSetting('readonly')), ':', toString(count())) FROM sqlmate_smoke.\"event.log\"" \
    "https://localhost:$port/?database=sqlmate_smoke")
  [[ "$result" == '1:3' ]]
  (
    umask 077
    printf 'Name: SqlMate ClickHouse Demo\nHost: localhost\nHTTPS port: %s\nDatabase: sqlmate_smoke\nUser: sqlmate_reader\nPassword: %s\nCA certificate: %s/ca.pem\n' \
      "$port" "$password" "$fixture" > "$fixture/connection.txt"
  )
  printf 'Local ClickHouse demo is ready: %s/connection.txt\nStop it with: docker stop %s\n' "$fixture" "$container"
  trap - EXIT
  exit 0
fi

sql --multiquery <<SQL
CREATE USER sqlmate_no_profile IDENTIFIED BY '$password';
GRANT SELECT ON sqlmate_smoke.* TO sqlmate_no_profile;
SQL

export SQLMATE_CLICKHOUSE_PORT="${mapping##*:}"
export SQLMATE_CLICKHOUSE_PASSWORD="$password"
export SQLMATE_CLICKHOUSE_CA="$fixture/ca.pem"
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib clickhouse_live_read_only -- --ignored
