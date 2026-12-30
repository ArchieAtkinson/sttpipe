from __future__ import annotations

import math
import sys
import threading
from array import array
from collections import deque
from collections.abc import Callable
from dataclasses import dataclass, field
from datetime import datetime
from typing import Any

from voice_bridge.capture import BYTES_PER_SAMPLE, SAMPLE_RATE, AudioFrame, frame_samples
from voice_bridge.config import Config
from voice_bridge.formatting import TAGS, IncrementalFormatter
from voice_bridge.wtype import Key, Step, Text

IDLE = "idle"
RECORDING = "recording"
LEVEL_FLOOR_DBFS = -60.0
LEVEL_CEILING_DBFS = -6.0
LEVEL_ATTACK = 0.5
LEVEL_RELEASE = 0.15
# Stop rather than hold more than ~30 s of audio while waiting for segment finals.
MAX_UNSENT_FRAMES = 375

# Esc from insert mode returns to the same caret; in normal/select mode Esc is a
# no-op there and i enters insert at the caret (or before the selection).
INSERT_PREPARE = [Key("Escape"), Key("Escape"), Text("i")]
MARKER_TAIL = [Key("Escape"), Key("s", ("ctrl",)), Text("i")]


def _stderr_log(message: str) -> None:
    print(f"voice-bridge: {message}", file=sys.stderr, flush=True)


def text_steps(text: str) -> list[Step]:
    """Steps that type text, using Return for newlines (no insert preparation)."""
    steps: list[Step] = []
    parts = text.split("\n")
    for index, part in enumerate(parts):
        if part:
            steps.append(Text(part))
        if index < len(parts) - 1:
            steps.append(Key("Return"))
    return steps


def type_steps(text: str) -> list[Step]:
    """Steps that enter insert mode and type text, using Return for newlines."""
    return [*INSERT_PREPARE, *text_steps(text)]


def frame_level(samples: bytes) -> float:
    """Map the RMS level of an f32le frame to a 0..1 meter value."""
    values = array("f")
    values.frombytes(samples[: len(samples) - len(samples) % BYTES_PER_SAMPLE])
    if sys.byteorder != "little":
        values.byteswap()
    if not values:
        return 0.0
    rms = math.sqrt(sum(value * value for value in values) / len(values))
    if rms <= 1e-5:
        return 0.0
    dbfs = 20.0 * math.log10(rms)
    return max(0.0, min(1.0, (dbfs - LEVEL_FLOOR_DBFS) / (LEVEL_CEILING_DBFS - LEVEL_FLOOR_DBFS)))


def marker_steps(number: int) -> list[Step]:
    return [*INSERT_PREPARE, Text(f"[M{number}] "), *MARKER_TAIL]


@dataclass
class Boundary:
    at_sample: int
    next_tag: str | None
    paragraph_end: bool = False
    marker: int | None = None


@dataclass
class Segment:
    id: int
    tag: str
    start_sample: int
    formatter: IncrementalFormatter = field(init=False)
    raw_fed: str = ""
    ending: bool = False
    insert_ready: bool = False

    def __post_init__(self) -> None:
        self.formatter = IncrementalFormatter(self.tag)


