import os

import pytest
from voice_bridge.config import load_config


def test_defaults_without_config_file(config, tmp_path):
    assert config.socket_path == tmp_path / "run" / "voice-bridge.sock"
    assert config.wtype_bin == "wtype"
    assert config.key_delay_ms == 25
    assert config.player_cmd == ("pw-play",)
    assert config.cue_dir == tmp_path / "cache" / "voice-bridge" / "cues"
    assert config.markers_path == tmp_path / "state" / "voice-bridge" / "markers.md"
    assert config.capture_bin == "pw-record"
    assert config.capture_target is None
    assert config.stt_worker_bin.endswith("voice-bridge-stt-worker")
    assert config.model_path == (
        tmp_path / "home" / ".local" / "share" / "com.pais.handy" / "models"
        / "nemotron-speech-streaming-en-0.6b-Q8_0.gguf"
    )
    assert config.stt_stream_mode == "cache_aware"
    assert config.stt_att_right == 6
    assert config.stt_feed_ms == 160
    assert config.stt_backend == "auto"
    assert config.stt_perf_log is False
    assert (config.stt_left_ms, config.stt_chunk_ms, config.stt_right_ms) == (5600, 1040, 1040)
    assert config.live_typing is True
    assert config.niri_config_path == tmp_path / "home" / ".config" / "niri" / "config.kdl"
    assert config.overlay_binds is None


def test_toml_overrides_and_tilde(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text(
        'markers_path = "~/markers.md"\n'
        'model_path = "~/model.gguf"\n'
        'capture_target = "alsa_input.usb-mic"\n'
        'player_cmd = ["paplay"]\n'
        'live_typing = true\n'
        'stt_stream_mode = "buffered"\n'
        'stt_att_right = 13\n'
        'stt_feed_ms = 80\n'
        'stt_backend = "vulkan"\n'
        'stt_perf_log = true\n'
        'stt_chunk_ms = 320\n'
        'stt_right_ms = 320\n'
        'stt_left_ms = 5600\n'
        'ignored = 1\n',
        encoding="utf-8",
    )
    cfg = load_config(cfg_file)
    assert cfg.markers_path == tmp_path / "home" / "markers.md"
    assert cfg.model_path == tmp_path / "home" / "model.gguf"
    assert cfg.capture_target == "alsa_input.usb-mic"
    assert cfg.player_cmd == ("paplay",)
    assert cfg.live_typing is True
    assert cfg.stt_stream_mode == "buffered"
    assert cfg.stt_att_right == 13
    assert cfg.stt_feed_ms == 80
    assert cfg.stt_backend == "vulkan"
    assert cfg.stt_perf_log is True
    assert (cfg.stt_left_ms, cfg.stt_chunk_ms, cfg.stt_right_ms) == (5600, 320, 320)
    assert cfg.stt_worker_bin.endswith("voice-bridge-stt-worker")


def test_niri_config_path_overrides(config, tmp_path, monkeypatch):
    from_env = tmp_path / "env-niri.kdl"
    monkeypatch.setenv("NIRI_CONFIG", str(from_env))
    assert load_config(tmp_path / "missing.toml").niri_config_path == from_env

    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text('niri_config_path = "~/custom-niri.kdl"\n', encoding="utf-8")
    assert load_config(cfg_file).niri_config_path == tmp_path / "home" / "custom-niri.kdl"


def test_overlay_binds_override(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text(
        'overlay_binds = [\n'
        '  { keys = "Ctrl+Space", label = "dictate" },\n'
        '  { keys = "Ctrl+P", label = "prose" },\n'
        ']\n',
        encoding="utf-8",
    )
    cfg = load_config(cfg_file)
    assert cfg.overlay_binds == (("Ctrl+Space", "dictate"), ("Ctrl+P", "prose"))


@pytest.mark.parametrize(
    "value",
    [
        '"not a list"',
        '[{ keys = "Ctrl+Space" }]',
        '[{ keys = "Ctrl+Space", label = "" }]',
        '[{ keys = "", label = "dictate" }]',
        '[{ keys = 1, label = "dictate" }]',
    ],
)
def test_invalid_overlay_binds_rejected(config, tmp_path, value):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text(f"overlay_binds = {value}\n", encoding="utf-8")
    with pytest.raises(ValueError, match="overlay_binds"):
        load_config(cfg_file)


def test_socket_fallback_without_xdg_runtime_dir(tmp_path, monkeypatch):
    monkeypatch.delenv("XDG_RUNTIME_DIR", raising=False)
    monkeypatch.setenv("HOME", str(tmp_path))
    cfg = load_config(tmp_path / "missing.toml")
    assert cfg.socket_path.name == f"voice-bridge-{os.getuid()}.sock"


def test_plugin_and_hook_defaults(tmp_path, monkeypatch):
    monkeypatch.delenv("XDG_CONFIG_HOME", raising=False)
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "run"))
    monkeypatch.setenv("XDG_STATE_HOME", str(tmp_path / "state"))
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "cache"))
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    config = load_config(tmp_path / "missing.toml")
    assert config.plugin_dir == tmp_path / "home" / ".config" / "voice-bridge" / "plugins"
    assert config.plugins == ()
    assert config.editor == "helix"
    assert config.hook_timeout_ms == 2000
    assert config.hooks == {}


def test_plugin_and_hook_overrides(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text(
        'plugin_dir = "~/plugins"\n'
        'plugins = ["commands", "cleanup"]\n'
        'editor = "myeditor"\n'
        'hook_timeout_ms = 500\n'
        '[hooks]\n'
        'segment_final = ["~/bin/notify"]\n'
        'marker = ["~/bin/mark --flag"]\n',
        encoding="utf-8",
    )
    cfg = load_config(cfg_file)
    assert cfg.plugin_dir == tmp_path / "home" / "plugins"
    assert cfg.plugins == ("commands", "cleanup")
    assert cfg.editor == "myeditor"
    assert cfg.hook_timeout_ms == 500
    assert cfg.hooks == {
        "segment_final": ("~/bin/notify",),
        "marker": ("~/bin/mark --flag",),
    }


def test_unknown_hook_event_is_rejected(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text('[hooks]\nnope = ["/bin/true"]\n', encoding="utf-8")
    with pytest.raises(ValueError, match="unknown hook event"):
        load_config(cfg_file)
