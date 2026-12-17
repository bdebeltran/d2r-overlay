"""Durable duplicate protection for user-confirmed listing drafts."""

from contextlib import contextmanager
import hashlib
import hmac
import json
import math
import os
from pathlib import Path
import sqlite3
import stat
import subprocess
import time
import uuid

MAX_INPUT = 448 * 1024


def fingerprint(site, token, request):
    scope = hmac.digest(token.encode(), site.encode(), "sha256")
    # Ignore the crop and physical OCR coordinates. A second capture of the same
    # item should encounter the earlier attempt.
    item = request["parse"]
    stable = {key: item.get(key) for key in (
        "name", "rarity", "baseName", "requiredLevel", "damage", "defense",
        "speed", "maxSockets", "stats",
    )}
    value = json.dumps([request["economy"], stable], sort_keys=True).encode()
    return hmac.new(scope, value, hashlib.sha256).hexdigest()


@contextmanager
def journal():
    state_root = Path(os.environ.get("XDG_STATE_HOME") or (Path.home() / ".local/state"))
    directory = state_root / "gg.stata.overlay"
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    info = directory.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) & 0o077:
        raise RuntimeError("The listing state directory must be private and user-owned.")
    file = directory / "listings.sqlite3"
    fd = os.open(file, os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) & 0o077:
            raise RuntimeError("The listing state file must be private and user-owned.")
    finally:
        os.close(fd)
    db = sqlite3.connect(file, timeout=3)
    try:
        db.execute("PRAGMA synchronous=FULL")
        db.execute("""CREATE TABLE IF NOT EXISTS attempts (
            fingerprint TEXT PRIMARY KEY,
            key TEXT NOT NULL,
            status TEXT NOT NULL,
            retry_at INTEGER NOT NULL
        )""")
        yield db
    finally:
        db.close()


def submit(transport, site, token, request):
    identity = fingerprint(site, token, request)
    with journal() as db:
        with db:
            db.execute("BEGIN IMMEDIATE")
            row = db.execute(
                "SELECT key, status, retry_at FROM attempts WHERE fingerprint=?", (identity,)
            ).fetchone()
            if row is None:
                key = str(uuid.uuid4())
                db.execute("INSERT INTO attempts VALUES (?, ?, 'uncertain', 0)", (identity, key))
            else:
                key, status, retry_at = row
                if status in {"accepted", "uncertain"}:
                    return {"status": f"already_{status}"}
                remaining = math.ceil(retry_at - time.time())
                if remaining > 0:
                    return {"status": "throttled", "retry_after": remaining}
                db.execute(
                    "UPDATE attempts SET status='uncertain', retry_at=0 WHERE fingerprint=?",
                    (identity,),
                )

        # The marker commits before sending. Closing the app, a crash or an
        # unreadable reply leaves it in place for manual reconciliation.
        result = send_once(transport, site, token, {**request, "key": key})
        with db:
            status = result["status"]
            if status == "accepted":
                db.execute("UPDATE attempts SET status='accepted' WHERE fingerprint=?", (identity,))
            elif status == "rejected":
                db.execute("DELETE FROM attempts WHERE fingerprint=?", (identity,))
            elif status == "throttled":
                retry_at = math.ceil(time.time()) + result["retry_after"]
                db.execute(
                    "UPDATE attempts SET status='throttled', retry_at=? WHERE fingerprint=?",
                    (retry_at, identity),
                )
        return result


def send_once(transport, site, token, draft):
    try:
        result = subprocess.run(
            [transport, "draft", site],
            input=json.dumps({"token": token, "request": draft}),
            text=True, capture_output=True, timeout=35,
        )
        if result.returncode:
            return {"status": "uncertain"}
        body = json.loads(result.stdout)
        status = body.get("status")
        if status == "accepted" and isinstance(body.get("id"), str) and body["id"]:
            return body
        if status == "rejected" and type(body.get("http_status")) is int:
            return body
        if status == "throttled" and type(body.get("retry_after")) is int and body["retry_after"] > 0:
            return body
    except (OSError, ValueError, AttributeError, subprocess.TimeoutExpired):
        pass
    return {"status": "uncertain"}


def resolve(site, token, request):
    identity = fingerprint(site, token, request)
    with journal() as db, db:
        db.execute(
            "DELETE FROM attempts WHERE fingerprint=? AND status IN ('accepted', 'uncertain')",
            (identity,),
        )
    return {"status": "resolved"}
