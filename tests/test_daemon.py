from pathlib import Path
import pytest
from voice_bridge.daemon import Daemon, Mode
from voice_bridge.macros import render_action
from voice_bridge.parser import Action


class FakeHandy:
    def __init__(self):
        self.calls = []
        self.fail_on = None

    def _do(self, name):
        self.calls.append(name)
        if self.fail_on == name:
            raise RuntimeError(f"handy {name} failed")

    def start(self):
        self._do("start")

    def stop(self):
        self._do("stop")

    def cancel(self):
        self._do("cancel")


class FakeInjector:
    def __init__(self):
        self.sent = []

    def send(self, steps):
        self.sent.append(list(steps))


class FakeCapture:
    def __init__(self):
        self.calls = []
        self.path = Path("/tmp/voice-bridge-test.wav")

    def start(self):
        self.calls.append("start")

    def stop(self):
        self.calls.append("stop")
        return self.path

    def cancel(self):
        self.calls.append("cancel")


class FakeTranscriber:
    def __init__(self, text="delete paragraph"):
        self.text = text
        self.paths = []

    def transcribe(self, wav_path):
        self.paths.append(wav_path)
        return self.text


class FakeCues:
    def __init__(self):
        self.played = []

    def play(self, cue):
        self.played.append(cue)


@pytest.fixture
def make(config):
    def _make(text="delete paragraph"):
        parts = {
            "handy": FakeHandy(),
            "injector": FakeInjector(),
            "capture": FakeCapture(),
            "transcriber": FakeTranscriber(text),
            "cues": FakeCues(),
        }
        daemon = Daemon(config, parts["handy"], parts["injector"], lambda: parts["capture"], parts["transcriber"], parts["cues"])
        return daemon, parts

    return _make


def test_initial_status(make):
    daemon, _ = make()
    assert daemon.status() == {"ok": True, "mode": "prose"}
    assert daemon.mode is Mode.PROSE


def test_toggle_flips_and_cues(make):
    daemon, p = make()
    assert daemon.mode_toggle() == {"ok": True, "mode": "command"}
    assert daemon.mode_toggle() == {"ok": True, "mode": "prose"}
    assert p["cues"].played == ["command", "prose"]


def test_prose_talk_roundtrip(make):
    daemon, p = make()
    daemon.talk_press()
    daemon.talk_release()
    assert p["handy"].calls == ["start", "stop"]


def test_command_roundtrip_injects_macro(make, config):
    daemon, p = make("delete paragraph")
    daemon.mode_toggle()
    daemon.talk_press()
    assert daemon.talk_release() == {"ok": True, "mode": "command"}
    assert p["capture"].calls == ["start", "stop"]
    assert p["transcriber"].paths == [Path("/tmp/voice-bridge-test.wav")]
    assert p["injector"].sent == [render_action(Action("delete_paragraph"), config)]
    assert p["cues"].played == ["command"]


def test_unknown_command_plays_error_and_injects_nothing(make):
    daemon, p = make("the quick brown fox")
    daemon.mode_toggle()
    daemon.talk_press()
    assert daemon.talk_release() == {"ok": True, "mode": "command"}
    assert p["injector"].sent == []
    assert p["cues"].played == ["command", "error"]


def test_double_press_and_stray_release(make):
    daemon, p = make()
    daemon.talk_release()
    daemon.talk_press()
    daemon.talk_press()
    daemon.talk_release()
    daemon.talk_release()
    assert p["handy"].calls == ["start", "stop"]


def test_toggle_cancels_prose_recording(make):
    daemon, p = make()
    daemon.talk_press()
    assert daemon.mode_toggle() == {"ok": True, "mode": "command"}
    daemon.talk_release()
    assert p["handy"].calls == ["start", "cancel"]


