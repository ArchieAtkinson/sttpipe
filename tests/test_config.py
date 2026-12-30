import os
from voice_bridge.config import ensure_pad, load_config


def test_defaults_without_config_file(config, tmp_path):
    assert config.pad_path == tmp_path / "home" / "notes" / "pad.md"
    assert config.socket_path == tmp_path / "run" / "voice-bridge.sock"
    assert config.handy_bin == "handy"
    assert config.wtype_bin == "wtype"
    assert config.key_delay_ms == 25
    assert config.player_cmd == ("pw-play",)
    assert config.capture_cmd == ("pw-cat", "--record", "--format", "s16", "--rate", "16000", "--channels", "1")
    assert config.model_dir == tmp_path / "data" / "voice-bridge" / "models" / "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8"
    assert config.cue_dir == tmp_path / "cache" / "voice-bridge" / "cues"


def test_toml_overrides_and_tilde(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text('pad_path = "~/pad.md"\nkey_delay_ms = 50\nplayer_cmd = ["paplay"]\nignored = 1\n', encoding="utf-8")
    cfg = load_config(cfg_file)
    assert cfg.pad_path == tmp_path / "home" / "pad.md"
    assert cfg.key_delay_ms == 50
    assert cfg.player_cmd == ("paplay",)
    assert cfg.handy_bin == "handy"


def test_socket_fallback_without_xdg_runtime_dir(tmp_path, monkeypatch):
    monkeypatch.delenv("XDG_RUNTIME_DIR", raising=False)
    monkeypatch.setenv("HOME", str(tmp_path))
    cfg = load_config(tmp_path / "missing.toml")
    assert cfg.socket_path.name == f"voice-bridge-{os.getuid()}.sock"


def test_ensure_pad_creates_and_keeps_content(config):
    ensure_pad(config)
    assert config.pad_path.is_file()
    config.pad_path.write_text("keep", encoding="utf-8")
    ensure_pad(config)
    assert config.pad_path.read_text(encoding="utf-8") == "keep"
