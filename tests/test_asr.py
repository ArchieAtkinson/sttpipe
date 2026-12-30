import array
import sys
import types
import wave

import pytest
from voice_bridge.asr import SherpaTranscriber

MODEL_FILES = ("encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt")


def _fake_sherpa_onnx(captured):
    class FakeStream:
        def __init__(self):
            self.result = types.SimpleNamespace(text=" hello world ")
            self.accepted = None
            self.decoded = False

        def accept_waveform(self, sample_rate, samples):
            self.accepted = (sample_rate, samples)

    class FakeRecognizer:
        def create_stream(self):
            return FakeStream()

        def decode_stream(self, stream):
            stream.decoded = True

    def from_transducer(**kwargs):
        captured.update(kwargs)
        return FakeRecognizer()

    fake = types.ModuleType("sherpa_onnx")
    fake.OfflineRecognizer = types.SimpleNamespace(from_transducer=staticmethod(from_transducer))
    return fake


def _write_wav(path, samples, sample_rate=16000):
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(sample_rate)
        out.writeframes(array.array("h", samples).tobytes())


def test_transcribe_uses_nemo_transducer_recognizer(tmp_path, monkeypatch):
    model_dir = tmp_path / "model"
    model_dir.mkdir()
    for name in MODEL_FILES:
        (model_dir / name).write_bytes(b"")
    wav_path = tmp_path / "x.wav"
    _write_wav(wav_path, [0, 16384, -16384])
    captured = {}
    monkeypatch.setitem(sys.modules, "sherpa_onnx", _fake_sherpa_onnx(captured))

    text = SherpaTranscriber(model_dir).transcribe(wav_path)

    assert text == "hello world"
    assert captured["model_type"] == "nemo_transducer"
    assert captured["encoder"].endswith("encoder.int8.onnx")
    assert captured["decoder"].endswith("decoder.int8.onnx")
    assert captured["joiner"].endswith("joiner.int8.onnx")
    assert captured["tokens"].endswith("tokens.txt")
    assert captured["num_threads"] == 2
    assert captured["sample_rate"] == 16000
    assert captured["feature_dim"] == 80
    assert captured["decoding_method"] == "greedy_search"


def test_constructor_is_lazy(tmp_path):
    SherpaTranscriber(tmp_path / "missing-model")


def test_transcribe_without_model_raises_file_not_found(tmp_path):
    with pytest.raises(FileNotFoundError):
        SherpaTranscriber(tmp_path / "missing-model").transcribe(tmp_path / "x.wav")
