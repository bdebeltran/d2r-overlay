#!/usr/bin/env bash
# Use the optional, locally unpacked overlay runtime when it is available.
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
runtime_dir="$script_dir/../target/overlay-runtime/usr"
for library_dir in "$runtime_dir"/lib/*; do
    typelib_dir="$library_dir/girepository-1.0"
    cairo_dir="$runtime_dir/lib/python3/dist-packages/gi"
    if [[ -f "$typelib_dir/GtkLayerShell-0.1.typelib" && -d "$cairo_dir" ]]; then
        export GI_TYPELIB_PATH="$typelib_dir${GI_TYPELIB_PATH:+:$GI_TYPELIB_PATH}"
        export LD_LIBRARY_PATH="$library_dir${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
        exec /usr/bin/python3 -B -c '
import gi
from pathlib import Path
import runpy
import sys

gi.__path__.append(sys.argv.pop(1))
script = sys.argv.pop(1)
sys.argv[0] = script
sys.path.insert(0, str(Path(script).parent))
runpy.run_path(script, run_name="__main__")
' "$cairo_dir" "$script_dir/companion.py" "$@"
    fi
done
exec /usr/bin/python3 -B "$script_dir/companion.py" "$@"
