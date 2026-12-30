from __future__ import annotations

import array
import wave
from pathlib import Path
from typing import Any, Protocol

_MODEL_FILES = ("encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt")


def _read_wave(path: Path) -> tuple[list[float], int]:
    with wave.open(str(path), "rb") as w:
        if w.getnchannels() != 1 or w.getsampwidth() != 2:
            raise ValueError(f"expected 16-bit mono WAV: {path}")
        sample_rate = w.getframerate()
        frames = w.readframes(w.getnframes())
    pcm = array.array("h")
    pcm.frombytes(frames)
    return [sample / 32768.0 for sample in pcm], sample_rate


class Transcriber(Protocol):
    def transcribe(self, wav_path: Path) -> str: ...


class SherpaTranscriber:
    def __init__(self, model_dir: Path) -> None:
        self.model_dir = Path(model_dir)
        self._recognizer: Any = None

    def _load(self) -> Any:
        if self._recognizer is not None:
            return self._recognizer
        missing = [name for name in _MODEL_FILES if not (self.model_dir / name).is_file()]
        if missing:
            raise FileNotFoundError(self.model_dir)
        import sherpa_onnx

        self._recognizer = sherpa_onnx.OfflineRecognizer.from_transducer(
            encoder=str(self.model_dir / "encoder.int8.onnx"),
            decoder=str(self.model_dir / "decoder.int8.onnx"),
            joiner=str(self.model_dir / "joiner.int8.onnx"),
            tokens=str(self.model_dir / "tokens.txt"),
            num_threads=2,
            sample_rate=16000,
            feature_dim=80,
            decoding_method="greedy_search",
            model_type="nemo_transducer",
        )
        return self._recognizer

    def transcribe(self, wav_path: Path) -> str:
        recognizer = self._load()
        samples, sample_rate = _read_wave(Path(wav_path))
        stream = recognizer.create_stream()
        stream.accept_waveform(sample_rate, samples)
        recognizer.decode_stream(stream)
        return stream.result.text.strip()
