# Cross-Engine Smoke Gate

This stack is for automated release checks, not the moderated [connection usability fixture](../usability/README.md). It starts disposable PostgreSQL 16, MariaDB 10.11, MySQL 8.0, Redis 7.2, Redis 6.2 and Valkey 8 servers with fake credentials, a Redis 7.2 server that only speaks TLS, MongoDB 4.4, 7.0, 8.0 and 9.0 servers, a MongoDB 9.0 server that only speaks TLS, and an SSH server that forwards to them. All ports bind only to `127.0.0.1`, and database files live in container tmpfs.

From the repository root:

```sh
docker compose -f smoke/compose.yml up -d --build --wait
SQLMATE_SMOKE=1 cargo test --manifest-path src-tauri/Cargo.toml --test cross_engine_smoke --test data_fidelity --test sql_import --test sessions --test ssh_tunnel --test structure_edit --test redis --test mongodb -- --ignored --skip benchmark
docker compose -f smoke/compose.yml down
```

The tests use only fixed loopback ports (`15433` for PostgreSQL, `13307` for MariaDB, `13308` for MySQL, `12222` for SSH, `16379` for Redis 7.2, `16380` for Redis 6.2, `16381` for Valkey 8, `16382` for Redis with TLS), database and user `sqlmate_smoke`, and the public fixture password `sqlmate-smoke-only`. Redis 7.2 also has the ACL users `sqlmate_smoke` and `limited` (read-only commands). The TLS server makes a throwaway CA and certificate in `redis-tls/` at start, valid for one day; the tests trust `redis-tls/ca.crt`. They create uniquely named tables in those disposable databases. Never reuse these credentials for a real database. Each MongoDB server is the only member of replica set `rs0` and listens inside its container on the port it publishes (`27044` for 4.4, `27070` for 7.0, `27080` for 8.0, `27090` for 9.0, `27091` for 9.0 with TLS), with user `sqlmate` and the same fixture password (root role); `mongo/init.sh`, the healthcheck, initiates the set and creates the user on first start. The MongoDB TLS server makes a throwaway CA, server certificate and client certificate in `mongo-tls/` at start, valid for one day; the tests trust `mongo-tls/ca.crt` and sign in with `mongo-tls/client.pem` as the X.509 user `CN=sqlmate-x509,OU=smoke,O=SQLMate Client`. The tests are ignored by ordinary `cargo test` and require the explicit `SQLMATE_SMOKE=1` opt-in.

The [smoke-gate workflow](../.github/workflows/smoke-gate.yml) runs frontend tests, the production frontend build, Rust tests, and these cross-engine checks on pull requests and merges to `main`. Both release workflows require it to pass before building installers. The SSH server accepts any public key, so it must never be exposed. Database TLS, notarization, and installed-app UI behavior remain separate release checks; this gate does not claim to cover them.
