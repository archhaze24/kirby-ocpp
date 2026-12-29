#!/bin/sh
# Run a pair of OCPP 2.0.1 checks in each direction on loopback.
set -eu

checks=$(CDPATH='' cd "$(dirname "$0")" && pwd)
out=${1:-reports}
mkdir -p "$out"
server=
station=

stop() {
    if [ -n "$1" ]; then
        kill "$1" 2>/dev/null || true
        wait "$1" 2>/dev/null || true
    fi
}

trap 'stop "$station"; stop "$server"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP

start_server() {
    log=$1
    shift
    # Clear the previous address before the background process opens its log.
    : >"$log"
    kirby-csms --listen 127.0.0.1:0 --no-tui "$@" >>"$log" 2>&1 &
    server=$!
    attempts=0
    while [ "$attempts" -lt 100 ] && kill -0 "$server" 2>/dev/null; do
        url=$(awk '/^listening on ws:\/\/127\.0\.0\.1:[0-9]+$/ {print $3; exit}' "$log")
        if [ -n "$url" ]; then
            return
        fi
        attempts=$((attempts + 1))
        sleep 0.1
    done
    echo "The local CSMS did not start. See $log." >&2
    exit 2
}

status=0
start_server "$out/central.log"
kirby-ocpp --url "$url/ocpp" --id CP-CHECK --protocol ocpp2.0.1 --no-persist --no-tui \
    suite "$checks/csms/v201/TC_B_01_CSMS.toml" "$checks/csms/v201/TC_C_02_CSMS.toml" \
    --timeout 30 --junit "$out/csms.xml" --report "$out/csms.json" \
    --summary-md "$out/csms.md" --github-annotations || status=$?
stop "$server"
server=

start_server "$out/station-checks.log" \
    --script "$checks/station/v201/TC_B_06_CS.toml" \
    --script "$checks/station/v201/TC_B_07_CS.toml" --var station=CP-1 \
    --timeout 30 --junit "$out/station.xml" --report "$out/station.json" \
    --summary-md "$out/station.md" --github-annotations
kirby-ocpp --url "$url/ocpp" --id CP-1 --protocol ocpp2.0.1 --no-tui --no-persist \
    >"$out/station.log" 2>&1 &
station=$!
result=0
wait "$server" || result=$?
server=
grep -E '^(::(error|warning) |script |suite: |  FAIL )' "$out/station-checks.log" || true
if [ "$result" -gt "$status" ]; then
    status=$result
fi
exit "$status"
