import signal
import subprocess
import pytest
from voice_bridge.audio import PwCatCapture


class FakeProc:
    def __init__(self, hang=False):
        self.signals = []
        self.killed = False
        self.hang = hang
        self.waits = []

    def send_signal(self, sig):
        self.signals.append(sig)

    def wait(self, timeout=None):
        self.waits.append(timeout)
        if self.hang and len([w for w in self.waits if w is not None]) == 1:
            raise subprocess.TimeoutExpired("pw-cat", timeout)
        return 0

    def kill(self):
        self.killed = True


def test_start_stop_roundtrip(tmp_path):
    calls = []
    proc = FakeProc()
    cap = PwCatCapture(["pw-cat", "--record"], tmp_path / "cmd.wav", popen=lambda argv, **kw: calls.append(argv) or proc)
    cap.start()
    assert cap.stop() == tmp_path / "cmd.wav"
    assert calls == [["pw-cat", "--record", str(tmp_path / "cmd.wav")]]
    assert proc.signals == [signal.SIGINT]


def test_stop_kills_on_timeout(tmp_path):
    proc = FakeProc(hang=True)
    cap = PwCatCapture(["pw-cat"], tmp_path / "cmd.wav", popen=lambda argv, **kw: proc)
    cap.start()
    cap.stop()
    assert proc.killed is True


def test_cancel_kills_and_unlinks(tmp_path):
    path = tmp_path / "cmd.wav"
    path.write_bytes(b"x")
    proc = FakeProc(hang=True)
    cap = PwCatCapture(["pw-cat"], path, popen=lambda argv, **kw: proc)
    cap.start()
    cap.cancel()
    assert proc.killed is True and not path.exists()
    cap.cancel()  # idempotent when idle
