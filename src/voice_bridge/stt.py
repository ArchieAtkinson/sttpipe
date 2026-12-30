from __future__ import annotations

import base64
import json
import queue
import subprocess
import sys
import threading
from collections.abc import Callable, Sequence
from typing import Any, Protocol

from voice_bridge.plugin_api import SttToken


class SttWorker(Protocol):
    def start(
        self,
        *,
        on_update: Callable[[int, str, str, list[SttToken]], None],
        on_final: Callable[[int, str, list[SttToken]], None],
        on_error: Callable[[Exception], None],
        on_ready: Callable[[], None] | None = None,
    ) -> None: ...

    def begin(self, segment: int, stream: dict[str, Any]) -> None: ...

    def feed(self, segment: int, samples: bytes) -> None: ...

    def end(self, segment: int) -> None: ...

    def cancel(self, segment: int) -> None: ...

    def close(self) -> None: ...


def _stderr(message: str) -> None:
    print(f"voice-bridge: stt: {message}", file=sys.stderr, flush=True)


def _parse_tokens(event: dict[str, Any]) -> list[SttToken]:
    tokens: list[SttToken] = []
    for row in event.get("tokens") or []:
        t0_ms = row.get("t0_ms")
        t1_ms = row.get("t1_ms")
        tokens.append(
            SttToken(
                text=str(row.get("text", "")),
                t0_ms=None if t0_ms is None else int(t0_ms),
                t1_ms=None if t1_ms is None else int(t1_ms),
            )
        )
    return tokens


class SttProcess:
    """Client for the native streaming worker (NDJSON over stdin/stdout)."""

    def __init__(
        self,
        command: Sequence[str],
        popen: Callable[..., Any] = subprocess.Popen,
        log: Callable[[str], None] = _stderr,
    ) -> None:
        self.command = list(command)
        self._popen = popen
        self._log = log
        self._proc: Any | None = None
        self._out: queue.Queue[dict[str, Any] | None] = queue.Queue()
        self._writer: threading.Thread | None = None
        self._reader: threading.Thread | None = None
        self._stderr: threading.Thread | None = None
        self._closing = False
        self._on_update: Callable[[int, str, str, list[SttToken]], None] | None = None
        self._on_final: Callable[[int, str, list[SttToken]], None] | None = None
        self._on_error: Callable[[Exception], None] | None = None
        self._on_ready: Callable[[], None] | None = None

    @property
    def started(self) -> bool:
        return self._proc is not None

    def start(
        self,
        *,
        on_update: Callable[[int, str, str, list[SttToken]], None],
        on_final: Callable[[int, str, list[SttToken]], None],
        on_error: Callable[[Exception], None],
        on_ready: Callable[[], None] | None = None,
    ) -> None:
        if self._proc is not None:
            raise RuntimeError("stt worker already started")
        self._on_update = on_update
        self._on_final = on_final
        self._on_error = on_error
        self._on_ready = on_ready
        self._closing = False
        self._proc = self._popen(
            self.command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
        self._writer = threading.Thread(target=self._write_loop, name="voice-bridge-stt-in", daemon=True)
        self._reader = threading.Thread(target=self._read_loop, name="voice-bridge-stt-out", daemon=True)
        self._stderr = threading.Thread(target=self._stderr_loop, name="voice-bridge-stt-err", daemon=True)
        self._writer.start()
        self._reader.start()
        self._stderr.start()

    def _send(self, message: dict[str, Any]) -> None:
        if self._closing:
            return
        self._out.put(message)

    def begin(self, segment: int, stream: dict[str, Any]) -> None:
        self._send({"cmd": "begin", "segment": segment, "stream": stream})

    def feed(self, segment: int, samples: bytes) -> None:
        self._send({"cmd": "audio", "segment": segment, "pcm": base64.b64encode(samples).decode("ascii")})

    def end(self, segment: int) -> None:
        self._send({"cmd": "end", "segment": segment})

    def cancel(self, segment: int) -> None:
        self._send({"cmd": "cancel", "segment": segment})

    def _write_loop(self) -> None:
        assert self._proc is not None and self._proc.stdin is not None
        while True:
            message = self._out.get()
            if message is None:
                break
            try:
                line = json.dumps(message, separators=(",", ":")).encode() + b"\n"
                self._proc.stdin.write(line)
                self._proc.stdin.flush()
            except Exception as exc:
                if not self._closing and self._on_error is not None:
                    self._on_error(exc)
                break

    def _stderr_loop(self) -> None:
        assert self._proc is not None and self._proc.stderr is not None
        try:
            for raw in self._proc.stderr:
                line = raw.decode("utf-8", "replace").rstrip()
                if line:
                    self._log(line)
        except Exception:
            pass

    def _read_loop(self) -> None:
        assert self._proc is not None and self._proc.stdout is not None
        try:
            for raw in self._proc.stdout:
                line = raw.strip()
                if not line:
                    continue
                try:
                    event = json.loads(line)
                except Exception as exc:
                    self._fail(RuntimeError(f"bad stt event: {line[:200]!r}: {exc}"))
                    return
                kind = event.get("event")
                try:
                    if kind == "ready":
                        if self._on_ready is not None:
                            self._on_ready()
                    elif kind == "update":
                        if self._on_update is not None:
                            self._on_update(
                                int(event["segment"]),
                                str(event.get("committed", "")),
                                str(event.get("tentative", "")),
                                _parse_tokens(event),
                            )
                    elif kind == "final":
                        if self._on_final is not None:
                            self._on_final(
                                int(event["segment"]),
                                str(event.get("text", "")),
                                _parse_tokens(event),
                            )
                    elif kind == "error":
                        self._fail(RuntimeError(str(event.get("message", "stt worker error"))))
                        return
                except Exception as exc:
                    self._fail(exc)
                    return
        except Exception as exc:
            if not self._closing:
                self._fail(exc)
            return
        if not self._closing:
            self._fail(RuntimeError("stt worker exited"))

    def _fail(self, exc: Exception) -> None:
        if not self._closing and self._on_error is not None:
            self._on_error(exc)

    def close(self) -> None:
        self._closing = True
        self._out.put({"cmd": "shutdown"})
        self._out.put(None)
        if self._writer is not None:
            self._writer.join(timeout=1)
        proc, self._proc = self._proc, None
        if proc is not None:
            try:
                if proc.stdin is not None:
                    proc.stdin.close()
            except Exception:
                pass
            try:
                proc.wait(timeout=1)
            except Exception:
                try:
                    proc.terminate()
                    proc.wait(timeout=1)
                except Exception:
                    try:
                        proc.kill()
                    except Exception:
                        pass
        for thread in (self._reader, self._stderr):
            if thread is not None and thread is not threading.current_thread():
                thread.join(timeout=1)
