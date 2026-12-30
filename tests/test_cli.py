import subprocess
import sys
import threading
from pathlib import Path

import pytest
from voice_bridge import cli
from voice_bridge.cli import main
from voice_bridge.server import Server
from test_server import FakeDaemon


@pytest.fixture
def cli_env(tmp_path):
    sock = tmp_path / "vb.sock"
    cfg = tmp_path / "config.toml"
    cfg.write_text(f'socket_path = "{sock}"\n', encoding="utf-8")
    server = Server(sock, FakeDaemon())
    t = threading.Thread(target=server.serve_forever, daemon=True)
    t.start()
    yield ["--config", str(cfg)]
    server.shutdown()
    server.server_close()
    t.join(timeout=2)


def test_status_prints_state_and_tag(cli_env, capsys):
    assert main([*cli_env, "status"]) == 0
    assert capsys.readouterr().out.strip() == "idle prose"


def test_session_toggle_and_tag_roundtrip(cli_env, capsys):
    assert main([*cli_env, "session-toggle"]) == 0
    assert main([*cli_env, "tag", "thought"]) == 0
    assert main([*cli_env, "status"]) == 0
    assert capsys.readouterr().out.strip().splitlines()[-1] == "recording thought"


def test_connection_error_returns_one(tmp_path, capsys):
    cfg = tmp_path / "config.toml"
    cfg.write_text(f'socket_path = "{tmp_path / "nope.sock"}"\n', encoding="utf-8")
    assert main(["--config", str(cfg), "status"]) == 1
    assert "voice-bridge:" in capsys.readouterr().err


def test_overlay_runs_with_loaded_config(tmp_path, monkeypatch):
    from voice_bridge import overlay

    cfg = tmp_path / "config.toml"
    cfg.write_text('overlay_binds = [{ keys = "Ctrl+O", label = "overlay" }]\n', encoding="utf-8")
    seen = []
    monkeypatch.setattr(overlay, "run_overlay", lambda config: seen.append(config) or 0)
    assert main(["--config", str(cfg), "overlay"]) == 0
    assert seen[0].overlay_binds == (("Ctrl+O", "overlay"),)


def test_overlay_dependency_error_is_reported(tmp_path, monkeypatch, capsys):
    from voice_bridge import overlay

    def unavailable(_config):
        raise overlay.OverlayUnavailable("overlay needs GTK4")

    monkeypatch.setattr(overlay, "run_overlay", unavailable)
    assert main(["--config", str(tmp_path / "missing.toml"), "overlay"]) == 1
    assert "voice-bridge: overlay needs GTK4" in capsys.readouterr().err


def test_serve_overlay_flag_is_passed_through(tmp_path, monkeypatch):
    cfg = tmp_path / "config.toml"
    cfg.write_text("", encoding="utf-8")
    seen = {}

    def fake_serve(config, *, overlay, config_path):
        seen.update(overlay=overlay, config_path=config_path)
        return 0

    monkeypatch.setattr(cli, "_serve", fake_serve)
    assert main(["--config", str(cfg), "serve", "--overlay"]) == 0
    assert seen == {"overlay": True, "config_path": cfg}


def test_overlay_child_command_uses_current_interpreter():
    assert cli._overlay_command(None) == [sys.executable, "-m", "voice_bridge", "overlay"]
    assert cli._overlay_command(Path("/tmp/vb.toml")) == [
        sys.executable,
        "-m",
        "voice_bridge",
        "--config",
        "/tmp/vb.toml",
        "overlay",
    ]


class FakeProcess:
    def __init__(self, hang=False):
        self.returncode = None
        self.hang = hang
        self.terminated = False
        self.killed = False
        self.wait_calls = []

    def poll(self):
        return self.returncode

    def terminate(self):
        self.terminated = True

    def wait(self, timeout=None):
        self.wait_calls.append(timeout)
        if self.hang and self.returncode is None:
            raise subprocess.TimeoutExpired("overlay", timeout)
        self.returncode = 0
        return 0

    def kill(self):
        self.killed = True
        self.returncode = -9


def test_stop_overlay_terminates_and_waits():
    proc = FakeProcess()
    cli._stop_overlay(proc)
    assert proc.terminated
    assert proc.wait_calls == [2]
    assert not proc.killed


def test_stop_overlay_kills_after_timeout():
    proc = FakeProcess(hang=True)
    cli._stop_overlay(proc)
    assert proc.terminated
    assert proc.killed
    assert proc.wait_calls == [2, None]


def test_stop_overlay_leaves_exited_process_alone():
    proc = FakeProcess()
    proc.returncode = 0
    cli._stop_overlay(proc)
    assert not proc.terminated
    assert proc.wait_calls == []


def test_overlay_start_failure_does_not_stop_serve(tmp_path, monkeypatch, capsys):
    def fail(_command):
        raise OSError("no such executable")

    monkeypatch.setattr(cli.subprocess, "Popen", fail)
    assert cli._start_overlay(tmp_path / "config.toml") is None
    assert "overlay failed to start" in capsys.readouterr().err


def test_hook_commands_are_gone(cli_env, capsys):
    with pytest.raises(SystemExit):
        main([*cli_env, "hook"])
