from __future__ import annotations

import json
import os
import socket
import socketserver
from pathlib import Path
from typing import Any

COMMANDS = {
    "session-toggle": "session_toggle",
    "end-paragraph": "end_paragraph",
    "marker": "marker",
    "status": "status",
}


def dispatch(daemon: Any, request: Any) -> dict[str, Any]:
    cmd = request.get("cmd") if isinstance(request, dict) else None
    if cmd == "tag":
        return daemon.tag(str(request.get("tag", "")))
    method = COMMANDS.get(cmd) if isinstance(cmd, str) else None
    if method is None:
        return {"ok": False, "error": f"unknown command: {cmd}"}
    return getattr(daemon, method)()


class _Handler(socketserver.StreamRequestHandler):
    def handle(self) -> None:
        try:
            line = self.rfile.readline()
        except (BrokenPipeError, ConnectionResetError):
            return
        if not line:
            return
        try:
            request = json.loads(line)
            reply = dispatch(self.server.daemon_obj, request)  # type: ignore[attr-defined]
        except Exception as exc:
            reply = {"ok": False, "error": str(exc)}
        try:
            self.wfile.write((json.dumps(reply) + "\n").encode("utf-8"))
        except (BrokenPipeError, ConnectionResetError):
            pass


class Server(socketserver.UnixStreamServer):
    allow_reuse_address = True

    def __init__(self, socket_path: Path, daemon: Any) -> None:
        self.socket_path = Path(socket_path)
        self.daemon_obj = daemon
        self.socket_path.unlink(missing_ok=True)
        super().__init__(str(self.socket_path), _Handler)

    def server_activate(self) -> None:
        super().server_activate()
        try:
            os.chmod(self.socket_path, 0o600)
        except OSError:
            pass


def send_command(socket_path: Path, command: str, timeout: float = 15.0, **fields: Any) -> dict[str, Any]:
    request = {"cmd": command, **fields}
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(timeout)
        sock.connect(str(socket_path))
        sock.sendall((json.dumps(request) + "\n").encode("utf-8"))
        chunks = bytearray()
        while not chunks.endswith(b"\n"):
            data = sock.recv(65536)
            if not data:
                break
            chunks += data
    text = chunks.decode("utf-8").strip()
    if not text:
        raise OSError("daemon closed the connection without a reply")
    return json.loads(text.splitlines()[0])
