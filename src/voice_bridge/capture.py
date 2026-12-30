from __future__ import annotations

import subprocess
import threading
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any, Protocol

SAMPLE_RATE = 16000
BYTES_PER_SAMPLE = 4


@dataclass(frozen=True)
class AudioFrame:
    start_sample: int
    samples: bytes

    @property
    def num_samples(self) -> int:
        return len(self.samples) // BYTES_PER_SAMPLE

    @property
    def end_sample(self) -> int:
        return self.start_sample + self.num_samples


class Capture(Protocol):
    def start(
        self,
        on_frame: Callable[[AudioFrame], None],
        on_error: Callable[[Exception], None] | None = None,
    ) -> None: ...

    def stop(self) -> None: ...


class PwRecordCapture:
    """PipeWire microphone capture as 16 kHz mono f32le frames.

    PipeWire performs the sample-rate and sample-format conversion, so the
    daemon only has to handle one fixed format. Each run has its own stop
    event and process reference, so a quick stop/start cannot cross-wire two
    reader threads.
    """

    def __init__(
        self,
        binary: str = "pw-record",
        target: str | None = None,
        chunk_ms: int = 80,
        popen: Callable[..., Any] = subprocess.Popen,
    ) -> None:
        self.binary = binary
        self.target = target
        self.chunk_ms = chunk_ms
        self._popen = popen
        self._proc: Any | None = None
        self._run_stop: threading.Event | None = None
        self._thread: threading.Thread | None = None

    def command(self) -> list[str]:
        argv = [
            self.binary,
            "--raw",
            "--format",
            "f32",
            "--rate",
            str(SAMPLE_RATE),
            "--channels",
            "1",
            "--latency",
            "20ms",
        ]
        if self.target:
            argv += ["--target", self.target]
        argv.append("-")
        return argv

    def start(
        self,
        on_frame: Callable[[AudioFrame], None],
        on_error: Callable[[Exception], None] | None = None,
    ) -> None:
        if self._thread is not None and self._thread.is_alive():
            raise RuntimeError("capture already started")
        stop_event = threading.Event()
        proc = self._popen(
            self.command(),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        self._proc = proc
        self._run_stop = stop_event
        self._thread = threading.Thread(
            target=self._pump,
            args=(proc, stop_event, on_frame, on_error),
            name="voice-bridge-capture",
            daemon=True,
        )
        self._thread.start()

    def _pump(
        self,
        proc: Any,
        stop_event: threading.Event,
        on_frame: Callable[[AudioFrame], None],
        on_error: Callable[[Exception], None] | None,
    ) -> None:
        frame_bytes = SAMPLE_RATE * BYTES_PER_SAMPLE * self.chunk_ms // 1000
        start = 0
        try:
            while not stop_event.is_set():
                data = self._read_exact(proc, stop_event, frame_bytes)
                if len(data) != frame_bytes:
                    break
                on_frame(AudioFrame(start, data))
                start += len(data) // BYTES_PER_SAMPLE
            if stop_event.is_set():
                return
            stderr = b""
            try:
                if proc.stderr is not None:
                    stderr = proc.stderr.read() or b""
            except Exception:
                pass
            detail = stderr.decode("utf-8", "replace").strip()
            raise RuntimeError(f"pw-record stopped unexpectedly{': ' + detail if detail else ''}")
        except Exception as exc:
            if not stop_event.is_set() and on_error is not None:
                on_error(exc)

    def _read_exact(self, proc: Any, stop_event: threading.Event, size: int) -> bytes:
        if proc.stdout is None:
            return b""
        parts: list[bytes] = []
        remaining = size
        while remaining > 0 and not stop_event.is_set():
            chunk = proc.stdout.read(remaining)
            if not chunk:
                break
            parts.append(chunk)
            remaining -= len(chunk)
        return b"".join(parts)

    def stop(self) -> None:
        event, self._run_stop = self._run_stop, None
        if event is not None:
            event.set()
        proc, self._proc = self._proc, None
        self._thread = None
        if proc is not None:
            try:
                proc.terminate()
                proc.wait(timeout=2)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass


def frame_samples(frame: AudioFrame, start_sample: int, end_sample: int) -> bytes:
    """Return the sample-aligned slice of *frame* between the two positions."""
    offset = max(0, start_sample - frame.start_sample) * BYTES_PER_SAMPLE
    end = min(frame.num_samples, end_sample - frame.start_sample) * BYTES_PER_SAMPLE
    return frame.samples[offset:end]
