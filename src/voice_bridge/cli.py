from __future__ import annotations

import argparse
import os
import shutil
import sys
import tempfile
from collections.abc import Sequence
from pathlib import Path
from uuid import uuid4

from voice_bridge.asr import SherpaTranscriber
from voice_bridge.audio import PwCatCapture
from voice_bridge.config import Config, ensure_pad, load_config
from voice_bridge.cues import CuePlayer
from voice_bridge.daemon import Daemon
from voice_bridge.handy import HandyClient
from voice_bridge.server import Server, send_command
from voice_bridge.wtype import WtypeInjector

_ACTIONS = ("serve", "mode-toggle", "talk-press", "talk-release", "status")


def _new_capture_dir() -> Path:
    return Path(tempfile.mkdtemp(prefix="voice-bridge-"))


def _serve(config: Config) -> int:
    ensure_pad(config)
    handy = HandyClient(config.handy_bin)
    injector = WtypeInjector(config.wtype_bin, config.key_delay_ms / 1000)
    cues = CuePlayer(config.player_cmd, config.cue_dir)
    transcriber = SherpaTranscriber(config.model_dir)
    capture_dir = _new_capture_dir()

    def capture_factory() -> PwCatCapture:
        return PwCatCapture(config.capture_cmd, capture_dir / f"{uuid4().hex}.wav")

    daemon = Daemon(config, handy, injector, capture_factory, transcriber, cues)
    server = Server(config.socket_path, daemon)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        config.socket_path.unlink(missing_ok=True)
        shutil.rmtree(capture_dir, ignore_errors=True)
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="voice-bridge", description="Voice mode controller for Helix")
    parser.add_argument("--config", type=Path, default=None, help="path to config.toml")
    parser.add_argument("command", choices=_ACTIONS)
    args = parser.parse_args(argv)
    config = load_config(args.config)

    if args.command == "serve":
        return _serve(config)

    try:
        reply = send_command(config.socket_path, args.command)
    except OSError as exc:
        print(f"voice-bridge: {exc}", file=sys.stderr)
        return 1
    if not reply.get("ok", False):
        print(f"voice-bridge: {reply.get('error', 'command failed')}", file=sys.stderr)
        return 1
    print(reply.get("mode", ""))
    return 0
