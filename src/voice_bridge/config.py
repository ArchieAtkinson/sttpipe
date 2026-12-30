from __future__ import annotations

import os
import tempfile
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass, replace
from pathlib import Path

DEFAULT_PLAYER_CMD = ("pw-play",)
DEFAULT_MODEL_NAME = "parakeet-unified-en-0.6b-Q8_0.gguf"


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
    stt_left_ms: int
    stt_chunk_ms: int
    stt_right_ms: int
    live_typing: bool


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
    return Config(
        socket_path=socket_path,
        wtype_bin="wtype",
        key_delay_ms=25,
        player_cmd=DEFAULT_PLAYER_CMD,
        cue_dir=cache_home / "voice-bridge" / "cues",
        markers_path=state_home / "voice-bridge" / "markers.md",
        capture_bin="pw-record",
        capture_target=None,
        stt_worker_bin="voice-bridge-stt-worker",
        model_path=data_home / "com.pais.handy" / "models" / DEFAULT_MODEL_NAME,
        stt_left_ms=5600,
        stt_chunk_ms=560,
        stt_right_ms=560,
        live_typing=False,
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
    for key in ("socket_path", "cue_dir", "markers_path", "model_path"):
        if key in data:
            overrides[key] = Path(str(data[key])).expanduser()
    for key in ("wtype_bin", "capture_bin", "stt_worker_bin"):
        if key in data:
            overrides[key] = str(data[key])
    if "capture_target" in data:
        value = data["capture_target"]
        overrides["capture_target"] = None if value in (None, "") else str(value)
    if "player_cmd" in data:
        overrides["player_cmd"] = tuple(str(item) for item in data["player_cmd"])
    for key in ("key_delay_ms", "stt_left_ms", "stt_chunk_ms", "stt_right_ms"):
        if key in data:
            overrides[key] = int(data[key])
    if "live_typing" in data:
        overrides["live_typing"] = bool(data["live_typing"])
    return replace(config, **overrides)