class Daemon:
    """Owns live capture, streaming STT, segment boundaries and text injection."""

    def __init__(
        self,
        config: Config,
        capture: Any,
        stt: Any,
        injector: Any,
        cues: Any,
        markers: Any,
        now: Callable[[], datetime] | None = None,
        log: Callable[[str], None] | None = None,
        stt_factory: Callable[[], Any] | None = None,
    ) -> None:
        self.config = config
        self.capture = capture
        self.stt = stt
        self._stt_factory = stt_factory
        self.injector = injector
        self.cues = cues
        self.markers = markers
        self._now = now or datetime.now
        self._log = log or _stderr_log
        self._lock = threading.RLock()
        self.state = IDLE
        self._tag = "prose"
        self._stt_started = False
        self._stt_error: Exception | None = None
        self._segment: Segment | None = None
        self._next_segment_id = 0
        self._next_boundary: Boundary | None = None
        self._pending_boundaries: deque[Boundary] = deque()
        self._queued_audio: deque[AudioFrame] = deque()
        self._feed_buffer = bytearray()
        self._segment_sent_until = 0
        self._captured_samples = 0
        self._accepting_audio = False
        self._stopping = False
        self._input_level = 0.0
        set_error_callback = getattr(self.injector, "set_error_callback", None)
        if set_error_callback is not None:
            set_error_callback(self._on_typing_error)

    # ---- helpers -------------------------------------------------------
    def _reply(self, ok: bool = True, error: str | None = None, **extra: Any) -> dict[str, Any]:
        reply: dict[str, Any] = {
            "ok": ok,
            "state": self.state,
            "tag": self._tag,
            "input_level": round(self._input_level, 3),
        }
        if error is not None:
            reply["error"] = error
        reply.update(extra)
        return reply

    def _new_segment(self, tag: str, start_sample: int) -> Segment:
        segment = Segment(self._next_segment_id, tag, start_sample)
        self._next_segment_id += 1
        return segment

    def _type_for_segment(self, segment: Segment, text: str) -> None:
        if not text:
            return
        if segment.insert_ready:
            self.injector.send(text_steps(text))
        else:
            self.injector.send(type_steps(text))
            segment.insert_ready = True

    def _write_marker(self, number: int, tag: str, text: str) -> None:
        self.injector.send(marker_steps(number))
        self.markers.log(number, tag, text, now=self._now())

    def _stream_spec(self) -> dict[str, Any]:
        if self.config.stt_stream_mode == "cache_aware":
            return {"mode": "cache_aware", "att_right": self.config.stt_att_right}
        return {
            "mode": "buffered",
            "left_ms": self.config.stt_left_ms,
            "chunk_ms": self.config.stt_chunk_ms,
            "right_ms": self.config.stt_right_ms,
        }

    def _buffer_audio(self, segment_id: int, data: bytes) -> None:
        self._feed_buffer.extend(data)
        feed_bytes = max(1, self.config.stt_feed_ms) * SAMPLE_RATE * BYTES_PER_SAMPLE // 1000
        if len(self._feed_buffer) >= feed_bytes:
            self.stt.feed(segment_id, bytes(self._feed_buffer))
            self._feed_buffer.clear()

    def _flush_audio(self, segment_id: int) -> None:
        if self._feed_buffer:
            self.stt.feed(segment_id, bytes(self._feed_buffer))
            self._feed_buffer.clear()

    def _start_capture(self) -> None:
        self._accepting_audio = True
        self.capture.start(self._on_frame, self._on_capture_error)

    def _stop_capture(self) -> None:
        self._accepting_audio = False
        try:
            self.capture.stop()
        except Exception:
            pass

    # ---- worker/capture lifecycle -------------------------------------
    def _start_stt_callbacks(self) -> None:
        self.stt.start(
            on_update=self._on_update,
            on_final=self._on_final,
            on_error=self._on_stt_error,
            on_ready=self._on_ready,
        )

    def prepare(self) -> None:
        """Warm the worker/model without starting a session."""
        with self._lock:
            try:
                self._ensure_stt()
            except Exception as exc:
                self._stt_error = exc
                self._log(f"stt worker failed to start: {exc}")

    def close(self) -> None:
        with self._lock:
            self._stop_capture()
            self._accepting_audio = False
        try:
            self.stt.close()
        except Exception:
            pass

    def _ensure_stt(self) -> None:
        if self._stt_error is not None:
            if self._stt_factory is None:
                raise RuntimeError(f"stt worker unavailable: {self._stt_error}")
            self._log(f"restarting stt worker after: {self._stt_error}")
            try:
                self.stt.close()
            except Exception:
                pass
            self.stt = self._stt_factory()
            self._stt_started = False
            self._stt_error = None
        if not self._stt_started:
            self._start_stt_callbacks()
            self._stt_started = True

    def _fail(self, exc: Exception) -> dict[str, Any]:
        with self._lock:
            segment, self._segment = self._segment, None
            if segment is not None:
                if not segment.ending:
                    try:
                        self.stt.cancel(segment.id)
                    except Exception:
                        pass
                try:
                    self._type_for_segment(segment, segment.formatter.finish())
                except Exception:
                    pass
            self._stop_capture()
            self._feed_buffer.clear()
            self._queued_audio.clear()
            self._pending_boundaries.clear()
            self._next_boundary = None
            self._stopping = False
            self._accepting_audio = False
            self.state = IDLE
            self._tag = "prose"
            self._input_level = 0.0
            try:
                self.cues.play("error")
            except Exception:
                pass
            self._log(f"error: {exc}")
            return self._reply(False, str(exc))

    # ---- audio pump ----------------------------------------------------
    def _pump(self) -> None:
        while self._segment is not None and not self._segment.ending:
            segment = self._segment
            limit = self._next_boundary.at_sample if self._next_boundary is not None else None
            while self._queued_audio:
                frame = self._queued_audio[0]
                if frame.end_sample <= self._segment_sent_until:
                    self._queued_audio.popleft()
                    continue
                if limit is not None and frame.start_sample >= limit:
                    break
                send_start = max(frame.start_sample, self._segment_sent_until)
                send_end = min(frame.end_sample, limit) if limit is not None else frame.end_sample
                if send_end <= send_start:
                    break
                data = frame_samples(frame, send_start, send_end)
                if data:
                    self._buffer_audio(segment.id, data)
                self._segment_sent_until = send_end
                if send_end >= frame.end_sample:
                    self._queued_audio.popleft()
                else:
                    offset = (send_end - frame.start_sample) * BYTES_PER_SAMPLE
                    self._queued_audio[0] = AudioFrame(send_end, frame.samples[offset:])
                    break
            if limit is not None and self._segment_sent_until >= limit:
                self._flush_audio(segment.id)
                segment.ending = True
                self.stt.end(segment.id)
                self._log(
                    f"segment {segment.id} ending tag={segment.tag} "
                    f"marker={self._next_boundary.marker if self._next_boundary else None} "
                    f"at={limit}"
                )
                break
            break

    def _on_frame(self, frame: AudioFrame) -> None:
        with self._lock:
            try:
                if not self._accepting_audio or self.state != RECORDING or self._stopping:
                    return
                if self._segment is None:
                    return
                target = frame_level(frame.samples)
                alpha = LEVEL_ATTACK if target > self._input_level else LEVEL_RELEASE
                self._input_level += alpha * (target - self._input_level)
                if target == 0.0 and self._input_level < 0.02:
                    self._input_level = 0.0
                self._captured_samples = max(self._captured_samples, frame.end_sample)
                self._queued_audio.append(frame)
                if len(self._queued_audio) > MAX_UNSENT_FRAMES:
                    raise RuntimeError("more than 30 s of audio is waiting for segment finals; stopping")
                self._pump()
            except Exception as exc:
                self._fail(exc)

    def _on_capture_error(self, exc: Exception) -> None:
        with self._lock:
            if self.state == RECORDING:
                self._fail(exc)

    def _on_ready(self) -> None:
        with self._lock:
            self._log("stt worker ready")

    def _on_stt_error(self, exc: Exception) -> None:
        with self._lock:
            self._stt_error = exc
            if self.state == RECORDING:
                self._fail(exc)
            else:
                self._log(f"stt worker error: {exc}")

    def _on_typing_error(self, exc: Exception) -> None:
        with self._lock:
            if self.state == RECORDING:
                self._fail(exc)
            else:
                self._log(f"typing error: {exc}")

    # ---- STT events ----------------------------------------------------
    def _on_update(self, segment_id: int, committed: str, tentative: str) -> None:
        with self._lock:
            try:
                segment = self._segment
                if segment is None or segment.id != segment_id:
                    return
                if not self.config.live_typing:
                    return
                if not committed.startswith(segment.raw_fed):
                    self._log(f"ignoring non-append committed text for segment {segment_id}")
                    return
                delta = committed[len(segment.raw_fed) :]
                segment.raw_fed = committed
                if delta:
                    self._type_for_segment(segment, segment.formatter.feed(delta))
            except Exception as exc:
                self._fail(exc)

    def _complete_segment(self, segment: Segment, final_text: str) -> str:
        delta = ""
        stable = segment.raw_fed.strip()
        if not segment.raw_fed:
            delta = final_text
        elif final_text.startswith(stable):
            # Leading/trailing whitespace is held by the formatter, never typed.
            # Any whitespace the final text needs is supplied by its suffix.
            segment.formatter.discard_pending_whitespace()
            delta = final_text[len(stable) :]
        else:
            self._log(
                f"segment {segment.id} final text revised the typed prefix; "
                "leaving already typed text and closing the wrapper"
            )
            try:
                self.cues.play("error")
            except Exception:
                pass
        out = segment.formatter.feed(delta) if delta else ""
        return out + segment.formatter.finish()

    def _on_final(self, segment_id: int, text: str) -> None:
        with self._lock:
            try:
                segment = self._segment
                if segment is None or segment.id != segment_id:
                    self._log(f"ignoring final text for stale segment {segment_id}")
                    return
                boundary = self._next_boundary
                if boundary is None:
                    self._log(f"segment {segment_id} finalized without a boundary")
                    return

                output = self._complete_segment(segment, text)
                if segment.formatter.content:
                    output += "\n\n" if boundary.paragraph_end else " "
                self._type_for_segment(segment, output)
                if boundary.marker is not None:
                    self._write_marker(boundary.marker, segment.tag, text)
                self._segment = None

                if boundary.next_tag is None:
                    self.state = IDLE
                    self._tag = "prose"
                    self._input_level = 0.0
                    self._next_boundary = None
                    self._pending_boundaries.clear()
                    self._feed_buffer.clear()
                    self._queued_audio.clear()
                    self._stopping = False
                    self._accepting_audio = False
                    self._log(f"segment {segment.id} committed; session stopped")
                    return

                self._tag = boundary.next_tag
                self._segment = self._new_segment(self._tag, boundary.at_sample)
                self._segment_sent_until = boundary.at_sample
                self.stt.begin(self._segment.id, self._stream_spec())
                self._next_boundary = (
                    self._pending_boundaries.popleft() if self._pending_boundaries else None
                )
                self._log(
                    f"segment {segment.id} committed under tag={segment.tag}; "
                    f"next tag={self._tag}"
                )
                self._pump()
            except Exception as exc:
                self._fail(exc)

    # ---- commands ------------------------------------------------------
    def status(self) -> dict[str, Any]:
        with self._lock:
            return self._reply(True)

    def session_toggle(self) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state == IDLE:
                    self._ensure_stt()
                    self._queued_audio.clear()
                    self._feed_buffer.clear()
                    self._pending_boundaries.clear()
                    self._next_boundary = None
                    self._stopping = False
                    self._captured_samples = 0
                    self._segment_sent_until = 0
                    self._tag = self._tag if self._tag in TAGS else "prose"
                    self._segment = self._new_segment(self._tag, 0)
                    self.state = RECORDING
                    self._input_level = 0.0
                    self.stt.begin(self._segment.id, self._stream_spec())
                    self._start_capture()
                    self.cues.play(self._tag)
                    self._log(f"session started tag={self._tag}")
                    return self._reply(True)
                if self.state == RECORDING and not self._stopping:
                    self._stopping = True
                    self._input_level = 0.0
                    self._add_boundary(
                        Boundary(at_sample=self._captured_samples, next_tag=None, paragraph_end=True)
                    )
                    self._stop_capture()
                    self._log("session stop requested")
                return self._reply(True)
            except Exception as exc:
                return self._fail(exc)

    def _add_boundary(self, boundary: Boundary) -> None:
        if self._segment is None:
            return
        if self._next_boundary is None:
            self._next_boundary = boundary
        else:
            self._pending_boundaries.append(boundary)
        self._pump()

    def end_paragraph(self) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state != RECORDING or self._stopping:
                    return self._reply(True)
                self._tag = "prose"
                self._add_boundary(
                    Boundary(at_sample=self._captured_samples, next_tag="prose", paragraph_end=True)
                )
                return self._reply(True)
            except Exception as exc:
                return self._fail(exc)

    def tag(self, name: str) -> dict[str, Any]:
        with self._lock:
            try:
                if name not in TAGS:
                    raise ValueError(f"unknown tag: {name!r}")
                if self.state != RECORDING:
                    if name != self._tag:
                        self._tag = name
                        self.cues.play(name)
                    return self._reply(True)
                if self._stopping or name == self._tag:
                    return self._reply(True)
                self._tag = name
                self.cues.play(name)
                self._add_boundary(
                    Boundary(at_sample=self._captured_samples, next_tag=name, paragraph_end=False)
                )
                return self._reply(True)
            except Exception as exc:
                return self._fail(exc)

    def marker(self) -> dict[str, Any]:
        with self._lock:
            try:
                if self.state != RECORDING:
                    number = self.markers.next_number()
                    self.cues.play("marker")
                    self._write_marker(number, self._tag, "")
                    self._log(f"marker M{number} written while idle")
                    return self._reply(True, marker=number)
                if self._stopping:
                    return self._reply(True)
                number = self.markers.next_number()
                self.cues.play("marker")
                self._add_boundary(
                    Boundary(
                        at_sample=self._captured_samples,
                        next_tag=self._tag,
                        paragraph_end=False,
                        marker=number,
                    )
                )
                self._log(f"marker M{number} queued at sample {self._captured_samples}")
                return self._reply(True, marker=number)
            except Exception as exc:
                return self._fail(exc)
