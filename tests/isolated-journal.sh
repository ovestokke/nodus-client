#!/bin/sh
# Fresh disposable loopback TLS peer. No DBus, browser, or existing profile.
set -eu
cd "$(dirname "$0")/.."
peer=tests/isolated_journal.py
if [ "${1:-}" = --editor ] || [ "${1:-}" = --web-preflight ]; then
    : "${NODUS_OFFLINE_TEST_WAYLAND:?Set an absolute private Wayland socket}"
    case "$NODUS_OFFLINE_TEST_WAYLAND" in /*) ;; *) exit 2 ;; esac
    test -S "$NODUS_OFFLINE_TEST_WAYLAND"
    peer=tests/isolated_editor_peer.py
    export WAYLAND_DISPLAY="$NODUS_OFFLINE_TEST_WAYLAND"
    unset DISPLAY WAYLAND_SOCKET
fi
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/package-0-release}"
binary=$(cargo test --release --locked --offline -j 8 --no-run --message-format=json | python3 -c '
import json, os, sys
for line in sys.stdin:
    event = json.loads(line)
    if event.get("executable") and event["target"]["name"] == "nodus-desktop" and event["profile"]["test"]:
        print(os.path.abspath(event["executable"]))
')
test -x "$binary"
base=$(mktemp -d "$PWD/target/journal-isolated.XXXXXX")
# Make a one-use CA and a leaf for the loopback IP, without changing trust stores.
openssl req -x509 -newkey rsa:2048 -nodes -subj /CN=Nodus-journal-test-CA -days 1 \
    -keyout "$base/ca.key" -out "$base/ca.pem" >"$base/openssl.log" 2>&1
openssl req -newkey rsa:2048 -nodes -subj /CN=localhost \
    -keyout "$base/leaf.key" -out "$base/leaf.csr" >>"$base/openssl.log" 2>&1
printf '%s\n' 'subjectAltName=IP:127.0.0.1' 'extendedKeyUsage=serverAuth' >"$base/leaf.ext"
openssl x509 -req -in "$base/leaf.csr" -CA "$base/ca.pem" -CAkey "$base/ca.key" -CAcreateserial \
    -extfile "$base/leaf.ext" -days 1 -out "$base/leaf.pem" >>"$base/openssl.log" 2>&1
if [ "${1:-}" = --web-preflight ]; then
    touch "$base/web-preflight"
fi
python3 "$peer" "$base" &
server=$!
trap 'kill "$server" 2>/dev/null || true; wait "$server" 2>/dev/null || true' EXIT
for i in 1 2 3 4 5 6 7 8 9 10; do
    test ! -s "$base/origin" || break
    sleep .2
done
test -s "$base/origin"
if [ "${1:-}" = --web-preflight ]; then
    handoff="$base/handoff"
    mkdir -m 700 "$handoff"
    (
        umask 077
        cp "$base/ca.pem" "$handoff/ca.pem"
        python3 - "$base" "$handoff" <<'PY'
import json, sys
from pathlib import Path
base, handoff = map(Path, sys.argv[1:])
(handoff / "note.json").write_text(json.dumps(dict(
    origin=(base / "origin").read_text(), realmId="editor_fixture", noteId="lf-note", revision="2")))
(handoff / "pairing-code").write_text("ABCDE-FGHJK\n")
PY
    )
    sh tests/shared-web-editor.sh "$binary" "$handoff"
    test "$(head -n 1 "$base/http-count")" = 5
    test "$(head -n 1 "$base/attempts")" = 1
    test "$(head -n 1 "$base/mutations")" = 1
    test "$(head -n 1 "$base/revision")" = 3
    printf '%s\n' 'Loopback positive preflight: five calls, one PATCH/mutation, revision 3.'
elif [ "${1:-}" = --editor ]; then
    mkdir -m 700 "$base/home" "$base/config" "$base/data" "$base/runtime"
    export HOME="$base/home" XDG_CONFIG_HOME="$base/config" XDG_DATA_HOME="$base/data" XDG_RUNTIME_DIR="$base/runtime"
    export NODUS_JOURNAL_TEST_DIR="$base"
    timeout 45 dbus-run-session -- sh -eu -c '
        printf "%s" "disposable synthetic keyring" | gnome-keyring-daemon --unlock --components=secrets >/dev/null
        for phase in first submit retry confirmed; do
            NODUS_EDITOR_SYNC_PHASE="$phase" "$1" --ignored --exact ui::offline_editor_test::sync::guarded_source_reconnect_exact_replay --nocapture
        done
    ' sh "$binary"
else
    env NODUS_JOURNAL_TEST_DIR="$base" DBUS_SESSION_BUS_ADDRESS="unix:path=$base/no-bus" \
        timeout 30 "$binary" --ignored --exact store::journal::tests::exact_replay_and_conflict
fi
