from __future__ import annotations

import queue
import subprocess
import threading
import time
from collections.abc import Callable, Sequence
from dataclasses import dataclass
from typing import Any, Protocol


@dataclass(frozen=True)
class Key:
    name: str
    mods: tuple[str, ...] = ()


@dataclass(frozen=True)
class Text:
    text: str


Step = Key | Text


class Injector(Protocol):
    def send(self, steps: Sequence[Step]) -> None: ...


def _argv(binary: str, step: Step) -> list[str] | None:
    if isinstance(step, Key):
        argv = [binary]
        for mod in step.mods:
            argv += ["-M", mod]
        argv += ["-k", step.name]
        for mod in step.mods:
            argv += ["-m", mod]
        return argv
    if not step.text:
        return None
    return [binary, "--", step.text]


class WtypeInjector:
    def __init__(
        self,
        binary: str = "wtype",
        delay_s: float = 0.025,
        run: Callable[..., Any] = subprocess.run,
        sleep: Callable[[float], None] = time.sleep,
    ) -> None:
        self.binary = binary
        self.delay_s = delay_s
        self._run = run
        self._sleep = sleep

    def send(self, steps: Sequence[Step]) -> None:
        pending = [step for step in steps if _argv(self.binary, step) is not None]
        for index, step in enumerate(pending):
            argv = _argv(self.binary, step)
            assert argv is not None
            self._run(argv, check=True)
            if index < len(pending) - 1:
                self._sleep(self.delay_s)


def is_text_only(steps: Sequence[Step]) -> bool:
    return all(
        isinstance(step, Text) or (isinstance(step, Key) and step.name == "Return")
        for step in steps
    )


def merge_text_steps(first: Sequence[Step], second: Sequence[Step]) -> list[Step]:
    merged = list(first)
    for step in second:
        if isinstance(step, Text) and merged and isinstance(merged[-1], Text):
            merged[-1] = Text(merged[-1].text + step.text)
        else:
            merged.append(step)
    return merged


class AsyncInjector:
    """Serialises wtype calls on a worker thread and coalesces queued text."""

    def __init__(self, inner: Any) -> None:
        self._inner = inner
        self._queue: queue.Queue[list[Step] | None] = queue.Queue()
        self._thread: threading.Thread | None = None
        self._closed = False
        self._failed = False
        self._on_error: Callable[[Exception], None] | None = None

    def set_error_callback(self, callback: Callable[[Exception], None] | None) -> None:
        self._on_error = callback

    def start(self) -> None:
        if self._thread is not None and self._thread.is_alive():
            return
        self._closed = False
        self._failed = False
        self._thread = threading.Thread(
            target=self._run, name="voice-bridge-typing", daemon=True
        )
        self._thread.start()

    def send(self, steps: Sequence[Step]) -> None:
        if self._closed or self._failed:
            return
        if self._thread is None:
            self.start()
        self._queue.put(list(steps))

    def _run(self) -> None:
        sentinel = False
        carry: list[Step] | None = None
        while not sentinel:
            item = carry if carry is not None else self._queue.get()
            carry = None
            if item is None:
                return
            if self._failed:
                continue
            if is_text_only(item):
                while True:
                    try:
                        nxt = self._queue.get_nowait()
                    except queue.Empty:
                        break
                    if nxt is None:
                        sentinel = True
                        break
                    if is_text_only(nxt):
                        item = merge_text_steps(item, nxt)
                    else:
                        carry = nxt
                        break
            try:
                self._inner.send(item)
            except Exception as exc:
                self._failed = True
                if self._on_error is not None:
                    self._on_error(exc)
        # A close sentinel was consumed while coalescing; nothing remains.

    def close(self) -> None:
        self._closed = True
        thread = self._thread
        if thread is None:
            return
        self._queue.put(None)
        if thread is not threading.current_thread():
            thread.join(timeout=2)
