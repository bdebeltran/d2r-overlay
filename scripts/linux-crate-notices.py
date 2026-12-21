#!/usr/bin/python3
"""Collect Rust crate notices for the Linux binaries included in a package."""

import argparse
import os
from pathlib import Path
import subprocess
import tomllib


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--with-tauri", action="store_true")
    args = parser.parse_args()

    target = "x86_64-unknown-linux-gnu"
    packages = ["-p", "stata-cli", "-p", "stata-client"]
    if args.with_tauri:
        packages += ["-p", "stata-overlay", "--features", "stata-overlay/custom-protocol"]
    tree = subprocess.check_output([
        "cargo", "tree", "--locked", "--offline", "--target", target, *packages,
        "--edges", "normal,no-proc-macro", "--prefix", "none", "--format", "{p}|{l}|{r}",
    ], text=True)
    linked = {}
    for line in tree.splitlines():
        if not line.strip():
            continue
        identity, license_id, repository = line.split("|", 2)
        parts = identity.split()
        if len(parts) != 2:  # Workspace packages include their checkout path.
            continue
        name, version = parts
        linked[name, version.removeprefix("v")] = license_id, repository.removesuffix(" (*)")
    cargo_home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo")
    sources = cargo_home / "registry/src"

    with args.output.open("w", encoding="utf-8") as output:
        print("Rust crate notices for Stata.gg Companion on Linux (amd64)", file=output)
        for (name, version), (license_id, repository) in sorted(linked.items()):
            root = next(iter(sorted(sources.glob(f"*/{name}-{version}"))), None)
            if root is None:
                raise RuntimeError(f"Cannot find the cached source for {name} {version}")
            with (root / "Cargo.toml").open("rb") as manifest:
                license_file = tomllib.load(manifest)["package"].get("license-file")
            source = repository or f"https://crates.io/crates/{name}/{version}"
            print(f"\n{'=' * 72}\n{name} {version}\n{source}", file=output)
            print(f"License declared by the crate: {license_id or 'see license file'}", file=output)
            notices = {
                path for path in root.iterdir()
                if path.is_file() and path.name.upper().startswith(("LICENSE", "COPYING", "COPYRIGHT", "NOTICE", "UNLICENSE"))
            }
            if license_file:
                notices.add(root / license_file)
            for path in sorted(notices):
                print(f"\n{path.name}\n{path.read_text(encoding='utf-8', errors='replace')}", file=output)
            if not notices:
                print("The crate archive has no standalone notice file. See the source above.", file=output)


if __name__ == "__main__":
    main()
