import os
from voice_bridge.config import load_config


def test_defaults_without_config_file(config, tmp_path):
    assert config.socket_path == tmp_path / "run" / "voice-bridge.sock"
    assert config.handy_bin == "handy"
    assert config.wtype_bin == "wtype"
    assert config.key_delay_ms == 25
    assert config.player_cmd == ("pw-play",)
    assert config.cue_dir == tmp_path / "cache" / "voice-bridge" / "cues"
    assert config.markers_path == tmp_path / "state" / "voice-bridge" / "markers.md"
    assert config.copy_cmd == ("wl-copy",)
    assert config.paste_cmd == ("wl-paste", "--no-newline")
    assert config.clipboard_restore_delay_ms == 300
    assert config.restart_delay_ms == 150
    assert config.empty_restart_ms == 2500
    assert config.late_hook_window_s == 10.0


def test_toml_overrides_and_tilde(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text(
        'markers_path = "~/markers.md"\nrestart_delay_ms = 250\nempty_restart_ms = 1800\nlate_hook_window_s = 4.5\nplayer_cmd = ["paplay"]\ncopy_cmd = ["xclip", "-selection", "clipboard"]\nclipboard_restore_delay_ms = 450\nignored = 1\n',
        encoding="utf-8",
    )
    cfg = load_config(cfg_file)
    assert cfg.markers_path == tmp_path / "home" / "markers.md"
    assert cfg.restart_delay_ms == 250
    assert cfg.empty_restart_ms == 1800
    assert cfg.late_hook_window_s == 4.5
    assert cfg.player_cmd == ("paplay",)
    assert cfg.copy_cmd == ("xclip", "-selection", "clipboard")
    assert cfg.clipboard_restore_delay_ms == 450
    assert cfg.handy_bin == "handy"


def test_socket_fallback_without_xdg_runtime_dir(tmp_path, monkeypatch):
    monkeypatch.delenv("XDG_RUNTIME_DIR", raising=False)
    monkeypatch.setenv("HOME", str(tmp_path))
    cfg = load_config(tmp_path / "missing.toml")
    assert cfg.socket_path.name == f"voice-bridge-{os.getuid()}.sock"
