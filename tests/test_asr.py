import pytest
from voice_bridge.asr import SherpaTranscriber


def test_constructor_is_lazy(tmp_path):
    SherpaTranscriber(tmp_path / "missing-model")


def test_transcribe_without_model_raises_file_not_found(tmp_path):
    with pytest.raises(FileNotFoundError):
        SherpaTranscriber(tmp_path / "missing-model").transcribe(tmp_path / "x.wav")
