#!/bin/sh
# Explicit test-binary-only client; does not start or manage the authorized origin.
set -eu
cd "$(dirname "$0")/.."
if [ "$#" -ne 2 ]; then
    printf '%s\n' 'Usage: NODUS_OFFLINE_TEST_WAYLAND=/absolute/private/socket sh tests/shared-web-editor.sh PREBUILT_TEST_BINARY PRIVATE_HANDOFF_DIR' >&2
    exit 2
fi
binary="$1"
case "$binary" in /*) ;; *) binary="$PWD/$binary" ;; esac
case "$2" in /*) ;; *) exit 2 ;; esac
: "${NODUS_OFFLINE_TEST_WAYLAND:?set the absolute private Wayland socket}"
case "$NODUS_OFFLINE_TEST_WAYLAND" in /*) ;; *) exit 2 ;; esac
test -S "$NODUS_OFFLINE_TEST_WAYLAND"
export WAYLAND_DISPLAY="$NODUS_OFFLINE_TEST_WAYLAND"
unset DISPLAY WAYLAND_SOCKET
name=ui::offline_editor_test::sync::web::designated_web_note_positive_save
"$binary" --ignored --exact "$name" --list | grep -Fx "$name: test" >/dev/null
run=$(mktemp -d "$PWD/target/web-editor.XXXXXX")
mkdir -m 700 "$run/home" "$run/config" "$run/data" "$run/runtime" "$run/cache" "$run/state"
export NODUS_WEB_EDITOR_HANDOFF="$2" NODUS_WEB_EDITOR_RUN="$run"
export HOME="$run/home" XDG_CONFIG_HOME="$run/config" XDG_DATA_HOME="$run/data"
export XDG_RUNTIME_DIR="$run/runtime" XDG_CACHE_HOME="$run/cache" XDG_STATE_HOME="$run/state"
printf 'Private client result directory: %s\n' "$run"
timeout 100 dbus-run-session -- sh -eu -c '
    printf "%s" "disposable synthetic keyring" | gnome-keyring-daemon --unlock --components=secrets >/dev/null
    for phase in offline submit; do
        NODUS_EDITOR_SYNC_PHASE="$phase" "$1" --ignored --exact "$2" --nocapture
    done
' sh "$binary" "$name"
