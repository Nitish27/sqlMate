#!/bin/sh
# Healthcheck for mongo-rs1. Healthy once replica set rs0 has its three members (mongo-rs1 to
# mongo-rs3, names only the Compose network knows), a primary, and the smoke user signs in. Until
# then each run sets up what is missing: rs.initiate, then the user, through the localhost
# exception (allowed while no user exists). mongo-rs1 has the highest priority, so it becomes
# primary first and takes the role back after a step-down.
set -u
READY='var h = db.hello(); quit(h.setName === "rs0" && h.hosts.length === 3 && h.primary ? 0 : 1)'
if mongosh --quiet --port 27017 -u sqlmate -p sqlmate-smoke-only --authenticationDatabase admin \
  --eval "$READY" >/dev/null 2>&1; then
  exit 0
fi

mongosh --quiet --port 27017 --eval "
  var status;
  try { status = rs.status(); } catch (e) { status = { ok: 0 }; }
  if (!status.ok) {
    try {
      rs.initiate({ _id: 'rs0', members: [
        { _id: 0, host: 'mongo-rs1:27017', priority: 2 },
        { _id: 1, host: 'mongo-rs2:27017' },
        { _id: 2, host: 'mongo-rs3:27017' },
      ] });
    } catch (e) {}
  }
  for (var i = 0; i < 150 && !db.hello().isWritablePrimary; i++) sleep(100);
  if (db.hello().isWritablePrimary) {
    db.getSiblingDB('admin').createUser({ user: 'sqlmate', pwd: 'sqlmate-smoke-only', roles: ['root'] });
  }
" >/dev/null 2>&1
exit 1
