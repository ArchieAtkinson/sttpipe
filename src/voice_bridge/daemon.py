from __future__ import annotations

import sys
import threading
import time
from collections.abc import Callable
from datetime import datetime
from typing import Any, Protocol

from voice_bridge.config import Config
from voice_bridge.formatting import TAGS, format_chunk
from voice_bridge.wtype import Key, Step, Text

IDLE = "idle"
RECORDING = "recording"
FINISHING = "finishing"

# Esc from insert mode returns to the same caret; in normal/select mode Esc is a
# no-op there and i enters insert at the caret (or before the selection).
INSERT_PREPARE = [Key("Escape"), Key("Escape"), Text("i")]
MARKER_TAIL = [Key("Escape"), Key("s", ("ctrl",)), Text("i")]


def _stderr_log(message: str) -> None:
    print(f"voice-bridge: {message}", file=sys.stderr, flush=True)


def type_steps(text: str) -> list[Step]:
    """Steps that enter insert mode and type text, using Return for newlines."""
    steps: list[Step] = list(INSERT_PREPARE)
    parts = text.split("\n")
    for index, part in enumerate(parts):
        if part:
            steps.append(Text(part))
        if index < len(parts) - 1:
            steps.append(Key("Return"))
    return steps


def marker_steps(number: int) -> list[Step]:
    return [*INSERT_PREPARE, Text(f"[M{number}] "), *MARKER_TAIL]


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
        monotonic: Callable[[], float] | None = None,
        log: Callable[[str], None] | None = None,
    ) -> None:
        self.config = config
        self.handy = handy
        self.injector = injector
        self.cues = cues
        self.markers = markers
        self._scheduler = scheduler or ThreadScheduler()
        self._now = now or datetime.now
        self._monotonic = monotonic or time.monotonic
        self._log = log or _stderr_log
        self._lock = threading.RLock()
        self.state = IDLE
        self._tag = "prose"
        self._chunk_tag: str | None = None
        self._paragraph_end = False
        self._restart_with: str | None = None
        self._chunk_marker: int | None = None
        self._fallback_cancel: Callable[[], None] | None = None
        self._restart_cancel: Callable[[], None] | None = None
        self._late_cancel: Callable[[], None] | None = None
        self._late: dict[str, Any] | None = None
        self._stop_at: float | None = None
        self._last_latency_s = 0.0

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

    def _flush_late(self) -> None:
        self._cancel("_late_cancel")
        late, self._late = self._late, None
        if late is not None:
            self._log(f"flushed undelivered chunk (chunk_tag={late['chunk_tag']})")

    def _fail(self, exc: Exception) -> dict[str, Any]:
        self._cancel("_fallback_cancel")
        self._cancel("_restart_cancel")
        self._flush_late()
        try:
            self.handy.cancel()
        except Exception:
            pass
        self.state = IDLE
        self._tag = "prose"
        self._chunk_tag = None
        self._paragraph_end = False
        self._restart_with = None
        self._chunk_marker = None
        self._stop_at = None
        try:
            self.cues.play("error")
        except Exception:
            pass
        self._log(f"error: {exc}")
        return self._reply(False, str(exc))

    def _fallback_delay(self) -> float:
        return max(self.config.empty_restart_ms / 1000, 1.5 * self._last_latency_s)

    def _write_marker(self, number: int, tag: str, text: str) -> None:
        self.injector.send(marker_steps(number))
        self.markers.log(number, tag, text, now=self._now())

    def _begin_finish(
        self,
        chunk_tag: str,
        paragraph_end: bool,
        restart_with: str | None,
        next_tag: str,
        marker: int | None = None,
    ) -> None:
        self._cancel("_restart_cancel")
        self._cancel("_fallback_cancel")
        self._flush_late()
        self.state = FINISHING
        self._chunk_tag = chunk_tag
        self._paragraph_end = paragraph_end
        self._restart_with = restart_with
        self._chunk_marker = marker
        self._tag = next_tag
        self._stop_at = self._monotonic()
        delay = self._fallback_delay()
        self._fallback_cancel = self._scheduler.after(delay, self._on_fallback_timeout)
        self._log(
            f"stop requested chunk_tag={chunk_tag} paragraph_end={paragraph_end} "
            f"restart_with={restart_with} marker={marker} fallback_in={delay:.2f}s"
        )
        self.handy.stop()

    def _schedule_restart(self) -> None:
        self._cancel("_restart_cancel")
        delay = self.config.restart_delay_ms / 1000
        self._log(f"scheduling restart in {delay:.2f}s")
        self._restart_cancel = self._scheduler.after(delay, self._on_restart)

    def _on_restart(self) -> None:
        with self._lock:
            self._restart_cancel = None
            if self.state != FINISHING or self._restart_with is None:
                return
            self._restart_with = None
            try:
                self.handy.start()
                self.state = RECORDING
                self._log("restart fired; recording")
            except Exception as exc:
                self._fail(exc)

    def _on_fallback_timeout(self) -> None:
        with self._lock:
            self._fallback_cancel = None
            if self.state != FINISHING:
                return
            restart = self._restart_with
            marker = self._chunk_marker
            late = {"chunk_tag": self._chunk_tag or self._tag, "paragraph_end": self._paragraph_end}
            self._chunk_tag = None
            self._paragraph_end = False
            self._restart_with = None
            self._chunk_marker = None
            self._stop_at = None
            self._late = late
            self._late_cancel = self._scheduler.after(self.config.late_hook_window_s, self._on_late_expiry)
            self._log(
                f"no hook before fallback; assuming empty chunk (chunk_tag={late['chunk_tag']}, marker={marker}); "
                + (f"restarting under tag={self._tag}" if restart is not None else "going idle")
            )
            if marker is not None:
                try:
                    self._write_marker(marker, late["chunk_tag"], "")
                except Exception as exc:
                    self._fail(exc)
                    return
            if restart is not None:
                try:
                    self.handy.start()
                    self.state = RECORDING
                except Exception as exc:
                    self._fail(exc)
            else:
                self.state = IDLE
                self._tag = "prose"

    def _on_late_expiry(self) -> None:
        with self._lock:
            self._late_cancel = None
            late, self._late = self._late, None
            if late is not None:
                self._log(f"late hook window expired for chunk_tag={late['chunk_tag']}")

    def _commit_late(self, text: str) -> dict[str, Any]:
        self._cancel("_late_cancel")
        late, self._late = self._late, None
        assert late is not None
        formatted = format_chunk(text, late["chunk_tag"], late["paragraph_end"])
        self._log(f"late hook commit chunk_tag={late['chunk_tag']} paragraph_end={late['paragraph_end']} state={self.state}")
        if formatted:
            self.injector.send(type_steps(formatted))
        return self._reply(True, text="")

    # ---- commands ------------------------------------------------------
    def status(self) -> dict[str, Any]:
        with self._lock:
            return self._reply(True)

    def session_toggle(self) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state == IDLE:
                    self._flush_late()
                    self.handy.start()
                    self.state = RECORDING
                    self.cues.play(self._tag)
                    self._log(f"session started tag={self._tag}")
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
                now = self._monotonic()
                if self.state == IDLE and self._late is None:
                    return self._reply(True, text=text)
                if self._late is not None:
                    return self._commit_late(text)

                if self.state == RECORDING:
                    chunk_tag = self._tag
                    paragraph_end = True
                    restart_with = None
                    marker = self._chunk_marker
                    self.state = IDLE
                    self._tag = "prose"
                    self._chunk_tag = None
                    self._paragraph_end = False
                    self._restart_with = None
                    self._chunk_marker = None
                    self._log(f"commit while recording without stop request chunk_tag={chunk_tag}")
                else:  # FINISHING
                    chunk_tag = self._chunk_tag or self._tag
                    paragraph_end = self._paragraph_end
                    restart_with = self._restart_with
                    marker = self._chunk_marker
                    self._cancel("_fallback_cancel")
                    self._chunk_tag = None
                    self._paragraph_end = False
                    self._chunk_marker = None
                    latency = max(0.0, now - self._stop_at) if self._stop_at is not None else 0.0
                    self._stop_at = None
                    if self._last_latency_s == 0.0 or latency > 0:
                        self._last_latency_s = latency
                    self._log(
                        f"hook commit after {latency:.2f}s chunk_tag={chunk_tag} "
                        f"paragraph_end={paragraph_end} restart={restart_with is not None} marker={marker}"
                    )
                    if restart_with is None:
                        self.state = IDLE
                        self._restart_with = None

                formatted = format_chunk(text, chunk_tag, paragraph_end=paragraph_end)
                if formatted:
                    self.injector.send(type_steps(formatted))
                if marker is not None:
                    self._write_marker(marker, chunk_tag, text)
                if self.state == FINISHING and restart_with is not None:
                    self._restart_with = restart_with
                    self._schedule_restart()
                return self._reply(True, text="")
            except Exception as exc:
                return self._fail(exc)

    def marker(self) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state == FINISHING:
                    return self._reply(True)
                if self.state == RECORDING:
                    number = self.markers.next_number()
                    self.cues.play("marker")
                    self._log(f"marker M{number} pressed; finishing chunk before writing it")
                    self._begin_finish(
                        self._tag, paragraph_end=False, restart_with=self._tag, next_tag=self._tag, marker=number
                    )
                    return self._reply(True, marker=number)
                self._flush_late()
                number = self.markers.next_number()
                self.cues.play("marker")
                self._write_marker(number, self._tag, "")
                self._log(f"marker M{number} written while idle")
                return self._reply(True, marker=number)
            except Exception as exc:
                return self._fail(exc)
