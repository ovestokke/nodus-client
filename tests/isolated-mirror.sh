#!/bin/sh
# Fresh local bus, home, protected keyring, test CA and loopback server. No system changes.
set -eu
cd "$(dirname "$0")/.."
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/package-0-release}"
binary=$(cargo test --release --locked --offline --no-run --message-format=json | python3 -c '
import json, os, sys
for line in sys.stdin:
    event = json.loads(line)
    if event.get("executable") and event["target"]["name"] == "nodus-desktop" and event["profile"]["test"]:
        print(os.path.abspath(event["executable"]))
')
test -x "$binary"
base=$(mktemp -d "$PWD/target/mirror-isolated.XXXXXX")
mkdir -m 700 "$base/home" "$base/config" "$base/data" "$base/runtime"
export NODUS_F_LOCAL_DIR="$base" HOME="$base/home" XDG_CONFIG_HOME="$base/config" XDG_DATA_HOME="$base/data" XDG_RUNTIME_DIR="$base/runtime"
# Use the Cargo-reported executable so Cargo need not use the isolated HOME.
export binary
openssl req -x509 -newkey rsa:2048 -nodes -subj /CN=Nodus-local-test-CA -days 1 \
    -keyout "$base/ca.key" -out "$base/ca.pem" >"$base/openssl.log" 2>&1
openssl req -newkey rsa:2048 -nodes -subj /CN=localhost \
    -keyout "$base/leaf.key" -out "$base/leaf.csr" >>"$base/openssl.log" 2>&1
printf '%s\n' 'subjectAltName=IP:127.0.0.1' 'extendedKeyUsage=serverAuth' >"$base/leaf.ext"
openssl x509 -req -in "$base/leaf.csr" -CA "$base/ca.pem" -CAkey "$base/ca.key" -CAcreateserial \
    -extfile "$base/leaf.ext" -days 1 -out "$base/leaf.pem" >>"$base/openssl.log" 2>&1
python3 tests/isolated_mirror.py "$base" &
server=$!
trap 'kill "$server" 2>/dev/null || true' EXIT
for i in 1 2 3 4 5 6 7 8 9 10; do
    test ! -s "$base/origin" || break
    sleep .2
done
test -s "$base/origin"
timeout 45 dbus-run-session -- sh -eu -c '
    printf "%s" "disposable synthetic keyring" | gnome-keyring-daemon --unlock --components=secrets >/dev/null
    "$binary" --ignored --exact store::fixture_tests::isolated_https_and_keyring --nocapture
'
kill "$server"
wait "$server" || true
# New process, TLS listener terminated, and no Secret Service session used for reopen/search.
timeout 10 env DBUS_SESSION_BUS_ADDRESS="unix:path=$base/no-bus" "$binary" --ignored --exact store::fixture_tests::isolated_offline_reopen --nocapture
printf '%s\n' 'Isolated synthetic HTTPS, keyring, page resume, and offline reopen passed.'
