from datetime import datetime

import pytest
from voice_bridge.daemon import Daemon
from voice_bridge.markers import MarkerStore
from voice_bridge.wtype import Key, Text

NOW = datetime(2026, 12, 30, 12, 34, 56)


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
        self.fail = False

    def send(self, steps):
        if self.fail:
            raise RuntimeError("wtype missing")
        self.sent.append(list(steps))


class FakeCues:
    def __init__(self):
        self.played = []

    def play(self, cue):
        self.played.append(cue)


class FakeScheduler:
    def __init__(self):
        self.timers = []

    def after(self, delay_s, callback):
        timer = {"delay": delay_s, "callback": callback, "cancelled": False}
        self.timers.append(timer)

        def cancel():
            timer["cancelled"] = True

        return cancel

    def pending(self):
        return [t for t in self.timers if not t["cancelled"]]

    def fire(self, index):
        timer = self.timers[index]
        if not timer["cancelled"]:
            timer["callback"]()


@pytest.fixture
def make(config, tmp_path):
    def _make():
        handy = FakeHandy()
        injector = FakeInjector()
        cues = FakeCues()
        scheduler = FakeScheduler()
        markers = MarkerStore(tmp_path / "state" / "markers.md")
        daemon = Daemon(config, handy, injector, cues, markers, scheduler=scheduler, now=lambda: NOW)
        return daemon, {"handy": handy, "injector": injector, "cues": cues, "scheduler": scheduler, "markers": markers}
    return _make


def test_initial_status(make):
    daemon, _ = make()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}


def test_session_starts_handy_and_cues_tag(make):
    daemon, p = make()
    assert daemon.session_toggle() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start"]
    assert p["cues"].played == ["prose"]


def test_session_stops_commits_and_resets(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.session_toggle() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]
    reply = daemon.commit("Hello.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": "Hello.\n\n"}
    assert p["scheduler"].pending() == []


def test_end_paragraph_stops_commits_restarts(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.end_paragraph() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]
    reply = daemon.commit("First paragraph.")
    assert reply == {"ok": True, "state": "finishing", "tag": "prose", "text": "First paragraph.\n\n"}
    pending = p["scheduler"].pending()
    assert len(pending) == 1 and pending[0]["delay"] == 0.5
    p["scheduler"].fire(p["scheduler"].timers.index(pending[0]))
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start"]


