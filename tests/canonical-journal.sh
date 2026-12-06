#!/bin/sh
# Client only. Start no server; use a new, explicitly authorized fixture.
set -eu
cd "$(dirname "$0")/.."
name=store::journal::canonical::canonical_fixture_journal
phases=single
case "${1:-}" in
    --editor)
        shift
        name=ui::offline_editor_test::sync::canonical::canonical_native_lf_roundtrip
        phases='first submit retry confirmed'
        : "${NODUS_OFFLINE_TEST_WAYLAND:?provide the absolute socket of the private Wayland compositor}"
        case "$NODUS_OFFLINE_TEST_WAYLAND" in /*) ;; *) exit 2 ;; esac
        test -S "$NODUS_OFFLINE_TEST_WAYLAND"
        export WAYLAND_DISPLAY="$NODUS_OFFLINE_TEST_WAYLAND"
        unset DISPLAY WAYLAND_SOCKET
        ;;
    --chooser|--drive-chooser)
        if [ "$1" = --drive-chooser ]; then
            export NODUS_CHOOSER_DRIVE_ACTIONS=1
        fi
        shift
        name=store::journal::chooser_fixture::canonical_native_chooser
        : "${NODUS_CHOOSER_PRIVATE_WAYLAND:?provide the absolute socket of the private Wayland compositor}"
        case "$NODUS_CHOOSER_PRIVATE_WAYLAND" in /*) ;; *) exit 2 ;; esac
        test -S "$NODUS_CHOOSER_PRIVATE_WAYLAND"
        export WAYLAND_DISPLAY="$NODUS_CHOOSER_PRIVATE_WAYLAND"
        unset DISPLAY WAYLAND_SOCKET
        ;;
esac
if [ "$#" -ne 3 ]; then
    printf '%s\n' 'Usage: sh tests/canonical-journal.sh [--editor|--chooser|--drive-chooser] PREBUILT_TEST_BINARY FRESH_FIXTURE_DIR FIXTURE_ID' >&2
    exit 2
fi
binary="$1"
case "$binary" in /*) ;; *) binary="$PWD/$binary" ;; esac
test -x "$binary"
"$binary" --ignored --exact "$name" --list | grep -Fx "$name: test" >/dev/null
case "$2" in /*) ;; *) exit 2 ;; esac
test -S "$2/control.sock"
base=$(mktemp -d "$PWD/target/journal-canonical.XXXXXX")
mkdir -m 700 "$base/home" "$base/config" "$base/data" "$base/runtime" "$base/cache" "$base/state"
export NODUS_F_FIXTURE_DIR="$2" NODUS_JOURNAL_FIXTURE_ID="$3" NODUS_F_LOCAL_DIR="$base"
export HOME="$base/home" XDG_CONFIG_HOME="$base/config" XDG_DATA_HOME="$base/data"
export XDG_RUNTIME_DIR="$base/runtime" XDG_CACHE_HOME="$base/cache" XDG_STATE_HOME="$base/state"
timeout 540 dbus-run-session -- sh -eu -c '
    printf "%s" "disposable synthetic keyring" | gnome-keyring-daemon --unlock --components=secrets >/dev/null
    for phase in $3; do
        NODUS_EDITOR_SYNC_PHASE="$phase" "$1" --ignored --exact "$2" --nocapture
    done
' sh "$binary" "$name" "$phases"
