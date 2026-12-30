import array
import wave
import pytest
from voice_bridge.cues import CuePlayer, TONE_SPECS, write_tone


def test_write_tone_shape(tmp_path):
    path = tmp_path / "sub" / "tone.wav"
    write_tone(path, 440, 90)
    with wave.open(str(path), "rb") as w:
        assert (w.getnchannels(), w.getsampwidth(), w.getframerate()) == (1, 2, 44100)
        assert w.getnframes() == 44100 * 90 // 1000
        samples = array.array("h", w.readframes(w.getnframes()))
    assert max(abs(s) for s in samples) > 1000


def test_play_writes_and_invokes_player(tmp_path):
    calls = []
    player = CuePlayer(["pw-play"], tmp_path, run=lambda argv, check: calls.append(argv))
    player.play("thought")
    assert calls == [["pw-play", str(tmp_path / "thought.wav")]]
    assert (tmp_path / "thought.wav").exists()
    assert set(TONE_SPECS) == {"prose", "comment", "thought", "marker", "error"}


def test_unknown_cue_raises_and_player_failure_is_swallowed(tmp_path):
    def boom(argv, check):
        raise FileNotFoundError()

    player = CuePlayer(["pw-play"], tmp_path, run=boom)
    with pytest.raises(ValueError):
        player.play("nope")
    player.play("error")
