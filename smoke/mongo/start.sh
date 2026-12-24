#!/bin/sh
# Starts a smoke mongod as the only member of replica set rs0, with users (made by init.sh).
# It listens inside the container on the port it publishes, so the member name
# 127.0.0.1:<port> works from the host as well. Extra arguments go to mongod (TLS flags).
set -eu
: "${PORT:?PORT is required}"
mkdir -p /tmp/smoke-key
# Members of a replica set with users must share a key file. A fixed one, for smoke tests only.
printf '%s' 'sqlmatesmokeonlykeyfile0123456789abcdef' > /tmp/smoke-key/keyfile
chmod 400 /tmp/smoke-key/keyfile
# The smallest cache MongoDB allows: by default each mongod takes half the memory Docker has, and
# with eight of them the kernel kills one.
exec mongod --replSet rs0 --port "$PORT" --bind_ip_all --keyFile /tmp/smoke-key/keyfile --wiredTigerCacheSizeGB 0.25 "$@"
