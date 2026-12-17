#!/usr/bin/python3
"""Manage the Linux companion's Stata.gg pairing in the desktop keyring."""

import argparse
from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
from urllib.parse import urlsplit

import gi

gi.require_version("Secret", "1")
from gi.repository import Gio, GLib, Secret

from capture_control import socket_path
from runtime_paths import runtime_binary
import listing_state

SITE = "https://stata.gg"
TRANSPORT = runtime_binary("stata-account-transport")


class Credentials:
    def __init__(self):
        self.schema = Secret.Schema.new(
            "gg.stata.overlay.Account", Secret.SchemaFlags.NONE,
            {"site": Secret.SchemaAttributeType.STRING},
        )
        self.attributes = {"site": SITE}
        service = Secret.Service.get_sync(Secret.ServiceFlags.NONE, None)
        collection = Secret.Collection.for_alias_sync(
            service, "default", Secret.CollectionFlags.NONE, None
        )
        if collection is None or collection.get_locked():
            raise RuntimeError("Unlock your default desktop keyring before using Stata.gg pairing.")

    def lookup(self):
        return Secret.password_lookup_sync(self.schema, self.attributes, None)

    def store(self, token):
        if not Secret.password_store_sync(
            self.schema, self.attributes, Secret.COLLECTION_DEFAULT,
            "Stata.gg Overlay", token, None,
        ):
            raise RuntimeError("The keyring did not confirm storing the credential.")

    def forget(self):
        if not Secret.password_clear_sync(self.schema, self.attributes, None):
            raise RuntimeError("The keyring did not confirm removing the credential.")


@contextmanager
def account_lock():
    lock_path = socket_path().with_name("account.lock")
    fd = os.open(lock_path, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise RuntimeError("Another account operation is already in progress.") from error
        yield
    finally:
        os.close(fd)


def revoke(transport, token):
    try:
        result = subprocess.run(
            [transport, "revoke", SITE], input=token, text=True,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=15,
        )
        return result.returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def pair(transport, credentials):
    if credentials.lookup() is not None:
        print("Already paired in the desktop keyring.")
        return
    with subprocess.Popen(
        [transport, "pair", SITE], stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, text=True,
    ) as worker:
        try:
            browser = json.loads(worker.stdout.readline())
            if browser.get("event") != "open_browser":
                raise RuntimeError("The pairing service did not issue a browser request.")
            url = browser["url"]
            target = urlsplit(url)
            if target.scheme != "https" or target.netloc != "stata.gg" or target.path != "/pair":
                raise RuntimeError("The pairing URL did not match Stata.gg.")
            print("Approve Stata.gg pairing in your browser. Ctrl+C cancels.", flush=True)
            if not Gio.AppInfo.launch_default_for_uri(url, None):
                raise RuntimeError("The system browser did not open. Check your default browser.")
            result = json.loads(worker.stdout.readline())
            if worker.wait(timeout=5) or result.get("event") != "paired" or not result.get("token"):
                raise RuntimeError("Pairing was not approved. Check the browser and try again.")
            token = result["token"]
            try:
                credentials.store(token)
            except (RuntimeError, GLib.Error) as error:
                if not revoke(transport, token):
                    raise RuntimeError(
                        "The keyring rejected the credential and remote revocation could not be confirmed. "
                        "Remove the pairing from your Stata.gg account."
                    ) from error
                raise RuntimeError("The keyring rejected the credential. The new pairing was revoked.") from error
        except json.JSONDecodeError as error:
            raise RuntimeError("Pairing did not complete. Check the browser or your connection.") from error
        finally:
            if worker.poll() is None:
                worker.terminate()
    print("Paired. Your credential is saved in the desktop keyring.")


def lookup(transport, credentials, command):
    token = credentials.lookup()
    if not token:
        print(json.dumps({"status": "signed_out"}))
        return
    request = json.loads(sys.stdin.read(65537))
    result = subprocess.run(
        [transport, command, SITE],
        input=json.dumps({"token": token, "request": request}), text=True,
        capture_output=True, timeout=12,
    )
    if result.returncode:
        raise RuntimeError("The Stata.gg lookup could not be completed.")
    print(json.dumps(json.loads(result.stdout)))


def listing_command(transport, credentials, command):
    token = credentials.lookup()
    if not token:
        return {"status": "signed_out"}
    data = sys.stdin.buffer.read(listing_state.MAX_INPUT + 1)
    if len(data) > listing_state.MAX_INPUT:
        raise RuntimeError("The listing draft exceeds the input limit.")
    request = json.loads(data)
    if command == "resolve-draft":
        return listing_state.resolve(SITE, token, request)
    if not transport.is_file():
        raise RuntimeError("Build the account transport before sending a draft.")
    return listing_state.submit(transport, SITE, token, request)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("status", "pair", "sign-out", "quote", "market", "currency", "draft", "resolve-draft"))
    parser.add_argument("--transport", type=Path, default=TRANSPORT)
    args = parser.parse_args()
    transport = args.transport.resolve()
    try:
        with account_lock():
            credentials = Credentials()
            if args.command == "status":
                print("Paired" if credentials.lookup() else "Signed out")
            elif args.command == "pair":
                if not transport.is_file():
                    raise RuntimeError(
                        "Build the account helper with "
                        "cargo build --locked -p stata-client --bin stata-account-transport"
                    )
                pair(transport, credentials)
            elif args.command in {"quote", "market", "currency"}:
                lookup(transport, credentials, args.command)
            elif args.command in {"draft", "resolve-draft"}:
                print(json.dumps(listing_command(transport, credentials, args.command)))
            else:
                token = credentials.lookup()
                if not token:
                    print("Already signed out.")
                    return 0
                credentials.forget()
                if not revoke(transport, token):
                    raise RuntimeError(
                        "Signed out locally. The server did not confirm revocation. "
                        "Remove the pairing from your Stata.gg account."
                    )
                print("Signed out and pairing revoked.")
    except KeyboardInterrupt:
        print("Canceled.", file=sys.stderr)
        return 130
    except GLib.Error:
        print("stata-account: desktop keyring or browser unavailable. Check your desktop session.", file=sys.stderr)
        return 1
    except (OSError, RuntimeError, subprocess.TimeoutExpired, ValueError, KeyError, TypeError, sqlite3.Error) as error:
        print(f"stata-account: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