def test_mixed_paragraph_across_tag_switches(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")
    out1 = daemon.commit("I had an idea.")["text"]
    p["scheduler"].fire(p["scheduler"].timers.index(p["scheduler"].pending()[0]))
    daemon.tag("comment")
    out2 = daemon.commit("maybe move the opening.")["text"]
    p["scheduler"].fire(p["scheduler"].timers.index(p["scheduler"].pending()[0]))
    daemon.tag("prose")
    out3 = daemon.commit("check this fact.")["text"]
    p["scheduler"].fire(p["scheduler"].timers.index(p["scheduler"].pending()[0]))
    daemon.end_paragraph()
    out4 = daemon.commit("I'll continue.")["text"]
    assert out1 + out2 + out3 + out4 == (
        "I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.\n\n"
    )
    assert daemon.status()["tag"] == "prose"


def test_tag_switch_commits_old_chunk_inline_and_restarts_under_new_tag(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.tag("thought") == {"ok": True, "state": "finishing", "tag": "thought"}
    assert p["handy"].calls == ["start", "stop"]
    assert p["cues"].played == ["prose", "thought"]
    reply = daemon.commit("Lead in.")
    assert reply == {"ok": True, "state": "finishing", "tag": "thought", "text": "Lead in. "}
    p["scheduler"].fire(p["scheduler"].timers.index(p["scheduler"].pending()[0]))
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "thought"}
    assert p["handy"].calls == ["start", "stop", "start"]
    assert daemon.end_paragraph() == {"ok": True, "state": "finishing", "tag": "prose"}
    reply = daemon.commit("A thought.")
    assert reply == {"ok": True, "state": "finishing", "tag": "prose", "text": "*A thought.*\n\n"}


def test_same_tag_while_recording_is_noop(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.tag("prose") == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start"]
    assert p["cues"].played == ["prose"]
    assert p["scheduler"].pending() == []


def test_tag_while_idle_sets_tag_and_cues(make):
    daemon, p = make()
    assert daemon.tag("comment") == {"ok": True, "state": "idle", "tag": "comment"}
    assert p["cues"].played == ["comment"]
    assert p["handy"].calls == []
    daemon.session_toggle()
    assert p["cues"].played == ["comment", "comment"]
    assert daemon.status()["tag"] == "comment"


def test_tag_while_finishing_is_ignored(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    assert daemon.tag("thought") == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["cues"].played == ["prose"]
    assert p["handy"].calls == ["start", "stop"]


def test_end_paragraph_and_toggle_while_not_recording_are_noops(make):
    daemon, p = make()
    assert daemon.end_paragraph() == {"ok": True, "state": "idle", "tag": "prose"}
    assert p["handy"].calls == []
    daemon.session_toggle()
    daemon.end_paragraph()
    assert daemon.session_toggle() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]


def test_commit_while_idle_passes_through(make):
    daemon, p = make()
    assert daemon.commit("plain handy text") == {"ok": True, "state": "idle", "tag": "prose", "text": "plain handy text"}
    assert p["cues"].played == []
    assert p["scheduler"].pending() == []


def test_commit_while_recording_from_own_hotkey(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")  # this would finish; instead test plain recording stop
    daemon2, p2 = make()
    daemon2.session_toggle()
    reply = daemon2.commit("Stopped by itself.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": "Stopped by itself.\n\n"}
    assert p2["handy"].calls == ["start"]
    assert p2["scheduler"].pending() == []


def test_finish_timeout_resets_and_cues_error(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    assert len(p["scheduler"].pending()) == 1
    daemon.tag("thought")  # ignored while finishing
    daemon.marker()
    p["scheduler"].fire(p["scheduler"].timers.index(p["scheduler"].pending()[0]))
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}
    assert p["cues"].played == ["prose", "marker", "error"]
    assert "(no utterance)" in (p["markers"].path).read_text(encoding="utf-8")


def test_commit_cancels_finish_timer_and_schedules_restart(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    finish_timer = p["scheduler"].timers[0]
    daemon.commit("Done.")
    assert finish_timer["cancelled"] is True
    pending = p["scheduler"].pending()
    assert len(pending) == 1 and pending[0]["delay"] == 0.5
    assert daemon.status()["state"] == "finishing"
    p["scheduler"].fire(p["scheduler"].timers.index(pending[0]))
    assert daemon.status()["state"] == "recording"


def test_marker_when_idle_inserts_token_and_logs(make):
    daemon, p = make()
    assert daemon.marker() == {"ok": True, "state": "idle", "tag": "prose", "marker": 1}
    assert p["injector"].sent == [[Text("[M1]"), Key("Escape"), Key("s", ("ctrl",)), Text("i")]]
    assert p["cues"].played == ["marker"]
    line = (p["markers"].path).read_text(encoding="utf-8").splitlines()[-1]
    assert line == "- [M1] 2026-12-30 12:34:56 [prose] \u2014 (no utterance)"
    assert daemon.marker()["marker"] == 2


def test_marker_during_chunk_is_logged_with_chunk_text_and_tag(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")
    daemon.commit("Lead in.")
    p["scheduler"].fire(p["scheduler"].timers.index(p["scheduler"].pending()[0]))
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "thought"}
    assert daemon.marker()["marker"] == 1
    daemon.end_paragraph()
    assert p["markers"].path.exists() is False
    daemon.commit("A thought worth keeping.")
    lines = p["markers"].path.read_text(encoding="utf-8").splitlines()
    assert lines[-1] == "- [M1] 2026-12-30 12:34:56 [thought] \u2014 A thought worth keeping."


def test_handy_start_failure_reports_and_recovers(make):
    daemon, p = make()
    p["handy"].fail_on = "start"
    assert daemon.session_toggle() == {"ok": False, "state": "idle", "tag": "prose", "error": "handy start failed"}
    assert p["cues"].played == ["error"]
    p["handy"].fail_on = None
    assert daemon.session_toggle()["ok"] is True
    assert daemon.status()["state"] == "recording"


def test_handy_stop_failure_reports_cancels_and_recovers(make):
    daemon, p = make()
    daemon.session_toggle()
    p["handy"].fail_on = "stop"
    assert daemon.end_paragraph() == {"ok": False, "state": "idle", "tag": "prose", "error": "handy stop failed"}
    assert p["handy"].calls == ["start", "stop", "cancel"]
    assert p["cues"].played == ["prose", "error"]
    assert p["scheduler"].pending() == []
    p["handy"].fail_on = None
    daemon.session_toggle()
    assert daemon.status()["state"] == "recording"


def test_restart_failure_reports_cancels(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    p["handy"].fail_on = "start"
    daemon.commit("Next.")
    p["scheduler"].fire(p["scheduler"].timers.index(p["scheduler"].pending()[0]))
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start", "cancel"]
    assert p["cues"].played == ["prose", "error"]


def test_marker_injector_failure_reports(make):
    daemon, p = make()
    p["injector"].fail = True
    reply = daemon.marker()
    assert reply["ok"] is False and reply["error"] == "wtype missing"
    assert p["cues"].played == ["error"]


def test_invalid_tag_reports_error(make):
    daemon, p = make()
    reply = daemon.tag("aside")
    assert reply["ok"] is False and "unknown tag" in reply["error"]
    assert daemon.status()["tag"] == "prose"
    assert p["cues"].played == ["error"]
