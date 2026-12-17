"""Locate local build artifacts and the packaged Linux executables."""

from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
ROOT = SCRIPTS.parent
PACKAGED = (ROOT / "assets").is_dir()


def runtime_binary(name):
    directory = ROOT / "bin" if PACKAGED else ROOT / "target/debug"
    return directory / name


def pairing_command():
    return "stata-account pair" if PACKAGED else "/usr/bin/python3 -B scripts/stata-account.py pair"
