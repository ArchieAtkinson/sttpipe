from __future__ import annotations

import sys
import threading
import time
from collections.abc import Callable
from datetime import datetime
from typing import Any, Protocol

from voice_bridge.clipboard import ClipboardPaster
from voice_bridge.config import Config
from voice_bridge.formatting import TAGS, format_chunk
from voice_bridge.wtype import Key, Text

IDLE = "idle"
RECORDING = "recording"
FINISHING = "finishing"

MARKER_TAIL = [Key("Escape"), Key("s", ("ctrl",)), Text("i")]
# From insert mode Esc returns to the same caret; in normal/select mode Esc is a
# no-op there and i enters insert at the caret (or before the selection).
INSERT_PREPARE = [Key("Escape"), Key("Escape"), Text("i")]


def _stderr_log(message: str) -> None:
    print(f"voice-bridge: {message}", file=sys.stderr, flush=True)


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
        paster: Any | None = None,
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
        self.paster = paster or ClipboardPaster(
            injector, config.copy_cmd, config.paste_cmd, config.clipboard_restore_delay_ms / 1000
        )
        self._lock = threading.RLock()
        self.state = IDLE
        self._tag = "prose"
        self._chunk_tag: str | None = None
        self._paragraph_end = False
        self._restart_with: str | None = None
        self._fallback_cancel: Callable[[], None] | None = None
        self._restart_cancel: Callable[[], None] | None = None
        self._late_cancel: Callable[[], None] | None = None
        self._late: dict[str, Any] | None = None
        self._pending_markers: list[int] = []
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

    def _log_markers(self, numbers: list[int], tag: str, text: str) -> None:
        for number in numbers:
            self.markers.log(number, tag, text, now=self._now())

    def _log_pending(self, tag: str, text: str) -> None:
        self._log_markers(self._pending_markers, tag, text)
        self._pending_markers.clear()

    def _flush_late(self) -> None:
        self._cancel("_late_cancel")
        late, self._late = self._late, None
        if late is None:
            return
        try:
            self._log_markers(late["markers"], late["chunk_tag"], "")
        except Exception:
            pass
        self._log(f"flushed undelivered chunk (chunk_tag={late['chunk_tag']})")

    def _fail(self, exc: Exception) -> dict[str, Any]:
        self._cancel("_fallback_cancel")
        self._cancel("_restart_cancel")
        tag = self._chunk_tag or self._tag
        try:
            self._log_pending(tag, "")
        except Exception:
            self._pending_markers.clear()
        try:
            self._flush_late()
        except Exception:
            self._late = None
        try:
            self.handy.cancel()
        except Exception:
            pass
        self.state = IDLE
        self._tag = "prose"
        self._chunk_tag = None
        self._paragraph_end = False
        self._restart_with = None
        self._stop_at = None
        try:
            self.cues.play("error")
        except Exception:
            pass
        self._log(f"error: {exc}")
        return self._reply(False, str(exc))

    def _fallback_delay(self) -> float:
        return max(self.config.empty_restart_ms / 1000, 1.5 * self._last_latency_s)

    def _begin_finish(self, chunk_tag: str, paragraph_end: bool, restart_with: str | None, next_tag: str) -> None:
        self._cancel("_restart_cancel")
        self._cancel("_fallback_cancel")
        self._flush_late()
        self.state = FINISHING
        self._chunk_tag = chunk_tag
        self._paragraph_end = paragraph_end
        self._restart_with = restart_with
        self._tag = next_tag
        self._stop_at = self._monotonic()
        delay = self._fallback_delay()
        self._fallback_cancel = self._scheduler.after(delay, self._on_fallback_timeout)
        self._log(
            f"stop requested chunk_tag={chunk_tag} paragraph_end={paragraph_end} "
            f"restart_with={restart_with} fallback_in={delay:.2f}s"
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
            late = {
                "chunk_tag": self._chunk_tag or self._tag,
                "paragraph_end": self._paragraph_end,
                "markers": list(self._pending_markers),
            }
            self._pending_markers.clear()
            self._chunk_tag = None
            self._paragraph_end = False
            self._restart_with = None
            self._stop_at = None
            self._late = late
            self._late_cancel = self._scheduler.after(self.config.late_hook_window_s, self._on_late_expiry)
            self._log(
                f"no hook before fallback; assuming empty chunk (chunk_tag={late['chunk_tag']}); "
                + (f"restarting under tag={self._tag}" if restart is not None else "going idle")
            )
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
            if late is None:
                return
            try:
                self._log_markers(late["markers"], late["chunk_tag"], "")
            except Exception:
                pass
            self._log(f"late hook window expired for chunk_tag={late['chunk_tag']}")

    def _commit_late(self, text: str) -> dict[str, Any]:
        self._cancel("_late_cancel")
        late, self._late = self._late, None
        assert late is not None
        formatted = format_chunk(text, late["chunk_tag"], late["paragraph_end"])
        self._log_markers(late["markers"], late["chunk_tag"], text)
        self._log(f"late hook commit chunk_tag={late['chunk_tag']} paragraph_end={late['paragraph_end']} state={self.state}")
        if formatted:
            self.injector.send(INSERT_PREPARE)
        return self._reply(True, text=formatted)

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
                    self.state = IDLE
                    self._tag = "prose"
                    self._chunk_tag = None
                    self._paragraph_end = False
                    self._restart_with = None
                    self._log(f"commit while recording without stop request chunk_tag={chunk_tag}")
                else:  # FINISHING
                    chunk_tag = self._chunk_tag or self._tag
                    paragraph_end = self._paragraph_end
                    restart_with = self._restart_with
                    self._cancel("_fallback_cancel")
                    self._chunk_tag = None
                    self._paragraph_end = False
                    latency = max(0.0, now - self._stop_at) if self._stop_at is not None else 0.0
                    self._stop_at = None
                    if self._last_latency_s == 0.0 or latency > 0:
                        self._last_latency_s = latency
                    self._log(
                        f"hook commit after {latency:.2f}s chunk_tag={chunk_tag} "
                        f"paragraph_end={paragraph_end} restart={restart_with is not None}"
                    )
                    if restart_with is None:
                        self.state = IDLE
                        self._restart_with = None

                formatted = format_chunk(text, chunk_tag, paragraph_end=paragraph_end)
                self._log_pending(chunk_tag, text)

                if self.state == FINISHING and restart_with is not None:
                    self._restart_with = restart_with
                    self._schedule_restart()
                if formatted:
                    self.injector.send(INSERT_PREPARE)
                return self._reply(True, text=formatted)
            except Exception as exc:
                return self._fail(exc)

    def marker(self) -> dict[str, Any]:
        with self._lock:
            try:
                number = self.markers.next_number()
                self.injector.send(INSERT_PREPARE)
                self.paster.paste(f"[M{number}]")
                self.injector.send(MARKER_TAIL)
                if self.state in (RECORDING, FINISHING):
                    self._pending_markers.append(number)
                elif self._late is not None:
                    self._late["markers"].append(number)
                else:
                    self.markers.log(number, self._tag, "", now=self._now())
                self.cues.play("marker")
                self._log(f"marker M{number} state={self.state} tag={self._tag}")
                return self._reply(True, marker=number)
            except Exception as exc:
                return self._fail(exc)
