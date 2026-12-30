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


def test_hook_commands_are_gone(cli_env, capsys):
    with pytest.raises(SystemExit):
        main([*cli_env, "hook"])
