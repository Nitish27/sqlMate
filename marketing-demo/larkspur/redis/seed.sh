#!/bin/sh
# Starts Redis with the Larkspur keys: 40 of them, including the eight the website's preview shows.
# Runs as the container's command. TTLs count down from the moment the fixture starts.
set -eu

redis-server --requirepass larkspur-demo-only --save '' --appendonly no &
server=$!
trap 'kill -TERM "$server"; wait "$server"' TERM INT

cli() { redis-cli -a larkspur-demo-only --no-auth-warning "$@"; }
until cli PING >/dev/null 2>&1; do sleep 0.2; done

cli >/dev/null <<'KEYS'
HSET cart:4817 LC-BT-CORK 1 LC-SEAL-500 2 LC-PAD-RES 1
EXPIRE cart:4817 8040
HSET cart:4822 LC-TUBE-700 1
EXPIRE cart:4822 2820
HSET cart:4830 LC-CH-11 1 LC-CS-1134 1
EXPIRE cart:4830 97200
HSET cart:4841 LC-TYR-4045 2 LC-VAL-44 1
EXPIRE cart:4841 5400
HSET cart:4856 LC-SAD-CMF 1
EXPIRE cart:4856 10800
HSET cart:4863 LC-PAD-SIN 2 LC-ROT-160 2 LC-FLD-100 1 LC-CAB-BR 1
EXPIRE cart:4863 43200
HSET cart:4870 LC-HS-44 1
EXPIRE cart:4870 72000
HSET cart:4878 LC-TUBE-26 2 LC-TAPE-21 1
EXPIRE cart:4878 3600
SET session:a91f '{"customer_id":1,"name":"Mara Okafor","cart":"cart:4817","csrf":"f3a91fa91fa91fa91fa91fa91fa91f","created":"2026-12-21T08:10:00Z","last_seen":"2026-12-23T10:40:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":true,"booking_beta":true}}' EX 86340
SET session:c07d '{"customer_id":6,"name":"Sam Whitfield","cart":"cart:4822","csrf":"f3c07dc07dc07dc07dc07dc07dc07d","created":"2026-12-22T09:11:00Z","last_seen":"2026-12-23T11:41:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":false,"booking_beta":false}}' EX 18720
SET session:1b3e '{"customer_id":14,"name":"Hugo Abbott","cart":"cart:4830","csrf":"f31b3e1b3e1b3e1b3e1b3e1b3e1b3e","created":"2026-12-23T08:12:00Z","last_seen":"2026-12-23T12:42:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":true,"booking_beta":false}}' EX 30600
SET session:4d2a '{"customer_id":23,"name":"Priya Brandt","cart":null,"csrf":"f34d2a4d2a4d2a4d2a4d2a4d2a4d2a","created":"2026-12-21T09:13:00Z","last_seen":"2026-12-23T13:43:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":false,"booking_beta":true}}' EX 64800
SET session:7f90 '{"customer_id":41,"name":"Felix Castillo","cart":null,"csrf":"f37f907f907f907f907f907f907f90","created":"2026-12-22T08:14:00Z","last_seen":"2026-12-23T14:44:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":true,"booking_beta":false}}' EX 9000
SET session:9c11 '{"customer_id":57,"name":"Imani Dunmore","cart":null,"csrf":"f39c119c119c119c119c119c119c11","created":"2026-12-23T09:15:00Z","last_seen":"2026-12-23T15:45:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":false,"booking_beta":false}}' EX 51300
SET session:b6e4 '{"customer_id":72,"name":"Quinn Eklund","cart":null,"csrf":"f3b6e4b6e4b6e4b6e4b6e4b6e4b6e4","created":"2026-12-21T08:16:00Z","last_seen":"2026-12-23T10:46:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":true,"booking_beta":true}}' EX 79200
SET session:e258 '{"customer_id":88,"name":"Theo Farrow","cart":null,"csrf":"f3e258e258e258e258e258e258e258","created":"2026-12-22T09:17:00Z","last_seen":"2026-12-23T11:47:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":false,"booking_beta":false}}' EX 4500
SET session:3a07 '{"customer_id":105,"name":"Rosa Gallo","cart":null,"csrf":"f33a073a073a073a073a073a073a07","created":"2026-12-23T08:18:00Z","last_seen":"2026-12-23T12:48:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":true,"booking_beta":false}}' EX 25200
SET session:d4c9 '{"customer_id":126,"name":"Jonas Haddad","cart":null,"csrf":"f3d4c9d4c9d4c9d4c9d4c9d4c9d4c9","created":"2026-12-21T09:19:00Z","last_seen":"2026-12-23T13:49:12Z","locale":"en-US","agent":"Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15","flags":{"newsletter":false,"booking_beta":true}}' EX 39600
XADD repair-queue * order 6086 service "Gold tune-up" mechanic Jo
XADD repair-queue * order 6088 service "Hydraulic brake bleed" mechanic Ravi
XADD repair-queue * order 6091 service "Wheel build" mechanic Esme
XADD repair-queue * order 6094 service "Flat repair" mechanic Kofi
XADD repair-queue * order 6097 service "Chain and cassette" mechanic Jo
XADD repair-queue * order 6100 service "Squeak diagnosis" mechanic Ravi
SADD parts:low LC-CH-11 LC-CS-1134 LC-BB-T47 LC-PAD-SIN LC-FLD-100 LC-VAL-44 LC-TUBE-26 LC-TYR-4045 LC-BT-CORK LC-CAB-BR LC-NIP-14 LC-HS-44
SADD bikes:in-stock wren-2 plover linnet siskin-24 dunlin godwit-cargo
HSET bike:wren-2 name "Wren 2" type gravel price 1349.00 stock 4
HSET bike:plover name "Plover" type road price 1599.00 stock 2
HSET bike:linnet name "Linnet" type city price 899.00 stock 7
HSET bike:siskin-24 name "Siskin 24" type kids price 549.00 stock 5
HSET bike:dunlin name "Dunlin" type mountain price 1849.00 stock 1
HSET bike:godwit-cargo name "Godwit cargo" type cargo price 2899.00 stock 1
SET config:opening-hours '{"mon":"closed","tue-fri":"08:30-18:00","sat":"09:00-16:00","sun":"closed"}'
SET config:labour-rate 60.00
HSET stats:repairs:2026-10 done 118 revenue 6284.50 average_minutes 74
HSET stats:repairs:2026-11 done 104 revenue 5712.00 average_minutes 71
HSET stats:repairs:2026-12 done 87 revenue 4930.40 average_minutes 69
RPUSH notify:outbox '{"to":"mara.okafor@example.com","template":"ready_for_pickup","order":4817}' '{"to":"tom.becker@example.com","template":"receipt","order":4820}' '{"to":"lena.novak@example.com","template":"receipt","order":4823}' '{"to":"ines.laurent@example.org","template":"waiting_parts","order":4819}' '{"to":"dev.patel@example.net","template":"booking_confirmed","order":4818}'
SET lock:order:6097 jo EX 7200
SET lock:order:6099 kofi EX 5400
SET counter:orders 6101
SET feature:online-booking on
RPUSH waitlist:fitting "Aiko Sato" "Bram Ito" "Celia Varga"
ZADD rank:winter 60 "Mara Okafor" 157 "Dev Patel" 254 "Ines Laurent" 351 "Tom Becker" 448 "Ana Ruiz" 145 "Sam Whitfield" 242 "Lena Novak" 339 "Aiko Abbott" 436 "Bram Brandt" 133 "Celia Castillo" 230 "Dario Dunmore" 327 "Elif Eklund"
ZADD rank:spring 120.0 "Mara Okafor" 293.1 "Dev Patel" 466.2 "Ines Laurent" 639.3 "Tom Becker" 812.4 "Ana Ruiz" 985.5 "Sam Whitfield" 258.6 "Lena Novak" 431.7 "Aiko Abbott" 604.8 "Bram Brandt" 777.9 "Celia Castillo" 950.0 "Dario Dunmore" 223.1 "Elif Eklund" 396.2 "Felix Farrow" 569.3 "Greta Gallo" 742.4 "Hugo Haddad" 915.5 "Imani Ito" 188.6 "Jonas Jensen" 361.7 "Kiri Kowal" 534.8 "Luca Lindqvist" 707.9 "Maeve Moreau" 880.0 "Nico Nakamura" 153.1 "Odile O'Brien" 326.2 "Priya Pereira" 499.3 "Quinn Quist" 672.4 "Rosa Rahman" 845.5 "Theo Sato" 1018.6 "Yusuf Varga" 291.7 "Aiko Sato" 464.8 "Bram Ito" 637.9 "Celia Varga" 810.0 "Dario Quist" 983.1 "Elif Rahman" 256.2 "Felix Jensen" 429.3 "Greta Kowal" 602.4 "Hugo Moreau" 775.5 "Imani Pereira" 948.6 "Jonas Lindqvist" 221.7 "Kiri Nakamura"
EXPIRE rank:spring 532800
KEYS

wait "$server"
