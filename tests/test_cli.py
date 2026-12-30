import io
import stat
import sys
import threading

import pytest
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


def test_hook_prints_daemon_text(cli_env, monkeypatch, capsys):
    monkeypatch.setattr(sys, "stdin", io.StringIO("hello there"))
    assert main([*cli_env, "hook"]) == 0
    assert capsys.readouterr().out == "<hello there>"


def test_hook_falls_back_to_original_without_daemon(tmp_path, monkeypatch, capsys):
    cfg = tmp_path / "config.toml"
    cfg.write_text(f'socket_path = "{tmp_path / "nope.sock"}"\n', encoding="utf-8")
    monkeypatch.setattr(sys, "stdin", io.StringIO("unchanged text"))
    assert main(["--config", str(cfg), "hook"]) == 0
    assert capsys.readouterr().out == "unchanged text"


def test_install_hook_writes_wrapper_and_refuses_foreign_hook(tmp_path, monkeypatch, capsys):
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "data"))
    hook = tmp_path / "data" / "com.pais.handy" / "hooks" / "transcription"
    assert main(["install-hook"]) == 0
    assert hook.is_file()
    assert stat.S_IMODE(hook.stat().st_mode) == 0o755
    content = hook.read_text(encoding="utf-8")
    assert content.startswith("#!/bin/sh\n")
    assert f'exec "{sys.executable}" -m voice_bridge hook' in content

    hook.write_text("#!/bin/sh\necho foreign\n", encoding="utf-8")
    assert main(["install-hook"]) == 1
    assert hook.read_text(encoding="utf-8") == "#!/bin/sh\necho foreign\n"
    assert main(["install-hook", "--force"]) == 0
    assert "-m voice_bridge hook" in hook.read_text(encoding="utf-8")
