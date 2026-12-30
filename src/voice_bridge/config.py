from __future__ import annotations

import os
import tempfile
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass, replace
from pathlib import Path

DEFAULT_CAPTURE_CMD = ("pw-cat", "--record", "--format", "s16", "--rate", "16000", "--channels", "1")
DEFAULT_PLAYER_CMD = ("pw-play",)
MODEL_DIR_NAME = "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8"


@dataclass(frozen=True)
class Config:
    pad_path: Path
    socket_path: Path
    handy_bin: str
    wtype_bin: str
    key_delay_ms: int
    player_cmd: tuple[str, ...]
    capture_cmd: tuple[str, ...]
    model_dir: Path
    cue_dir: Path


def _default_config(env: Mapping[str, str]) -> Config:
    home = Path(env.get("HOME", str(Path.home())))
    runtime_dir = env.get("XDG_RUNTIME_DIR")
    socket_path = (
        Path(runtime_dir) / "voice-bridge.sock"
        if runtime_dir
        else Path(tempfile.gettempdir()) / f"voice-bridge-{os.getuid()}.sock"
    )
    data_home = Path(env.get("XDG_DATA_HOME", str(home / ".local" / "share")))
    cache_home = Path(env.get("XDG_CACHE_HOME", str(home / ".cache")))
    return Config(
        pad_path=home / "notes" / "pad.md",
        socket_path=socket_path,
        handy_bin="handy",
        wtype_bin="wtype",
        key_delay_ms=25,
        player_cmd=DEFAULT_PLAYER_CMD,
        capture_cmd=DEFAULT_CAPTURE_CMD,
        model_dir=data_home / "voice-bridge" / "models" / MODEL_DIR_NAME,
        cue_dir=cache_home / "voice-bridge" / "cues",
    )


def _expand(value: str) -> Path:
    return Path(value).expanduser()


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

    path_fields = ("pad_path", "socket_path", "model_dir", "cue_dir")
    str_fields = ("handy_bin", "wtype_bin")
    tuple_fields = ("player_cmd", "capture_cmd")
    overrides: dict[str, object] = {}
    for key in path_fields:
        if key in data:
            overrides[key] = _expand(str(data[key]))
    for key in str_fields:
        if key in data:
            overrides[key] = str(data[key])
    for key in tuple_fields:
        if key in data:
            overrides[key] = tuple(str(item) for item in data[key])
    if "key_delay_ms" in data:
        overrides["key_delay_ms"] = int(data["key_delay_ms"])
    return replace(config, **overrides)


def ensure_pad(config: Config) -> None:
    config.pad_path.parent.mkdir(parents=True, exist_ok=True)
    config.pad_path.touch(exist_ok=True)
