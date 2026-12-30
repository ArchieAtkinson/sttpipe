from __future__ import annotations

import threading
from collections.abc import Callable
from datetime import datetime
from typing import Any, Protocol

from voice_bridge.config import Config
from voice_bridge.formatting import TAGS, format_chunk
from voice_bridge.wtype import Key, Text

IDLE = "idle"
RECORDING = "recording"
FINISHING = "finishing"


class Scheduler(Protocol):
    def after(self, delay_s: float, callback: Callable[[], None]) -> Callable[[], None]: ...


class ThreadScheduler:
    def after(self, delay_s: float, callback: Callable[[], None]) -> Callable[[], None]:
        timer = threading.Timer(delay_s, callback)
        timer.daemon = True
        timer.start()
        return timer.cancel


class Daemon:
    def __init__(
        self,
        config: Config,
        handy: Any,
        injector: Any,
        cues: Any,
        markers: Any,
        scheduler: Scheduler | None = None,
        now: Callable[[], datetime] | None = None,
    ) -> None:
        self.config = config
        self.handy = handy
        self.injector = injector
        self.cues = cues
        self.markers = markers
        self._scheduler = scheduler or ThreadScheduler()
        self._now = now or datetime.now
        self._lock = threading.RLock()
        self.state = IDLE
        self._tag = "prose"
        self._chunk_tag: str | None = None
        self._paragraph_end = False
        self._restart_with: str | None = None
        self._finish_cancel: Callable[[], None] | None = None
        self._restart_cancel: Callable[[], None] | None = None
        self._pending_markers: list[int] = []

    # ---- helpers -------------------------------------------------------
    def _reply(self, ok: bool = True, error: str | None = None, **extra: Any) -> dict[str, Any]:
        reply: dict[str, Any] = {"ok": ok, "state": self.state, "tag": self._tag}
        if error is not None:
            reply["error"] = error
        reply.update(extra)
        return reply

    def _cancel(self, attr: str) -> None:
        cancel = getattr(self, attr)
        setattr(self, attr, None)
        if cancel is not None:
            try:
                cancel()
            except Exception:
                pass

    def _log_pending(self, tag: str, text: str) -> None:
        for number in self._pending_markers:
            self.markers.log(number, tag, text, now=self._now())
        self._pending_markers.clear()

    def _fail(self, exc: Exception) -> dict[str, Any]:
        self._cancel("_finish_cancel")
        self._cancel("_restart_cancel")
        tag = self._chunk_tag or self._tag
        try:
            self._log_pending(tag, "")
        except Exception:
            self._pending_markers.clear()
        try:
            self.handy.cancel()
        except Exception:
            pass
        self.state = IDLE
        self._tag = "prose"
        self._chunk_tag = None
        self._paragraph_end = False
        self._restart_with = None
        try:
            self.cues.play("error")
        except Exception:
            pass
        return self._reply(False, str(exc))

    def _begin_finish(self, chunk_tag: str, paragraph_end: bool, restart_with: str | None, next_tag: str) -> None:
        self._cancel("_restart_cancel")
        self._cancel("_finish_cancel")
        self.state = FINISHING
        self._chunk_tag = chunk_tag
        self._paragraph_end = paragraph_end
        self._restart_with = restart_with
        self._tag = next_tag
        self._finish_cancel = self._scheduler.after(self.config.finish_timeout_s, self._on_finish_timeout)
        self.handy.stop()

    def _schedule_restart(self) -> None:
        self._cancel("_restart_cancel")
        self._restart_cancel = self._scheduler.after(self.config.restart_delay_ms / 1000, self._on_restart)

    def _on_restart(self) -> None:
        with self._lock:
            self._restart_cancel = None
            if self.state != FINISHING or self._restart_with is None:
                return
            self._restart_with = None
            try:
                self.handy.start()
                self.state = RECORDING
            except Exception as exc:
                self._fail(exc)

    def _on_finish_timeout(self) -> None:
        with self._lock:
            self._finish_cancel = None
            if self.state != FINISHING:
                return
            tag = self._chunk_tag or self._tag
            try:
                self._log_pending(tag, "")
            except Exception:
                pass
            self._cancel("_restart_cancel")
            self.state = IDLE
            self._tag = "prose"
            self._chunk_tag = None
            self._paragraph_end = False
            self._restart_with = None
            try:
                self.cues.play("error")
            except Exception:
                pass

    # ---- commands ------------------------------------------------------
    def status(self) -> dict[str, Any]:
        with self._lock:
            return self._reply(True)

    def session_toggle(self) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state == IDLE:
                    self.handy.start()
                    self.state = RECORDING
                    self.cues.play(self._tag)
                    return self._reply(True)
                if self.state == RECORDING:
                    self._begin_finish(self._tag, paragraph_end=True, restart_with=None, next_tag="prose")
                    return self._reply(True)
                return self._reply(True)
            except Exception as exc:
                return self._fail(exc)

    def end_paragraph(self) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state != RECORDING:
                    return self._reply(True)
                self._begin_finish(self._tag, paragraph_end=True, restart_with="prose", next_tag="prose")
                return self._reply(True)
            except Exception as exc:
                return self._fail(exc)

    def tag(self, name: str) -> dict[str, Any]:
        with self._lock:
            try:
                if name not in TAGS:
                    raise ValueError(f"unknown tag: {name!r}")
                if self.state == FINISHING or name == self._tag:
                    return self._reply(True)
                old = self._tag
                self._tag = name
                self.cues.play(name)
                if self.state == RECORDING:
                    self._begin_finish(old, paragraph_end=False, restart_with=name, next_tag=name)
                return self._reply(True)
            except Exception as exc:
                return self._fail(exc)

    def commit(self, text: str) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state == IDLE:
                    return self._reply(True, text=text)

                if self.state == RECORDING:
                    chunk_tag = self._tag
                    paragraph_end = True
                    restart_with = None
                    self.state = IDLE
                    self._tag = "prose"
                    self._chunk_tag = None
                    self._paragraph_end = False
                    self._restart_with = None
                else:
                    chunk_tag = self._chunk_tag or self._tag
                    paragraph_end = self._paragraph_end
                    restart_with = self._restart_with
                    self._cancel("_finish_cancel")
                    self._chunk_tag = None
                    self._paragraph_end = False
                    if restart_with is None:
                        self.state = IDLE
                        self._restart_with = None

                formatted = format_chunk(text, chunk_tag, paragraph_end=paragraph_end)
                self._log_pending(chunk_tag, text)

                if self.state == FINISHING and restart_with is not None:
                    self._restart_with = restart_with
                    self._schedule_restart()
                return self._reply(True, text=formatted)
            except Exception as exc:
                return self._fail(exc)

    def marker(self) -> dict[str, Any]:
        with self._lock:
            try:
                number = self.markers.next_number()
                self.injector.send([Text(f"[M{number}]"), Key("Escape"), Key("s", ("ctrl",)), Text("i")])
                if self.state in (RECORDING, FINISHING):
                    self._pending_markers.append(number)
                else:
                    self.markers.log(number, self._tag, "", now=self._now())
                self.cues.play("marker")
                return self._reply(True, marker=number)
            except Exception as exc:
                return self._fail(exc)
