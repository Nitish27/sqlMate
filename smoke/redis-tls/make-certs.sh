#!/bin/sh
# Makes a throwaway CA and a server certificate for the smoke Redis TLS service.
# The certificates are valid for one day; a run within 12 hours of the last one reuses them.
set -eu
cd "${1:-.}"
if [ -f ca.crt ] && [ -n "$(find ca.crt -mmin -720)" ]; then
  exit 0
fi
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=SQLMate smoke CA" \
  -keyout ca.key -out ca.crt 2>/dev/null
cat > server.cnf <<'CNF'
[ext]
subjectAltName = DNS:localhost,IP:127.0.0.1
basicConstraints = CA:FALSE
keyUsage = digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth
CNF
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" \
  -keyout server.key -out server.csr 2>/dev/null
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 1 \
  -extfile server.cnf -extensions ext -out server.crt 2>/dev/null
# The server may run as the redis user.
chmod 644 ca.crt server.crt server.key
