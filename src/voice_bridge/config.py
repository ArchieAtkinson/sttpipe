from __future__ import annotations

import os
import tempfile
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass, replace
from pathlib import Path

DEFAULT_PLAYER_CMD = ("pw-play",)


@dataclass(frozen=True)
class Config:
    socket_path: Path
    handy_bin: str
    wtype_bin: str
    key_delay_ms: int
    player_cmd: tuple[str, ...]
    cue_dir: Path
    markers_path: Path
    copy_cmd: tuple[str, ...]
    paste_cmd: tuple[str, ...]
    clipboard_restore_delay_ms: int
    restart_delay_ms: int
    empty_restart_ms: int
    late_hook_window_s: float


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
    return Config(
        socket_path=socket_path,
        handy_bin="handy",
        wtype_bin="wtype",
        key_delay_ms=25,
        player_cmd=DEFAULT_PLAYER_CMD,
        cue_dir=cache_home / "voice-bridge" / "cues",
        markers_path=state_home / "voice-bridge" / "markers.md",
        copy_cmd=("wl-copy",),
        paste_cmd=("wl-paste", "--no-newline"),
        clipboard_restore_delay_ms=300,
        restart_delay_ms=150,
        empty_restart_ms=2500,
        late_hook_window_s=10.0,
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
    for key in ("socket_path", "cue_dir", "markers_path"):
        if key in data:
            overrides[key] = Path(str(data[key])).expanduser()
    for key in ("handy_bin", "wtype_bin"):
        if key in data:
            overrides[key] = str(data[key])
    for key in ("player_cmd", "copy_cmd", "paste_cmd"):
        if key in data:
            overrides[key] = tuple(str(item) for item in data[key])
    if "clipboard_restore_delay_ms" in data:
        overrides["clipboard_restore_delay_ms"] = int(data["clipboard_restore_delay_ms"])
    if "key_delay_ms" in data:
        overrides["key_delay_ms"] = int(data["key_delay_ms"])
    if "restart_delay_ms" in data:
        overrides["restart_delay_ms"] = int(data["restart_delay_ms"])
    if "empty_restart_ms" in data:
        overrides["empty_restart_ms"] = int(data["empty_restart_ms"])
    if "late_hook_window_s" in data:
        overrides["late_hook_window_s"] = float(data["late_hook_window_s"])
    return replace(config, **overrides)
