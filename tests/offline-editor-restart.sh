#!/bin/sh
# Two sequential OS processes, one fresh local profile. No server or keyring.
set -eu
cd "$(dirname "$0")/.."
if [ "$#" -ne 3 ]; then
    printf '%s\n' 'Usage: sh tests/offline-editor-restart.sh PREBUILT_TEST_BINARY PRIVATE_WAYLAND_SOCKET PRIVATE_NIRI_SOCKET' >&2
    exit 2
fi
binary="$1"
case "$binary" in /*) ;; *) binary="$PWD/$binary" ;; esac
test -x "$binary"
case "$2:$3" in /*:/*) ;; *) exit 2 ;; esac
test -S "$2" && test -S "$3" && test "$(dirname "$2")" = "$(dirname "$3")"
export NIRI_SOCKET="$3" WAYLAND_DISPLAY="$2" NODUS_OFFLINE_TEST_WAYLAND="$2"
unset DISPLAY WAYLAND_SOCKET
test "$(niri msg --json windows)" = '[]'
base=$(mktemp -d "$PWD/target/offline-process.XXXXXX")
export NODUS_OFFLINE_PROCESS_ROOT="$base"
for phase in first restart; do
    local_env="$base/$phase"
    mkdir -m 700 "$local_env" "$local_env/home" "$local_env/runtime"
    env HOME="$local_env/home" XDG_RUNTIME_DIR="$local_env/runtime" \
        XDG_CONFIG_HOME="$local_env/home" XDG_DATA_HOME="$local_env/home" \
        NODUS_OFFLINE_PROCESS_PHASE="$phase" timeout 25 dbus-run-session -- \
        "$binary" --ignored --exact ui::offline_editor_test::process::process_exit_and_restart --nocapture
    test "$(niri msg --json windows)" = '[]'
done
printf '%s\n' 'Both isolated editor processes exited successfully.'