def test_toggle_cancels_command_recording(make):
    daemon, p = make("delete paragraph")
    daemon.mode_toggle()
    daemon.talk_press()
    assert daemon.mode_toggle() == {"ok": True, "mode": "prose"}
    daemon.talk_release()
    assert p["capture"].calls == ["start", "cancel"]
    assert p["transcriber"].paths == []
    assert p["injector"].sent == []


def test_handy_failure_cancels_and_recovers(make):
    daemon, p = make()
    daemon.talk_press()
    p["handy"].fail_on = "stop"
    assert daemon.talk_release() == {"ok": False, "mode": "prose", "error": "handy stop failed"}
    assert p["handy"].calls == ["start", "stop", "cancel"]
    assert p["cues"].played == ["error"]
    p["handy"].fail_on = None
    daemon.talk_press()
    daemon.talk_release()
    assert p["handy"].calls == ["start", "stop", "cancel", "start", "stop"]


def test_transcriber_failure_errors_and_recovers(make, config):
    daemon, p = make()

    def boom(_):
        raise RuntimeError("asr exploded")

    p["transcriber"].transcribe = boom
    daemon.mode_toggle()
    daemon.talk_press()
    assert daemon.talk_release() == {"ok": False, "mode": "command", "error": "asr exploded"}
    assert p["cues"].played == ["command", "error"]
    p["transcriber"].transcribe = lambda _: "delete paragraph"
    daemon.talk_press()
    daemon.talk_release()
    assert p["injector"].sent == [render_action(Action("delete_paragraph"), config)]


def test_capture_stop_failure_cancels_and_recovers(make, config):
    daemon, p = make("delete paragraph")

    def boom():
        p["capture"].calls.append("stop")
        raise RuntimeError("stop failed")

    p["capture"].stop = boom
    daemon.mode_toggle()
    daemon.talk_press()
    assert daemon.talk_release() == {"ok": False, "mode": "command", "error": "stop failed"}
    assert p["capture"].calls == ["start", "stop", "cancel"]
    assert p["cues"].played == ["command", "error"]
    p["capture"].stop = lambda: (p["capture"].calls.append("stop") or p["capture"].path)
    daemon.talk_press()
    daemon.talk_release()
    assert p["injector"].sent == [render_action(Action("delete_paragraph"), config)]


def test_command_recording_is_deleted_on_success(make, tmp_path):
    daemon, p = make("delete paragraph")
    wav = tmp_path / "cmd.wav"
    wav.write_bytes(b"audio")
    p["capture"].path = wav
    daemon.mode_toggle()
    daemon.talk_press()
    daemon.talk_release()
    assert not wav.exists()


def test_command_recording_is_deleted_on_no_match(make, tmp_path):
    daemon, p = make("not a command")
    wav = tmp_path / "cmd.wav"
    wav.write_bytes(b"audio")
    p["capture"].path = wav
    daemon.mode_toggle()
    daemon.talk_press()
    daemon.talk_release()
    assert not wav.exists()


def test_command_recording_is_deleted_on_asr_failure(make, tmp_path):
    daemon, p = make("delete paragraph")
    wav = tmp_path / "cmd.wav"
    wav.write_bytes(b"audio")
    p["capture"].path = wav

    def boom(_):
        raise RuntimeError("asr exploded")

    p["transcriber"].transcribe = boom
    daemon.mode_toggle()
    daemon.talk_press()
    assert daemon.talk_release() == {"ok": False, "mode": "command", "error": "asr exploded"}
    assert not wav.exists()


def test_injector_failure_errors_and_recovers(make, config):
    daemon, p = make()

    def boom(steps):
        raise RuntimeError("wtype missing")

    p["injector"].send = boom
    daemon.mode_toggle()
    daemon.talk_press()
    assert daemon.talk_release() == {"ok": False, "mode": "command", "error": "wtype missing"}
    assert p["cues"].played == ["command", "error"]
    p["injector"].send = lambda steps: p["injector"].sent.append(list(steps))
    daemon.talk_press()
    daemon.talk_release()
    assert p["injector"].sent == [render_action(Action("delete_paragraph"), config)]
