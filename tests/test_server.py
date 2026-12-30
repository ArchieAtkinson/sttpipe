import io
import socket
import threading
import time
from contextlib import redirect_stderr
from types import SimpleNamespace

import pytest
from voice_bridge.server import Server, _Handler, send_command


class FakeDaemon:
    def __init__(self):
        self.state = "idle"
        self.current_tag = "prose"
        self.calls = []

    def _reply(self, **extra):
        return {"ok": True, "state": self.state, "tag": self.current_tag, **extra}

    def status(self):
        return self._reply()

    def session_toggle(self):
        self.calls.append("toggle")
        self.state = "recording" if self.state == "idle" else "idle"
        return self._reply()

    def end_paragraph(self):
        self.calls.append("end-paragraph")
        return self._reply()

    def tag(self, name):
        self.calls.append(f"tag:{name}")
        self.current_tag = name
        return self._reply()

    def marker(self):
        self.calls.append("marker")
        return self._reply(marker=1)


@pytest.fixture
def running(tmp_path):
    sock = tmp_path / "vb.sock"
    daemon = FakeDaemon()
    server = Server(sock, daemon)
    t = threading.Thread(target=server.serve_forever, daemon=True)
    t.start()
    yield sock, daemon
    server.shutdown()
    server.server_close()
    t.join(timeout=2)


def test_roundtrip(running):
    sock, daemon = running
    assert send_command(sock, "session-toggle") == {"ok": True, "state": "recording", "tag": "prose"}
    assert send_command(sock, "tag", tag="thought") == {"ok": True, "state": "recording", "tag": "thought"}
    assert send_command(sock, "marker") == {"ok": True, "state": "recording", "tag": "thought", "marker": 1}
    assert send_command(sock, "end-paragraph") == {"ok": True, "state": "recording", "tag": "thought"}
    assert daemon.calls == ["toggle", "tag:thought", "marker", "end-paragraph"]


def test_client_disconnect_before_reply_is_ignored():
    class Reader:
        def readline(self):
            return b'{"cmd": "status"}\n'

    class Writer:
        def write(self, _data):
            raise BrokenPipeError(32, "Broken pipe")

    handler = object.__new__(_Handler)
    handler.rfile = Reader()
    handler.wfile = Writer()
    handler.server = SimpleNamespace(daemon_obj=FakeDaemon())
    handler.handle()


def test_disconnect_during_slow_status_does_not_log_traceback(tmp_path):
    gate = threading.Event()
    entered = threading.Event()

    class SlowStatusDaemon(FakeDaemon):
        def status(self):
            entered.set()
            gate.wait(5)
            return self._reply()

    sock = tmp_path / "vb.sock"
    server = Server(sock, SlowStatusDaemon())
    stderr = io.StringIO()
    with redirect_stderr(stderr):
        t = threading.Thread(target=server.serve_forever, daemon=True)
        t.start()
        try:
            client = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            client.connect(str(sock))
            client.sendall(b'{"cmd": "status"}\n')
            assert entered.wait(2)
            client.close()
            gate.set()
            assert send_command(sock, "status") == {
                "ok": True,
                "state": "idle",
                "tag": "prose",
            }
        finally:
            gate.set()
            server.shutdown()
            server.server_close()
            t.join(timeout=2)
    assert "Broken pipe" not in stderr.getvalue()


def test_unknown_command(running):
    sock, _ = running
    assert send_command(sock, "bogus") == {"ok": False, "error": "unknown command: bogus"}


def test_requests_are_serialized(tmp_path):
    gate = threading.Event()
    entered = threading.Event()
    done = threading.Event()

    class SlowDaemon(FakeDaemon):
        def end_paragraph(self):
            entered.set()
            gate.wait(5)
            done.set()
            return self._reply()

    sock = tmp_path / "vb.sock"
    server = Server(sock, SlowDaemon())
    t = threading.Thread(target=server.serve_forever, daemon=True)
    t.start()
    try:
        first = threading.Thread(target=lambda: send_command(sock, "end-paragraph"), daemon=True)
        first.start()
        assert entered.wait(2)
        second = threading.Thread(target=lambda: send_command(sock, "status"), daemon=True)
        second.start()
        time.sleep(0.2)
        assert not done.is_set()
        assert second.is_alive()
        gate.set()
        first.join(2)
        second.join(2)
        assert not second.is_alive()
    finally:
        server.shutdown()
        server.server_close()
        t.join(timeout=2)


def test_stale_socket_file_is_replaced(tmp_path):
    sock = tmp_path / "vb.sock"
    sock.write_text("stale")
    server = Server(sock, FakeDaemon())
    t = threading.Thread(target=server.serve_forever, daemon=True)
    t.start()
    try:
        assert send_command(sock, "status") == {"ok": True, "state": "idle", "tag": "prose"}
    finally:
        server.shutdown()
        server.server_close()
        t.join(timeout=2)
