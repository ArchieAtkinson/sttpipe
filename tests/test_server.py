import threading
import pytest
from voice_bridge.server import Server, send_command


class FakeDaemon:
    def __init__(self):
        self.mode = "prose"
        self.calls = []

    def status(self):
        return {"ok": True, "mode": self.mode}

    def mode_toggle(self):
        self.calls.append("toggle")
        self.mode = "command" if self.mode == "prose" else "prose"
        return self.status()

    def talk_press(self):
        self.calls.append("press")
        return self.status()

    def talk_release(self):
        self.calls.append("release")
        return self.status()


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
    assert send_command(sock, "mode-toggle") == {"ok": True, "mode": "command"}
    assert send_command(sock, "talk-press") == {"ok": True, "mode": "command"}
    assert daemon.calls == ["toggle", "press"]


def test_unknown_command(running):
    sock, _ = running
    assert send_command(sock, "bogus") == {"ok": False, "error": "unknown command: bogus"}


def test_stale_socket_file_is_replaced(tmp_path):
    sock = tmp_path / "vb.sock"
    sock.write_text("stale")
    server = Server(sock, FakeDaemon())
    t = threading.Thread(target=server.serve_forever, daemon=True)
    t.start()
    try:
        assert send_command(sock, "status") == {"ok": True, "mode": "prose"}
    finally:
        server.shutdown()
        server.server_close()
        t.join(timeout=2)
