from __future__ import annotations

import os
import shutil
import tempfile
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass, replace
from pathlib import Path

DEFAULT_PLAYER_CMD = ("pw-play",)
DEFAULT_MODEL_NAME = "nemotron-speech-streaming-en-0.6b-Q8_0.gguf"
STREAM_MODES = ("cache_aware", "buffered")
HOOK_EVENTS: tuple[str, ...] = (
    "session_start",
    "session_stop",
    "segment_final",
    "tag",
    "marker",
    "end_paragraph",
    "session_toggle",
)
WORKER_RELATIVE_PATH = Path("native/stt-worker/target/release/voice-bridge-stt-worker")
DEFAULT_OVERLAY_BINDS = (
    ("Mod+Alt+V", "talk"),
    ("Mod+Alt+1", "prose"),
    ("Mod+Alt+2", "comment"),
    ("Mod+Alt+3", "thought"),
    ("Mod+Alt+Return", "paragraph"),
    ("Mod+Alt+M", "marker"),
)


def _parse_overlay_binds(value: object) -> tuple[tuple[str, str], ...]:
    if not isinstance(value, list):
        raise ValueError("overlay_binds must be a list of { keys, label } tables")
    binds: list[tuple[str, str]] = []
    for entry in value:
        if not isinstance(entry, dict):
            raise ValueError("overlay_binds entries must be { keys, label } tables")
        keys = entry.get("keys")
        label = entry.get("label")
        if not isinstance(keys, str) or not keys.strip() or not isinstance(label, str) or not label.strip():
            raise ValueError("overlay_binds entries need non-empty string keys and label")
        binds.append((keys.strip(), label.strip()))
    return tuple(binds)


def resolve_worker_bin(binary: str = "voice-bridge-stt-worker") -> str:
    """Resolve the cargo-built worker in this checkout when PATH has no copy."""
    if shutil.which(binary):
        return binary
    candidate = Path(__file__).resolve().parents[2] / WORKER_RELATIVE_PATH
    if candidate.is_file() and os.access(candidate, os.X_OK):
        return str(candidate)
    return binary


@dataclass(frozen=True)
class Config:
    socket_path: Path
    wtype_bin: str
    key_delay_ms: int
    player_cmd: tuple[str, ...]
    cue_dir: Path
    markers_path: Path
    capture_bin: str
    capture_target: str | None
    stt_worker_bin: str
    model_path: Path
    stt_stream_mode: str
    stt_att_right: int
    stt_feed_ms: int
    stt_backend: str
    stt_perf_log: bool
    stt_left_ms: int
    stt_chunk_ms: int
    stt_right_ms: int
    live_typing: bool
    niri_config_path: Path
    overlay_binds: tuple[tuple[str, str], ...] | None
    plugin_dir: Path
    plugins: tuple[str, ...]
    editor: str
    hook_timeout_ms: int
    hooks: dict[str, tuple[str, ...]]


def _default_config(env: Mapping[str, str]) -> Config:
    home = Path(env.get("HOME", str(Path.home())))
    runtime_dir = env.get("XDG_RUNTIME_DIR")
    socket_path = (
        Path(runtime_dir) / "voice-bridge.sock"
        if runtime_dir
        else Path(tempfile.gettempdir()) / f"voice-bridge-{os.getuid()}.sock"
    )
    state_home = Path(env.get("XDG_STATE_HOME", str(home / ".local" / "state")))
    cache_home = Path(env.get("XDG_CACHE_HOME", str(home / ".cache")))
    data_home = Path(env.get("XDG_DATA_HOME", str(home / ".local" / "share")))
    config_home = Path(env.get("XDG_CONFIG_HOME", str(home / ".config")))
    niri_config_path = Path(
        env.get("NIRI_CONFIG") or str(config_home / "niri" / "config.kdl")
    ).expanduser()
    return Config(
        socket_path=socket_path,
        wtype_bin="wtype",
        key_delay_ms=25,
        player_cmd=DEFAULT_PLAYER_CMD,
        cue_dir=cache_home / "voice-bridge" / "cues",
        markers_path=state_home / "voice-bridge" / "markers.md",
        capture_bin="pw-record",
        capture_target=None,
        stt_worker_bin=resolve_worker_bin(),
        model_path=data_home / "com.pais.handy" / "models" / DEFAULT_MODEL_NAME,
        stt_stream_mode="cache_aware",
        stt_att_right=6,
        stt_feed_ms=160,
        stt_backend="auto",
        stt_perf_log=False,
        stt_left_ms=5600,
        stt_chunk_ms=1040,
        stt_right_ms=1040,
        live_typing=True,
        niri_config_path=niri_config_path,
        overlay_binds=None,
        plugin_dir=config_home / "voice-bridge" / "plugins",
        plugins=(),
        editor="helix",
        hook_timeout_ms=2000,
        hooks={},
    )


def load_config(path: Path | None = None, env: Mapping[str, str] | None = None) -> Config:
    env = os.environ if env is None else env
    config = _default_config(env)

    if path is None:
        home = Path(env.get("HOME", str(Path.home())))
        config_home = Path(env.get("XDG_CONFIG_HOME", str(home / ".config")))
        path = config_home / "voice-bridge" / "config.toml"

    if not path.exists():
        return config

    with path.open("rb") as fh:
        data = tomllib.load(fh)

    overrides: dict[str, object] = {}
    for key in (
        "socket_path",
        "cue_dir",
        "markers_path",
        "model_path",
        "niri_config_path",
        "plugin_dir",
    ):
        if key in data:
            overrides[key] = Path(str(data[key])).expanduser()
    for key in (
        "wtype_bin",
        "capture_bin",
        "stt_worker_bin",
        "stt_stream_mode",
        "stt_backend",
        "editor",
    ):
        if key in data:
            overrides[key] = str(data[key])
    if "stt_stream_mode" in overrides and overrides["stt_stream_mode"] not in STREAM_MODES:
        raise ValueError(f"unknown stt_stream_mode: {overrides['stt_stream_mode']!r}")
    if "stt_backend" in overrides and overrides["stt_backend"] not in ("auto", "cpu", "vulkan"):
        raise ValueError(f"unknown stt_backend: {overrides['stt_backend']!r}")
    if "capture_target" in data:
        value = data["capture_target"]
        overrides["capture_target"] = None if value in (None, "") else str(value)
    if "player_cmd" in data:
        overrides["player_cmd"] = tuple(str(item) for item in data["player_cmd"])
    if "plugins" in data:
        overrides["plugins"] = tuple(str(item) for item in data["plugins"])
    if "hooks" in data:
        hooks: dict[str, tuple[str, ...]] = {}
        for name, commands in data["hooks"].items():
            if name not in HOOK_EVENTS:
                raise ValueError(f"unknown hook event: {name!r}")
            hooks[name] = tuple(str(item) for item in commands)
        overrides["hooks"] = hooks
    for key in (
        "key_delay_ms",
        "hook_timeout_ms",
        "stt_att_right",
        "stt_feed_ms",
        "stt_left_ms",
        "stt_chunk_ms",
        "stt_right_ms",
    ):
        if key in data:
            overrides[key] = int(data[key])
    if "live_typing" in data:
        overrides["live_typing"] = bool(data["live_typing"])
    if "stt_perf_log" in data:
        overrides["stt_perf_log"] = bool(data["stt_perf_log"])
    if "overlay_binds" in data:
        overrides["overlay_binds"] = _parse_overlay_binds(data["overlay_binds"])
    return replace(config, **overrides)
