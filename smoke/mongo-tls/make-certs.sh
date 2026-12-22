#!/bin/sh
# Makes a throwaway CA, a server certificate (server.pem: certificate and key) and a client
# certificate for X.509 sign-in (client.pem) for the smoke MongoDB TLS services.
#   $1  folder to write to
#   $2  server names, as a subjectAltName list (default: DNS:localhost,IP:127.0.0.1)
# The certificates are valid for one day; a run within 12 hours of the last one reuses them.
set -eu
cd "${1:-.}"
SAN="${2:-DNS:localhost,IP:127.0.0.1}"
if [ -f ca.crt ] && [ -f san.txt ] && [ "$(cat san.txt)" = "$SAN" ] && [ -n "$(find ca.crt -mmin -720)" ]; then
  exit 0
fi
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj "/CN=SQLMate smoke MongoDB CA" \
  -keyout ca.key -out ca.crt 2>/dev/null
cat > server.cnf <<CNF
[ext]
subjectAltName = $SAN
basicConstraints = CA:FALSE
keyUsage = digitalSignature, keyEncipherment
extendedKeyUsage = serverAuth, clientAuth
CNF
openssl req -newkey rsa:2048 -nodes -subj "/O=SQLMate Smoke Server/CN=localhost" \
  -keyout server.key -out server.csr 2>/dev/null
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 1 \
  -extfile server.cnf -extensions ext -out server.crt 2>/dev/null
cat server.crt server.key > server.pem
cat > client.cnf <<'CNF'
[ext]
basicConstraints = CA:FALSE
keyUsage = digitalSignature, keyEncipherment
extendedKeyUsage = clientAuth
CNF
# The X.509 user is this subject in RFC 2253 order: CN=sqlmate-x509,OU=smoke,O=SQLMate Client
openssl req -newkey rsa:2048 -nodes -subj "/O=SQLMate Client/OU=smoke/CN=sqlmate-x509" \
  -keyout client.key -out client.csr 2>/dev/null
openssl x509 -req -in client.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 1 \
  -extfile client.cnf -extensions ext -out client.crt 2>/dev/null
cat client.crt client.key > client.pem
printf '%s' "$SAN" > san.txt
# The tests on the host read ca.crt and client.pem.
chmod 644 ca.crt server.pem client.pem
