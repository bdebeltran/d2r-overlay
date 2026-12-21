#!/usr/bin/env bash
set -euo pipefail
umask 022

repo_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_dir"
architecture="$(dpkg --print-architecture)"
if [[ "$architecture" != amd64 ]]; then
    printf 'This package targets amd64. Found %s.\n' "$architecture" >&2
    exit 1
fi
version="${STATA_DEB_VERSION:-0.2.0~cosmic2}"
dpkg --validate-version "$version"

cargo_flags=()
with_tauri=false
notice_flags=()
while [[ $# != 0 ]]; do
    case "$1" in
        --offline) cargo_flags+=(--offline) ;;
        --with-tauri) with_tauri=true; notice_flags=(--with-tauri) ;;
        *) printf 'Usage: bash scripts/build-deb.sh [--offline] [--with-tauri]\n' >&2; exit 2 ;;
    esac
    shift
done

# Keep the package tooling independent of the developer's Cargo target overrides.
build_dir="$repo_dir/target/deb-build"
CARGO_TARGET_DIR="$build_dir" cargo build --locked --release "${cargo_flags[@]}" \
    --package stata-cli --package stata-client --bin stata-cli --bin stata-account-transport
if $with_tauri; then
    CARGO_TARGET_DIR="$build_dir" cargo build --locked --release "${cargo_flags[@]}" \
        --package stata-overlay --features custom-protocol
fi

output_dir="$repo_dir/target/packages"
install -d "$output_dir"
stage="$(mktemp -d "$output_dir/.stage.XXXXXX")"
trap 'rmdir "$stage" 2>/dev/null || find "$stage" -depth -delete' EXIT
chmod 0755 "$stage"
bundle="$stage/usr/lib/stata-companion"
install -d "$stage/DEBIAN" "$stage/usr/bin" "$bundle/bin" "$bundle/scripts" \
    "$bundle/assets/data" "$stage/usr/share/applications" \
    "$stage/usr/share/icons/hicolor/scalable/apps" "$stage/usr/share/doc/stata-companion"

install -m755 "$build_dir/release/stata-cli" "$build_dir/release/stata-account-transport" "$bundle/bin/"
install -m755 packaging/linux-launcher "$bundle/launch"
for command in stata-companion stata-capture stata-account stata-analyze; do
    ln -s ../lib/stata-companion/launch "$stage/usr/bin/$command"
done
tauri_depends=""
if $with_tauri; then
    install -m755 "$build_dir/release/stata-overlay" "$bundle/bin/"
    ln -s ../lib/stata-companion/bin/stata-overlay "$stage/usr/bin/stata-companion-tauri"
    tauri_depends=", libwebkit2gtk-4.1-0"
fi

# Copy only runtime sources and data. Test scripts, worktree state and credentials stay out.
install -m644 scripts/{capture-portal,capture_control,companion,listing_state,runtime_paths,stata-account,wayland_overlay}.py "$bundle/scripts/"
install -m644 ocr.onnx tooltip.onnx "$bundle/assets/"
install -m644 data/catalog-*.json "$bundle/assets/data/"
install -m644 packaging/stata-companion.desktop "$stage/usr/share/applications/"
install -m644 tauri/icons/stata.svg "$stage/usr/share/icons/hicolor/scalable/apps/stata-companion.svg"
install -m644 LICENSE THIRD-PARTY-NOTICES.md THIRD-PARTY-NOTICES-onnxruntime.txt "$stage/usr/share/doc/stata-companion/"
install -m644 packaging/README.Debian "$stage/usr/share/doc/stata-companion/"
install -m644 LICENSE "$stage/usr/share/doc/stata-companion/copyright"
/usr/bin/python3 -B scripts/linux-crate-notices.py "${notice_flags[@]}" \
    "$stage/usr/share/doc/stata-companion/THIRD-PARTY-NOTICES-rust-linux.txt"

installed_size="$(du -sk "$stage/usr" | cut -f1)"
cat > "$stage/DEBIAN/control" <<CONTROL
Package: stata-companion
Version: $version
Architecture: $architecture
Section: games
Priority: optional
Maintainer: Local package builder <local@localhost>
Installed-Size: $installed_size
Depends: python3, python3-gi, gir1.2-gtk-3.0, gir1.2-gstreamer-1.0, gir1.2-secret-1,
 gstreamer1.0-pipewire, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good,
 libc6 (>= 2.39), libgcc-s1, libstdc++6, libssl3t64, ca-certificates$tauri_depends
Recommends: gir1.2-gtklayershell-0.1, python3-gi-cairo, xdg-desktop-portal
Description: Diablo II item recognition companion for Pop!_OS
 Recognize item tooltips locally, look up values, and optionally show an
 input-transparent item panel on a compatible Wayland desktop.
CONTROL

archive="stata-companion_${version}_${architecture}.deb"
dpkg-deb --root-owner-group --build "$stage" "$output_dir/$archive"
(
    cd "$output_dir"
    sha256sum "$archive" > "$archive.sha256"
)
printf 'Built %s/%s\n' "$output_dir" "$archive"
