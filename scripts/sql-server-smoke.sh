#!/usr/bin/env bash
set -euo pipefail

if [[ "${ACCEPT_EULA:-}" != Y ]]; then
  printf 'Review the SQL Server Developer license terms first, then run with ACCEPT_EULA=Y.\n' >&2
  exit 1
fi

cd "$(dirname "$0")/.."
fixture=$(mktemp -d /tmp/sqlmate-mssql.XXXXXX)
container="$(basename "$fixture")"
running=false
cleanup() {
  if "$running"; then docker stop "$container" >/dev/null 2>&1 || true; fi
  rm -rf -- "$fixture"
}
trap cleanup EXIT

admin_password="A9!$(openssl rand -hex 16)"
reader_password="R8!$(openssl rand -hex 16)"
openssl req -new -x509 -newkey rsa:2048 -nodes -days 2 -subj '/CN=SqlMate disposable smoke CA' \
  -keyout "$fixture/ca.key" -out "$fixture/ca.pem" 2>/dev/null
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=localhost' \
  -keyout "$fixture/server.key" -out "$fixture/server.csr" 2>/dev/null
openssl x509 -req -in "$fixture/server.csr" -CA "$fixture/ca.pem" -CAkey "$fixture/ca.key" \
  -CAcreateserial -days 2 -out "$fixture/server.pem" \
  -extfile <(printf 'subjectAltName=DNS:localhost\nextendedKeyUsage=serverAuth\n')

printf '[network]\ntlscert = /run/sqlmate/server.pem\ntlskey = /run/sqlmate/server.key\nforceencryption = 1\n' > "$fixture/mssql.conf"
# The parent directory is private on the host; SQL Server's unprivileged container user reads the mounted key.
chmod 644 "$fixture/server.key"
docker run --rm -d --name "$container" --platform linux/amd64 \
  -e ACCEPT_EULA=Y -e MSSQL_PID=Developer -e "MSSQL_SA_PASSWORD=$admin_password" \
  -p 127.0.0.1::1433 \
  -v "$fixture/mssql.conf:/var/opt/mssql/mssql.conf:ro" \
  -v "$fixture/server.pem:/run/sqlmate/server.pem:ro" \
  -v "$fixture/server.key:/run/sqlmate/server.key:ro" \
  mcr.microsoft.com/mssql/server:2022-latest >/dev/null
running=true

sqlcmd() {
  # Only fixture setup uses admin credentials within the container. The app always verifies TLS.
  docker exec -i -e "SQLCMDPASSWORD=$admin_password" "$container" \
    /opt/mssql-tools18/bin/sqlcmd -S localhost -C -U sa -b -l 2 "$@"
}
for ((attempt = 0; ; attempt++)); do
  if sqlcmd -Q 'SELECT 1' >/dev/null 2>&1; then break; fi
  if ((attempt >= 60)) || ! docker inspect -f '{{.State.Running}}' "$container" | grep -q true; then
    printf 'The disposable SQL Server fixture did not start. Microsoft supports the container on x86-64 Linux.\n' >&2
    exit 1
  fi
  sleep 2
done

sqlcmd <<SQL
CREATE DATABASE sqlmate_smoke;
CREATE LOGIN sqlmate_reader WITH PASSWORD = '$reader_password';
GO
USE sqlmate_smoke;
CREATE USER sqlmate_reader FOR LOGIN sqlmate_reader;
ALTER ROLE db_datareader ADD MEMBER sqlmate_reader;
GO
CREATE SCHEMA sales;
GO
CREATE TABLE dbo.orders (id int PRIMARY KEY);
CREATE TABLE sales.orders (id int PRIMARY KEY, amount decimal(8,2), note nvarchar(32));
INSERT INTO sales.orders VALUES (1, 12.34, NULL), (2, 23.45, N'fixture');
GO
CREATE VIEW sales.order_summary AS SELECT id FROM sales.orders;
GO
SQL

mapping=$(docker port "$container" 1433/tcp)
export SQLMATE_SQL_SERVER_PORT="${mapping##*:}"
export SQLMATE_SQL_SERVER_PASSWORD="$reader_password"
export SQLMATE_SQL_SERVER_CA="$fixture/ca.pem"
cargo test --manifest-path src-tauri/Cargo.toml --lib sql_server_live_read_only -- --ignored
