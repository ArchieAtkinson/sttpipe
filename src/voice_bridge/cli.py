from __future__ import annotations

import argparse
import os
import sys
from collections.abc import Sequence
from pathlib import Path

from voice_bridge.config import Config, load_config
from voice_bridge.cues import CuePlayer
from voice_bridge.daemon import Daemon
from voice_bridge.formatting import TAGS
from voice_bridge.handy import HandyClient
from voice_bridge.markers import MarkerStore
from voice_bridge.server import Server, send_command
from voice_bridge.wtype import WtypeInjector

_SIMPLE_COMMANDS = ("session-toggle", "end-paragraph", "marker", "status")


def _serve(config: Config) -> int:
    daemon = Daemon(
        config,
        handy=HandyClient(config.handy_bin),
        injector=WtypeInjector(config.wtype_bin, config.key_delay_ms / 1000),
        cues=CuePlayer(config.player_cmd, config.cue_dir),
        markers=MarkerStore(config.markers_path),
    )
    server = Server(config.socket_path, daemon)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        config.socket_path.unlink(missing_ok=True)
    return 0


def _hook_path() -> Path:
    home = Path(os.environ.get("HOME", str(Path.home())))
    if sys.platform == "darwin":
        return home / "Library" / "Application Support" / "com.pais.handy" / "hooks" / "transcription"
    data_home = Path(os.environ.get("XDG_DATA_HOME", str(home / ".local" / "share")))
    return data_home / "com.pais.handy" / "hooks" / "transcription"


def _hook(config: Config) -> int:
    original = sys.stdin.read()
    text = original
    try:
        reply = send_command(config.socket_path, "commit", timeout=10.0, text=original)
        if reply.get("ok") and isinstance(reply.get("text"), str):
            text = reply["text"]
    except Exception:
        pass
    sys.stdout.write(text)
    return 0


def _install_hook(force: bool) -> int:
    path = _hook_path()
    if path.exists():
        try:
            existing = path.read_text(encoding="utf-8")
        except OSError:
            existing = ""
        if "voice_bridge" not in existing and not force:
            print(f"voice-bridge: {path} exists and is not a voice-bridge hook (use --force to overwrite)", file=sys.stderr)
            return 1
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(f'#!/bin/sh\nexec "{sys.executable}" -m voice_bridge hook\n', encoding="utf-8")
    path.chmod(0o755)
    print(path)
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="voice-bridge", description="Voice tagging layer for Handy and Helix")
    parser.add_argument("--config", type=Path, default=None, help="path to config.toml")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("serve")
    for name in _SIMPLE_COMMANDS:
        sub.add_parser(name)
    tag_parser = sub.add_parser("tag")
    tag_parser.add_argument("name", choices=TAGS)
    sub.add_parser("hook")
    install_parser = sub.add_parser("install-hook")
    install_parser.add_argument("--force", action="store_true")
    args = parser.parse_args(argv)

    if args.command == "install-hook":
        return _install_hook(args.force)

    config = load_config(args.config)

    if args.command == "serve":
        return _serve(config)
    if args.command == "hook":
        return _hook(config)

    fields = {"tag": args.name} if args.command == "tag" else {}
    try:
        reply = send_command(config.socket_path, args.command, **fields)
    except OSError as exc:
        print(f"voice-bridge: {exc}", file=sys.stderr)
        return 1
    if not reply.get("ok", False):
        print(f"voice-bridge: {reply.get('error', 'command failed')}", file=sys.stderr)
        return 1
    print(f"{reply.get('state', '')} {reply.get('tag', '')}".strip())
    return 0
