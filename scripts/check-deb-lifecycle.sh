#!/usr/bin/env bash
# Exercise the installed package in a disposable Ubuntu 24.04 Docker container.
set -euo pipefail

if [[ $# != 2 ]]; then
    printf 'Usage: bash scripts/check-deb-lifecycle.sh <older.deb> <newer.deb>\n' >&2
    exit 2
fi

old="$(realpath -- "$1")"
new="$(realpath -- "$2")"
old_version="$(dpkg-deb --field "$old" Version)"
new_version="$(dpkg-deb --field "$new" Version)"
for package in "$old" "$new"; do
    if [[ "$(dpkg-deb --field "$package" Package)" != stata-companion ]]; then
        printf 'Expected a stata-companion package: %s\n' "$package" >&2
        exit 2
    fi
done
dpkg --compare-versions "$old_version" lt "$new_version"

image="${STATA_TEST_IMAGE:-ubuntu:24.04}"
docker run --rm -i --platform linux/amd64 \
    --mount "type=bind,source=$old,target=/release/older.deb,readonly" \
    --mount "type=bind,source=$new,target=/release/newer.deb,readonly" \
    --env DEBIAN_FRONTEND=noninteractive --env "OLD_VERSION=$old_version" \
    --env "NEW_VERSION=$new_version" "$image" bash -es <<'CONTAINER'
set -euo pipefail

apt_quiet() {
    local log
    log="$(mktemp)"
    if ! apt-get -y -o Dpkg::Use-Pty=0 "$@" >"$log" 2>&1; then
        tail -100 "$log" >&2
        return 1
    fi
}

apt_quiet update
apt_quiet install /release/older.deb xvfb xauth
test_root="$(mktemp -d)"
cd "$test_root"
export XDG_STATE_HOME="$test_root/state"
export XDG_RUNTIME_DIR="$test_root/runtime"
mkdir -m 700 "$XDG_RUNTIME_DIR"
mkdir -p "$XDG_STATE_HOME/gg.stata.overlay"
marker="$XDG_STATE_HOME/gg.stata.overlay/lifecycle-marker"
printf 'synthetic state for the package lifecycle test\n' > "$marker"
marker_hash="$(sha256sum "$marker")"

/usr/bin/python3 -B - <<'PY'
from pathlib import Path
import struct
import zlib

def chunk(kind, payload):
    return (
        struct.pack(">I", len(payload)) + kind + payload
        + struct.pack(">I", zlib.crc32(kind + payload))
    )

width, height = 640, 480
png = b"\x89PNG\r\n\x1a\n" + chunk(
    b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
) + chunk(b"IDAT", zlib.compress(bytes((3 * width + 1) * height))) + chunk(b"IEND", b"")
Path("blank.png").write_bytes(png)
PY

check_package() {
    local version="$1" archive="$2" expected actual
    test "$(dpkg-query -W -f='${Version}' stata-companion)" = "$version"
    expected="$(dpkg-deb --fsys-tarfile "$archive" |
        tar -xOf - ./usr/lib/stata-companion/scripts/companion.py | sha256sum)"
    actual="$(sha256sum < /usr/lib/stata-companion/scripts/companion.py)"
    test "$actual" = "$expected"
    test "$(sha256sum "$marker")" = "$marker_hash"
    for command in stata-companion stata-account stata-capture stata-analyze; do
        "$command" --help >/dev/null
    done
    if dpkg-deb --field "$archive" Depends | grep -q libwebkit2gtk-4.1-0; then
        test "$(readlink -f /usr/bin/stata-companion-tauri)" = /usr/lib/stata-companion/bin/stata-overlay
        test -x /usr/lib/stata-companion/bin/stata-overlay
        ! ldd /usr/lib/stata-companion/bin/stata-overlay | grep 'not found'
        # Some base images omit /usr/share/doc files at install time.
        dpkg-deb --fsys-tarfile "$archive" |
            tar -xOf - ./usr/share/doc/stata-companion/THIRD-PARTY-NOTICES-rust-linux.txt > "$test_root/tauri-notices.txt"
        grep -q '^tauri [0-9]' "$test_root/tauri-notices.txt"
    else
        ! command -v stata-companion-tauri >/dev/null
    fi
    stata-analyze analyze blank.png |
        /usr/bin/python3 -B -c 'import json,sys; assert json.load(sys.stdin)["outcome"] == "no_tooltip"'
    xvfb-run -a /usr/bin/python3 -B - <<'PY'
from pathlib import Path
import sys
sys.path.insert(0, "/usr/lib/stata-companion/scripts")

import gi
gi.require_version("Gst", "1.0")
gi.require_version("Secret", "1")
gi.require_version("GtkLayerShell", "0.1")
gi.require_foreign("cairo")
from gi.repository import Gst, GtkLayerShell, Secret

Gst.init(None)
for plugin in ("pipewiresrc", "videoconvert", "pngenc", "appsink"):
    assert Gst.ElementFactory.find(plugin) is not None, plugin

import companion
assert companion.Gtk.init_check()[0]
ui = companion.Companion(companion.DEFAULT_CLI)
assert ui.overlay is None, "Xvfb should exercise the companion-only fallback"
ui.window.show_all()
ui.analyze_file(Path("blank.png").resolve())
complete = []
def tick():
    if ui.child is not None:
        return True
    first = ui.result.get_children()[0]
    complete.append(first.get_text())
    ui.close()
    return False
companion.GLib.timeout_add(50, tick)
companion.GLib.timeout_add_seconds(12, lambda: (ui.close(), False)[1])
companion.Gtk.main()
assert complete == ["No tooltip found"], complete
PY
    printf 'Verified installed %s: entry points, dependencies, CPU inference and GTK fallback\n' "$version"
}

check_package "$OLD_VERSION" /release/older.deb
apt_quiet install /release/newer.deb
check_package "$NEW_VERSION" /release/newer.deb
apt_quiet install --allow-downgrades /release/older.deb
check_package "$OLD_VERSION" /release/older.deb
apt_quiet purge stata-companion
test "$(sha256sum "$marker")" = "$marker_hash"
for command in stata-companion stata-account stata-capture stata-analyze stata-companion-tauri; do
    ! command -v "$command" >/dev/null
done
test ! -e /usr/share/applications/stata-companion.desktop
printf 'Fresh install, upgrade, rollback and purge completed in the disposable Ubuntu container.\n'
CONTAINER
