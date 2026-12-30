from __future__ import annotations

import array
import math
import subprocess
import wave
from collections.abc import Callable, Sequence
from pathlib import Path
from typing import Any

TONE_SPECS: dict[str, tuple[int, int]] = {
    "prose": (660, 90),
    "comment": (520, 90),
    "thought": (440, 120),
    "marker": (880, 60),
    "error": (220, 220),
}


def write_tone(path: Path, freq_hz: int, duration_ms: int, sample_rate: int = 44100) -> None:
    frames = sample_rate * duration_ms // 1000
    amplitude = int(0.2 * 32767)
    step = 2.0 * math.pi * freq_hz / sample_rate
    samples = array.array("h", (int(amplitude * math.sin(step * i)) for i in range(frames)))
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(sample_rate)
        out.writeframes(samples.tobytes())


class CuePlayer:
    def __init__(self, player_cmd: Sequence[str], cue_dir: Path, run: Callable[..., Any] = subprocess.run) -> None:
        self.player_cmd = tuple(player_cmd)
        self.cue_dir = cue_dir
        self._run = run

    def play(self, cue: str) -> None:
        if cue not in TONE_SPECS:
            raise ValueError(f"unknown cue: {cue!r}")
        path = self.cue_dir / f"{cue}.wav"
        if not path.exists():
            freq_hz, duration_ms = TONE_SPECS[cue]
            write_tone(path, freq_hz, duration_ms)
        try:
            self._run([*self.player_cmd, str(path)], check=False)
        except (OSError, subprocess.SubprocessError):
            pass
