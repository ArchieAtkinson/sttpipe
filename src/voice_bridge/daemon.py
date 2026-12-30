from __future__ import annotations

from collections.abc import Callable
from enum import StrEnum
from pathlib import Path
from typing import Any

from voice_bridge.config import Config
from voice_bridge.macros import render_action
from voice_bridge.parser import parse_command


class Mode(StrEnum):
    PROSE = "prose"
    COMMAND = "command"


class Daemon:
    def __init__(
        self,
        config: Config,
        handy: Any,
        injector: Any,
        capture_factory: Callable[[], Any],
        transcriber: Any,
        cues: Any,
    ) -> None:
        self.config = config
        self.handy = handy
        self.injector = injector
        self.capture_factory = capture_factory
        self.transcriber = transcriber
        self.cues = cues
        self.mode = Mode.PROSE
        self._active: str | None = None
        self._capture: Any = None

    def _reply(self, ok: bool = True, error: str | None = None) -> dict[str, Any]:
        reply: dict[str, Any] = {"ok": ok, "mode": self.mode.value}
        if error is not None:
            reply["error"] = error
        return reply

    def _fail(self, exc: Exception) -> dict[str, Any]:
        capture, self._capture = self._capture, None
        active, self._active = self._active, None
        if active == "prose":
            try:
                self.handy.cancel()
            except Exception:
                pass
        if capture is not None:
            try:
                capture.cancel()
            except Exception:
                pass
        try:
            self.cues.play("error")
        except Exception:
            pass
        return self._reply(False, str(exc))

    def status(self) -> dict[str, Any]:
        return self._reply(True)

    def mode_toggle(self) -> dict[str, Any]:
        try:
            if self._active == "prose":
                self.handy.cancel()
            elif self._active == "command" and self._capture is not None:
                self._capture.cancel()
            self._active = None
            self._capture = None
            self.mode = Mode.COMMAND if self.mode is Mode.PROSE else Mode.PROSE
            self.cues.play(self.mode.value)
            return self._reply(True)
        except Exception as exc:
            return self._fail(exc)

    def talk_press(self) -> dict[str, Any]:
        try:
            if self._active is not None:
                return self._reply(True)
            if self.mode is Mode.PROSE:
                self.handy.start()
                self._active = "prose"
            else:
                capture = self.capture_factory()
                self._capture = capture
                capture.start()
                self._active = "command"
            return self._reply(True)
        except Exception as exc:
            return self._fail(exc)

    def talk_release(self) -> dict[str, Any]:
        try:
            if self._active is None:
                return self._reply(True)
            if self._active == "prose":
                self.handy.stop()
                self._active = None
                return self._reply(True)

            capture = self._capture
            self._active = None
            if capture is None:
                raise RuntimeError("no active capture")
            wav = capture.stop()
            self._capture = None
            try:
                text = self.transcriber.transcribe(wav)
            finally:
                Path(wav).unlink(missing_ok=True)
            action = parse_command(text)
            if action is None:
                self.cues.play("error")
                return self._reply(True)
            steps = render_action(action, self.config)
            self.injector.send(steps)
            return self._reply(True)
        except Exception as exc:
            return self._fail(exc)
