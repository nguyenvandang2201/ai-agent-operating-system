#!/usr/bin/env bash
# Private development services, all on 127.0.0.1 and ports 26000-26999:
#   scripts/services.sh start|stop|status|reset [pg] [nats] [temporal] [s3]
# Only processes started by this script (pid files in $AO_RUN) are ever stopped.
set -euo pipefail
cd "$(dirname "$0")/.."
. scripts/env.sh

cmd="${1:-status}"; shift || true
svcs=("$@"); [ ${#svcs[@]} -gt 0 ] || svcs=(pg nats temporal s3)

alive() { [ -f "$AO_RUN/$1.pid" ] && kill -0 "$(cat "$AO_RUN/$1.pid")" 2>/dev/null; }
# PostgreSQL refuses to run as root: give it a user namespace in which we are `nobody`.
as_user() { if [ "$(id -u)" = 0 ]; then unshare --user --map-user=65534 --map-group=65534 "$@"; else "$@"; fi; }
spawn() { local n=$1; shift; setsid nohup "$@" >"$AO_RUN/$n.log" 2>&1 </dev/null & echo $! >"$AO_RUN/$n.pid"; }
wait_port() { for _ in $(seq 150); do (exec 3<>"/dev/tcp/127.0.0.1/$2") 2>/dev/null && return 0; alive "$1" || break; sleep 0.2; done; echo "$1 did not start:"; tail -20 "$AO_RUN/$1.log"; return 1; }

start_pg() {
  local d="$AO_RUN/pgdata"
  if [ ! -f "$d/PG_VERSION" ]; then
    as_user initdb -D "$d" -U postgres -A trust -E UTF8 --locale=C.UTF-8 --no-sync >"$AO_RUN/initdb.log" 2>&1 || { cat "$AO_RUN/initdb.log"; return 1; }
    cat >>"$d/postgresql.conf" <<CONF
listen_addresses = '127.0.0.1'
port = $AO_PG_PORT
unix_socket_directories = '$AO_RUN'
max_connections = 120
shared_buffers = 192MB
work_mem = 4MB
max_wal_size = 1GB
CONF
  fi
  spawn pg "$(command -v bash)" -c '. scripts/env.sh; if [ "$(id -u)" = 0 ]; then exec unshare --user --map-user=65534 --map-group=65534 postgres -D "$1"; else exec postgres -D "$1"; fi' _ "$d"
  wait_port pg "$AO_PG_PORT" || return 1
  until pg_isready -q -h 127.0.0.1 -p "$AO_PG_PORT"; do sleep 0.2; done
  local q=(psql -h 127.0.0.1 -p "$AO_PG_PORT" -U postgres -qtA)
  # `ao` owns the schema; `ao_app` (created by the migrations) is what the services use.
  [ "$("${q[@]}" -c "select 1 from pg_roles where rolname='ao'")" = 1 ] || "${q[@]}" -c "create role ao login superuser password 'ao'"
  [ "$("${q[@]}" -c "select 1 from pg_database where datname='ao'")" = 1 ] || "${q[@]}" -c "create database ao owner ao"
}
start_nats() { spawn nats nats-server -a 127.0.0.1 -p "$AO_NATS_PORT" -m "$AO_NATS_HTTP_PORT" -js -sd "$AO_RUN/nats"; wait_port nats "$AO_NATS_PORT"; }
start_temporal() {
  spawn temporal temporal server start-dev --ip 127.0.0.1 --port "$AO_TEMPORAL_PORT" --ui-port "$AO_TEMPORAL_UI_PORT" \
    --http-port "$AO_TEMPORAL_HTTP_PORT" --metrics-port "$AO_TEMPORAL_METRICS_PORT" --db-filename "$AO_RUN/temporal.db" --log-level error \
    --dynamic-config-value limit.numPendingActivities.error=5000
  wait_port temporal "$AO_TEMPORAL_PORT" || return 1
  for _ in $(seq 100); do temporal operator cluster health --address "127.0.0.1:$AO_TEMPORAL_PORT" 2>/dev/null | grep -q SERVING && return 0; sleep 0.2; done
  echo "temporal is not serving"; return 1
}
start_s3() {
  mkdir -p "$AO_RUN/s3/agent-os"
  ROOT_ACCESS_KEY=ao-dev ROOT_SECRET_KEY=ao-dev-secret spawn s3 "$AO_TOOLS/versitygw" --port "127.0.0.1:$AO_S3_PORT" posix "$AO_RUN/s3"
  wait_port s3 "$AO_S3_PORT"
}
stop() {
  alive "$1" || { rm -f "$AO_RUN/$1.pid"; return 0; }
  local p; p=$(cat "$AO_RUN/$1.pid"); kill -"$([ "$1" = pg ] && echo INT || echo TERM)" "$p"
  for _ in $(seq 100); do kill -0 "$p" 2>/dev/null || { rm -f "$AO_RUN/$1.pid"; return 0; }; sleep 0.1; done
  kill -KILL "$p"; rm -f "$AO_RUN/$1.pid"
}

pids=()
for s in "${svcs[@]}"; do
  case "$cmd" in
    start) if alive "$s"; then echo "$s: already running"; else ( "start_$s" && echo "$s: started (pid $(cat "$AO_RUN/$s.pid"))" ) & pids+=($!); fi ;;
    stop) stop "$s"; echo "$s: stopped" ;;
    reset) stop "$s"; case "$s" in pg) rm -rf "$AO_RUN/pgdata";; nats) rm -rf "$AO_RUN/nats";; temporal) rm -f "$AO_RUN"/temporal.db*;; s3) rm -rf "$AO_RUN/s3";; esac; echo "$s: data removed" ;;
    status) if alive "$s"; then echo "$s: running, RSS $(ps -o rss= --pid "$(cat "$AO_RUN/$s.pid")" --ppid "$(cat "$AO_RUN/$s.pid")" | awk '{t+=$1} END{printf "%d MB", t/1024}')"; else echo "$s: stopped"; fi ;;
    *) echo "usage: $0 start|stop|status|reset [pg nats temporal s3]"; exit 2 ;;
  esac
done
rc=0; for p in "${pids[@]}"; do wait "$p" || rc=1; done; exit $rc
