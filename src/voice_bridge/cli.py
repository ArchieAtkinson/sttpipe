from __future__ import annotations

import argparse
import sys
from collections.abc import Sequence
from pathlib import Path

from voice_bridge.capture import PwRecordCapture
from voice_bridge.config import Config, load_config, resolve_worker_bin
from voice_bridge.cues import CuePlayer
from voice_bridge.daemon import Daemon
from voice_bridge.formatting import TAGS
from voice_bridge.markers import MarkerStore
from voice_bridge.server import Server, send_command
from voice_bridge.stt import SttProcess
from voice_bridge.wtype import AsyncInjector, WtypeInjector

_SIMPLE_COMMANDS = ("session-toggle", "end-paragraph", "marker", "status")


def _serve(config: Config) -> int:
    typing = AsyncInjector(WtypeInjector(config.wtype_bin, config.key_delay_ms / 1000))
    worker_command = [
        resolve_worker_bin(config.stt_worker_bin),
        "--model",
        str(config.model_path),
        "--backend",
        config.stt_backend,
    ]
    if config.stt_perf_log:
        worker_command.append("--perf-log")
    def make_stt() -> SttProcess:
        return SttProcess(worker_command)

    daemon = Daemon(
        config,
        capture=PwRecordCapture(config.capture_bin, config.capture_target),
        stt=make_stt(),
        stt_factory=make_stt,
        injector=typing,
        cues=CuePlayer(config.player_cmd, config.cue_dir),
        markers=MarkerStore(config.markers_path),
    )
    typing.start()
    daemon.prepare()
    server = Server(config.socket_path, daemon)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()
        daemon.close()
        typing.close()
        config.socket_path.unlink(missing_ok=True)
    return 0


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="voice-bridge", description="Local streaming voice tagging for Helix"
    )
    parser.add_argument("--config", type=Path, default=None, help="path to config.toml")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("serve")
    sub.add_parser("overlay")
    for name in _SIMPLE_COMMANDS:
        sub.add_parser(name)
    tag_parser = sub.add_parser("tag")
    tag_parser.add_argument("name", choices=TAGS)
    args = parser.parse_args(argv)

    config = load_config(args.config)

    if args.command == "serve":
        return _serve(config)
    if args.command == "overlay":
        from voice_bridge.overlay import OverlayUnavailable, run_overlay

        try:
            return run_overlay(config)
        except OverlayUnavailable as exc:
            print(f"voice-bridge: {exc}", file=sys.stderr)
            return 1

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
