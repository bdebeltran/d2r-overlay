"""User-scoped trigger for the COSMIC capture diagnostic."""

from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import socket
import stat
import struct
from threading import Event, Lock, Thread
import time

COMMAND = b"capture\n"
CREDENTIALS = struct.Struct("3i")
REPEAT_INTERVAL = 0.75


def socket_path():
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if not runtime or not Path(runtime).is_absolute():
        raise RuntimeError("Start capture in a desktop session with XDG_RUNTIME_DIR set")
    directory = Path(runtime) / "gg.stata.overlay"
    directory.mkdir(mode=0o700, exist_ok=True)
    metadata = directory.lstat()
    if (
        not stat.S_ISDIR(metadata.st_mode)
        or metadata.st_uid != os.getuid()
        or stat.S_IMODE(metadata.st_mode) != 0o700
    ):
        raise RuntimeError(f"Capture control directory must be private and user-owned: {directory}")
    return directory / "control.sock"


def send_trigger():
    path = socket_path()
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
        client.settimeout(1)
        try:
            client.connect(str(path))
        except (FileNotFoundError, ConnectionRefusedError) as error:
            raise RuntimeError("Capture is unavailable. Start the diagnostic in listen mode.") from error
        client.sendall(COMMAND)
        with client.makefile("rb") as reply:
            status = reply.readline(24)
    if status not in {b"accepted\n", b"busy\n", b"unarmed\n", b"repeat\n"}:
        raise RuntimeError("Invalid reply from capture receiver")
    return status.decode().strip()


class Receiver:
    def __init__(self):
        self._lock = Lock()
        self._stopping = Event()
        self._armed = False
        self._pending = False
        self._busy = False
        self._last_trigger = float("-inf")

    def arm(self):
        with self._lock:
            self._armed = True

    def _request(self):
        with self._lock:
            if not self._armed:
                return "unarmed"
            now = time.monotonic()
            elapsed = now - self._last_trigger
            self._last_trigger = now
            if self._pending or self._busy:
                return "busy"
            if elapsed < REPEAT_INTERVAL:
                return "repeat"
            self._pending = True
            return "accepted"

    def take(self):
        with self._lock:
            if not self._pending:
                return False
            self._pending = False
            self._busy = True
            return True

    def complete(self):
        with self._lock:
            self._busy = False

    def _serve(self, listener):
        while not self._stopping.is_set():
            try:
                client, _ = listener.accept()
            except TimeoutError:
                continue
            with client:
                client.settimeout(0.2)
                try:
                    raw = client.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, CREDENTIALS.size)
                    _, uid, _ = CREDENTIALS.unpack(raw)
                    if uid != os.getuid():
                        continue
                    with client.makefile("rb") as request:
                        command = request.readline(len(COMMAND) + 1)
                    reply = self._request() if command == COMMAND else "invalid"
                    client.sendall((reply + "\n").encode())
                except OSError:
                    continue

    @contextmanager
    def listen(self):
        path = socket_path()
        lock_fd = os.open(
            path.with_name("control.lock"), os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW, 0o600
        )
        try:
            try:
                fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise RuntimeError("A capture receiver is already running") from error
            try:
                stale = path.lstat()
            except FileNotFoundError:
                pass
            else:
                if not stat.S_ISSOCK(stale.st_mode) or stale.st_uid != os.getuid():
                    raise RuntimeError(f"Unexpected file at the capture socket path: {path}")
                # A listener using this lock cannot coexist with us. Verify the socket
                # is actually stale before replacing it.
                with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
                    probe.settimeout(0.2)
                    try:
                        probe.connect(str(path))
                    except ConnectionRefusedError:
                        path.unlink()
                    else:
                        raise RuntimeError("A capture receiver is already listening")
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as listener:
                listener.bind(str(path))
                try:
                    path.chmod(0o600)
                    listener.listen()
                    listener.settimeout(0.2)
                    thread = Thread(target=self._serve, args=(listener,), daemon=True)
                    thread.start()
                    try:
                        yield self
                    finally:
                        with self._lock:
                            self._armed = False
                            self._pending = False
                        self._stopping.set()
                        thread.join()
                finally:
                    path.unlink(missing_ok=True)
        finally:
            os.close(lock_fd)
