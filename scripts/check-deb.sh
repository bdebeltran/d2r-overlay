#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
    printf 'Usage: bash scripts/check-deb.sh <package.deb> [screenshot.png]\n' >&2
    exit 2
fi
archive="$(realpath -- "$1")"
fixture=""
if [[ $# == 2 ]]; then fixture="$(realpath -- "$2")"; fi

work="$(mktemp -d)"
trap 'find "$work" -depth -delete' EXIT
stage="$work/extracted"
dpkg-deb --info "$archive"
dpkg-deb --extract "$archive" "$stage"

commands="$stage/usr/bin"
bundle="$stage/usr/lib/stata-companion"
notice="$stage/usr/share/doc/stata-companion/THIRD-PARTY-NOTICES-rust-linux.txt"
if [[ -e "$notice" ]]; then test -s "$notice"; fi
cd "$work"
for command in stata-companion stata-capture stata-account stata-analyze; do
    "$commands/$command" --help > /dev/null
done
binaries=("$bundle/bin/stata-cli" "$bundle/bin/stata-account-transport")
if [[ -e "$commands/stata-companion-tauri" ]]; then
    [[ "$(readlink -f -- "$commands/stata-companion-tauri")" == "$bundle/bin/stata-overlay" ]]
    grep -q '^tauri [0-9]' "$notice"
    binaries+=("$bundle/bin/stata-overlay")
fi
for binary in "${binaries[@]}"; do
    if ldd "$binary" | grep -q 'not found'; then
        printf 'Unresolved shared library in %s\n' "$binary" >&2
        exit 1
    fi
done

/usr/bin/python3 -B - "$commands/stata-analyze" "$fixture" <<'PY'
import json
import struct
import subprocess
import sys
import zlib

command, fixture = sys.argv[1:]

def chunk(kind, payload):
    return (
        struct.pack(">I", len(payload)) + kind + payload
        + struct.pack(">I", zlib.crc32(kind + payload))
    )

width, height = 640, 480
png = b"\x89PNG\r\n\x1a\n" + chunk(
    b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
) + chunk(b"IDAT", zlib.compress(bytes((3 * width + 1) * height))) + chunk(b"IEND", b"")
result = subprocess.check_output([command, "analyze", "-"], input=png)
assert json.loads(result)["outcome"] == "no_tooltip", result

if fixture:
    result = subprocess.check_output([command, "analyze", fixture, "--listing-preview"])
    item = json.loads(result)
    assert item["outcome"] == "item" and item["listing_preview"]["width"] > 0
    print(f"Packaged analyzer recognized {item['item']['name']} and generated a listing preview.")

print("Extracted entry points and offline model inference passed outside the checkout.")
PY
