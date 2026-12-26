#!/bin/sh
# Healthcheck for a smoke mongod. Healthy once the replica set has a primary and the smoke user
# signs in. Until then each run sets up what is missing: rs.initiate, then the users, through the
# localhost exception (allowed while no user exists). MongoDB 4.4 ships the legacy `mongo` shell.
#   PORT       the port mongod listens on
#   SHELL_TLS  extra shell arguments for a TLS-only server (optional)
#   X509_USER  subject of a client certificate to accept as an $external user (optional)
set -u
: "${PORT:?PORT is required}"
SHELL_TLS="${SHELL_TLS:-}"
X509_USER="${X509_USER:-}"
if command -v mongosh >/dev/null 2>&1; then SHELL_BIN=mongosh; else SHELL_BIN=mongo; fi
PRIMARY='(db.hello ? db.hello().isWritablePrimary : db.isMaster().ismaster)'

# shellcheck disable=SC2086 # SHELL_TLS holds several arguments
if $SHELL_BIN --quiet --port "$PORT" $SHELL_TLS -u sqlmate -p sqlmate-smoke-only --authenticationDatabase admin \
  --eval "quit($PRIMARY ? 0 : 1)" >/dev/null 2>&1; then
  exit 0
fi

# shellcheck disable=SC2086
$SHELL_BIN --quiet --port "$PORT" $SHELL_TLS --eval "
  // mongosh throws when the set is not initiated; the legacy shell returns { ok: 0 }.
  var status;
  try { status = rs.status(); } catch (e) { status = { ok: 0 }; }
  if (!status.ok) {
    try { rs.initiate({ _id: 'rs0', members: [{ _id: 0, host: '127.0.0.1:$PORT' }] }); } catch (e) {}
  }
  for (var i = 0; i < 100 && !$PRIMARY; i++) sleep(100);
  if ($PRIMARY) {
    // The localhost exception ends with the first user, so sign in as it for the next one.
    db.getSiblingDB('admin').createUser({ user: 'sqlmate', pwd: 'sqlmate-smoke-only', roles: ['root'] });
    db.getSiblingDB('admin').auth('sqlmate', 'sqlmate-smoke-only');
    if ('$X509_USER') {
      db.getSiblingDB('\$external').createUser({ user: '$X509_USER', roles: [{ role: 'root', db: 'admin' }] });
    }
  }
" >/dev/null 2>&1
exit 1
