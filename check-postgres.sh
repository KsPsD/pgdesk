#!/bin/sh
# 임시 PostgreSQL 을 띄워 어댑터를 시험하고 지운다. Docker, openssl, python3 이 필요하다.
set -eu
cd "$(dirname "$0")"
image=${PGDESK_TEST_IMAGE:-postgres:16-alpine}
name=pgdesk-test-$$
work=$(mktemp -d)
trap 'docker rm -f "$name" >/dev/null 2>&1 || true; rm -rf "$work"' EXIT
trap 'exit 1' INT TERM

{
  openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 2 \
    -subj /CN=pgdesk-test-ca -keyout "$work/ca.key" -out "$work/ca.crt"
  openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes \
    -subj /CN=localhost -keyout "$work/server.key" -out "$work/server.csr"
  printf 'subjectAltName=DNS:localhost\nbasicConstraints=CA:FALSE\n' >"$work/ext"
  openssl x509 -req -in "$work/server.csr" -CA "$work/ca.crt" -CAkey "$work/ca.key" \
    -CAcreateserial -days 2 -extfile "$work/ext" -out "$work/server.crt"
} 2>/dev/null

docker create --name "$name" --memory 512m -e POSTGRES_PASSWORD=unused -p 127.0.0.1::5432 \
  "$image" sh -c 'chown postgres /tls/server.key && chmod 600 /tls/server.key &&
    exec docker-entrypoint.sh postgres -c ssl=on -c ssl_cert_file=/tls/server.crt -c ssl_key_file=/tls/server.key' \
  >/dev/null
mkdir "$work/tls"
cp "$work/server.crt" "$work/server.key" "$work/tls/"
docker cp "$work/tls" "$name:/tls" >/dev/null 2>&1
docker cp crates/postgres/tests/fixture.sql "$name:/docker-entrypoint-initdb.d/fixture.sql" >/dev/null 2>&1
docker start "$name" >/dev/null

# 초기화 중에는 소켓만 열리므로 TCP 로 확인한다.
tries=0
until docker exec "$name" pg_isready -q -h 127.0.0.1; do
  tries=$((tries + 1))
  [ "$tries" -lt 60 ] || { docker logs "$name" 2>&1 | tail -20; exit 1; }
  sleep 0.5
done
PGDESK_TEST_PORT=$(docker port "$name" 5432/tcp | sed 's/.*://')
export PGDESK_TEST_PORT PGDESK_TEST_CA="$work/ca.crt" PGDESK_CONFIG="$work/connections.json"
cat >"$PGDESK_CONFIG" <<J
{"test": {"host": "localhost", "port": $PGDESK_TEST_PORT, "dbname": "postgres", "user": "viewer",
  "ca_file": "$work/ca.crt", "password_command": ["printf", "viewer-pw"]}}
J
# ssh 자리에 두는 시험용 명령. `-W 주소:포트` 만 잇고 `down` 은 실패한다.
# `waking` 은 되살아나는 터널처럼 한 번 답 없이 끊고 11초 동안 거절한 뒤 이어진다.
mkdir "$work/bin"
cat >"$work/bin/ssh" <<'S'
#!/bin/sh
while [ "$1" != -- ]; do
  [ "$1" != -W ] || to=$2
  shift
done
if [ "$2" = waking ]; then
  [ -e "$0.woken" ] || { date +%s >"$0.woken"; exit 0; }
  [ $(($(date +%s) - $(cat "$0.woken"))) -ge 11 ] || exit 255
elif [ "$2" != box ]; then
  exit 255
fi
# 실제 SSH 처럼 보낸 것이 늦게 닿는다. 그 전에 이 프로세스를 죽이면 사라진다.
exec python3 -c '
import os, socket, sys, threading, time
server = socket.create_connection((sys.argv[1], int(sys.argv[2])))
def send():
    while data := os.read(0, 65536):
        time.sleep(0.05)
        server.sendall(data)
    server.shutdown(socket.SHUT_WR)
threading.Thread(target=send, daemon=True).start()
while data := server.recv(65536):
    os.write(1, data)
' "${to%:*}" "${to##*:}"
S
chmod +x "$work/bin/ssh"
PATH="$work/bin:$PATH" cargo test -p pgdesk-postgres --test live -- --ignored
# CLI 를 거친 전체 경로. 기록은 임시 폴더에 남긴다
mkdir -p "$work/.config/pgdesk"
cargo build -q -p pgdesk-agent
HOME="$work" target/debug/pgdesk --connection test browse app people --max-rows 1
grep -q people "$work/.config/pgdesk/agent-log.jsonl"
