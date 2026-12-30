from datetime import datetime

import pytest
from voice_bridge.daemon import Daemon, marker_steps, type_steps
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

    def fire(self, timer):
        timer["cancelled"] = True
        timer["callback"]()

    def fire_pending(self):
        pending = self.pending()
        assert pending, "no pending timer"
        self.fire(pending[0])


@pytest.fixture
def make(config, tmp_path):
    def _make():
        handy = FakeHandy()
        injector = FakeInjector()
        cues = FakeCues()
        scheduler = FakeScheduler()
        markers = MarkerStore(tmp_path / "state" / "markers.md")
        clock = {"t": 100.0}
        log = []
        daemon = Daemon(
            config,
            handy,
            injector,
            cues,
            markers,
            scheduler=scheduler,
            now=lambda: NOW,
            monotonic=lambda: clock["t"],
            log=log.append,
        )
        return daemon, {
            "handy": handy,
            "injector": injector,
            "cues": cues,
            "scheduler": scheduler,
            "markers": markers,
            "clock": clock,
            "log": log,
        }

    return _make


def test_type_steps_uses_return_for_newlines():
    assert type_steps("A\nB") == [Key("Escape"), Key("Escape"), Text("i"), Text("A"), Key("Return"), Text("B")]
    assert type_steps("Hello.\n\n") == [
        Key("Escape"), Key("Escape"), Text("i"), Text("Hello."), Key("Return"), Key("Return"),
    ]


def test_marker_steps():
    assert marker_steps(3) == [
        Key("Escape"), Key("Escape"), Text("i"), Text("[M3] "), Key("Escape"), Key("s", ("ctrl",)), Text("i"),
    ]


def test_initial_status(make):
    daemon, _ = make()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}


def test_session_starts_handy_and_cues_tag(make):
    daemon, p = make()
    assert daemon.session_toggle() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start"]
    assert p["cues"].played == ["prose"]


def test_session_stop_commit_types_paragraph_and_ends(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.session_toggle() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]
    reply = daemon.commit("Hello.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": ""}
    assert p["injector"].sent == [type_steps("Hello.\n\n")]
    assert p["scheduler"].pending() == []


def test_end_paragraph_commit_types_restarts(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.end_paragraph() == {"ok": True, "state": "finishing", "tag": "prose"}
    reply = daemon.commit("First paragraph.")
    assert reply == {"ok": True, "state": "finishing", "tag": "prose", "text": ""}
    assert p["injector"].sent == [type_steps("First paragraph.\n\n")]
    pending = p["scheduler"].pending()
    assert len(pending) == 1 and pending[0]["delay"] == 0.15
    p["scheduler"].fire(pending[0])
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start"]
    assert any("hook commit after 0.00s" in line for line in p["log"])


def test_mixed_paragraph_across_tag_switches(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")
    assert daemon.commit("I had an idea.")["text"] == ""
    p["scheduler"].fire_pending()
    daemon.tag("comment")
    assert daemon.commit("maybe move the opening.")["text"] == ""
    p["scheduler"].fire_pending()
    daemon.tag("prose")
    assert daemon.commit("check this fact.")["text"] == ""
    p["scheduler"].fire_pending()
    daemon.end_paragraph()
    assert daemon.commit("I'll continue.")["text"] == ""
    assert p["injector"].sent == [
        type_steps("I had an idea. "),
        type_steps("*maybe move the opening.* "),
        type_steps("<!-- check this fact. --> "),
        type_steps("I'll continue.\n\n"),
    ]
    assert daemon.status()["tag"] == "prose"


def test_tag_switch_commits_old_chunk_inline_and_restarts_under_new_tag(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.tag("thought") == {"ok": True, "state": "finishing", "tag": "thought"}
    assert p["handy"].calls == ["start", "stop"]
    assert p["cues"].played == ["prose", "thought"]
    assert daemon.commit("Lead in.") == {"ok": True, "state": "finishing", "tag": "thought", "text": ""}
    assert p["injector"].sent == [type_steps("Lead in. ")]
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "thought"}
    assert p["handy"].calls == ["start", "stop", "start"]
    assert daemon.end_paragraph() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert daemon.commit("A thought.") == {"ok": True, "state": "finishing", "tag": "prose", "text": ""}
    assert p["injector"].sent[-1] == type_steps("*A thought.*\n\n")


def test_empty_inline_chunk_types_nothing_and_still_restarts(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")
    reply = daemon.commit("   ")
    assert reply == {"ok": True, "state": "finishing", "tag": "thought", "text": ""}
    assert p["injector"].sent == []
    p["scheduler"].fire_pending()
    assert daemon.status()["state"] == "recording"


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


def test_commit_while_idle_passes_through_untouched(make):
    daemon, p = make()
    assert daemon.commit("plain handy text") == {"ok": True, "state": "idle", "tag": "prose", "text": "plain handy text"}
    assert p["injector"].sent == []
    assert p["cues"].played == []
    assert p["scheduler"].pending() == []


def test_commit_while_recording_from_own_hotkey_types_paragraph(make):
    daemon, p = make()
    daemon.session_toggle()
    reply = daemon.commit("Stopped by itself.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": ""}
    assert p["handy"].calls == ["start"]
    assert p["scheduler"].pending() == []
    assert p["injector"].sent == [type_steps("Stopped by itself.\n\n")]


def test_empty_fallback_restarts_and_late_commit_is_typed_while_recording(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    fallback = p["scheduler"].pending()
    assert len(fallback) == 1 and fallback[0]["delay"] == 2.5
    p["scheduler"].fire(fallback[0])
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start"]
    assert p["cues"].played == ["prose"]
    reply = daemon.commit("Late text.")
    assert reply == {"ok": True, "state": "recording", "tag": "prose", "text": ""}
    assert p["injector"].sent == [type_steps("Late text.\n\n")]
    assert p["handy"].calls == ["start", "stop", "start"]


def test_empty_fallback_on_session_stop_goes_idle_and_late_commit_is_typed(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.session_toggle()
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]
    assert daemon.commit("Late stop.") == {"ok": True, "state": "idle", "tag": "prose", "text": ""}
    assert p["injector"].sent == [type_steps("Late stop.\n\n")]
    assert daemon.commit("normal handy") == {"ok": True, "state": "idle", "tag": "prose", "text": "normal handy"}


def test_marker_while_recording_writes_text_then_marker_then_restarts(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.marker() == {"ok": True, "state": "finishing", "tag": "prose", "marker": 1}
    assert p["handy"].calls == ["start", "stop"]
    assert p["cues"].played == ["prose", "marker"]
    assert p["scheduler"].pending()[0]["delay"] == 2.5
    assert daemon.commit("Before marker.") == {"ok": True, "state": "finishing", "tag": "prose", "text": ""}
    assert p["injector"].sent == [type_steps("Before marker. "), marker_steps(1)]
    pending = p["scheduler"].pending()
    assert len(pending) == 1 and pending[0]["delay"] == 0.15
    p["scheduler"].fire(pending[0])
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start"]
    line = p["markers"].path.read_text(encoding="utf-8").splitlines()[-1]
    assert line == "- [M1] 2026-12-30 12:34:56 [prose] \u2014 Before marker."
    daemon.end_paragraph()
    daemon.commit("After marker.")
    assert p["injector"].sent[-1] == type_steps("After marker.\n\n")


def test_marker_keeps_current_tag_for_text_and_restart(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")
    daemon.commit("Lead in.")
    p["scheduler"].fire_pending()
    daemon.marker()
    assert daemon.status() == {"ok": True, "state": "finishing", "tag": "thought"}
    daemon.commit("Worth keeping.")
    assert p["injector"].sent[-2:] == [type_steps("*Worth keeping.* "), marker_steps(1)]
    lines = p["markers"].path.read_text(encoding="utf-8").splitlines()
    assert lines[-1] == "- [M1] 2026-12-30 12:34:56 [thought] \u2014 Worth keeping."
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "thought"}


def test_marker_while_recording_with_empty_transcript_falls_back(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.marker()
    fallback = p["scheduler"].pending()
    assert len(fallback) == 1 and fallback[0]["delay"] == 2.5
    p["scheduler"].fire(fallback[0])
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start"]
    assert p["injector"].sent == [marker_steps(1)]
    line = p["markers"].path.read_text(encoding="utf-8").splitlines()[-1]
    assert line == "- [M1] 2026-12-30 12:34:56 [prose] \u2014 (no utterance)"
    assert p["scheduler"].pending()[0]["delay"] == 10.0


def test_marker_while_idle_writes_marker_and_logs(make):
    daemon, p = make()
    assert daemon.marker() == {"ok": True, "state": "idle", "tag": "prose", "marker": 1}
    assert p["injector"].sent == [marker_steps(1)]
    assert p["cues"].played == ["marker"]
    assert p["handy"].calls == []
    line = p["markers"].path.read_text(encoding="utf-8").splitlines()[-1]
    assert line == "- [M1] 2026-12-30 12:34:56 [prose] \u2014 (no utterance)"
    assert daemon.marker()["marker"] == 2


def test_marker_while_finishing_is_ignored(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    assert daemon.marker() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["cues"].played == ["prose"]
    assert p["injector"].sent == []
    assert p["handy"].calls == ["start", "stop"]
    daemon.commit("Text.")
    p["scheduler"].fire_pending()
    daemon.end_paragraph()
    daemon.commit("Next.")
    assert p["markers"].path.exists() is False


def test_late_slot_expiry_clears_so_next_commit_is_unexpected_stop(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    p["scheduler"].fire_pending()  # fallback
    expiry = p["scheduler"].pending()
    assert len(expiry) == 1 and expiry[0]["delay"] == 10.0
    p["scheduler"].fire(expiry[0])
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "prose"}
    reply = daemon.commit("From own hotkey.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": ""}
    assert p["injector"].sent[-1] == type_steps("From own hotkey.\n\n")


def test_new_finish_flushes_late_slot(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    p["scheduler"].fire_pending()  # fallback -> recording with late slot
    daemon.end_paragraph()  # flushes the late slot
    assert any("flushed undelivered chunk" in line for line in p["log"])
    daemon.commit("Second.")
    assert p["injector"].sent[-1] == type_steps("Second.\n\n")
    assert daemon.status()["state"] == "finishing"


def test_adaptive_fallback_uses_last_hook_latency(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    p["clock"]["t"] = 103.0  # hook takes 3s
    daemon.commit("Slow.")
    p["scheduler"].fire_pending()  # restart
    daemon.end_paragraph()
    fallback = p["scheduler"].pending()
    assert len(fallback) == 1 and fallback[0]["delay"] == 4.5  # max(2.5, 1.5 * 3.0)
    assert any("hook commit after 3.00s" in line for line in p["log"])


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
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start", "cancel"]
    assert p["cues"].played == ["prose", "error"]


def test_fallback_restart_failure_reports(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    p["handy"].fail_on = "start"
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop", "start", "cancel"]
    assert p["cues"].played == ["prose", "error"]


def test_injector_failure_in_commit_reports(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    p["injector"].fail = True
    reply = daemon.commit("Hello.")
    assert reply == {"ok": False, "state": "idle", "tag": "prose", "error": "wtype missing"}
    assert p["cues"].played == ["prose", "error"]
    assert p["scheduler"].pending() == []


def test_marker_injector_failure_reports(make):
    daemon, p = make()
    p["injector"].fail = True
    reply = daemon.marker()
    assert reply["ok"] is False and reply["error"] == "wtype missing"
    assert p["cues"].played == ["marker", "error"]


def test_invalid_tag_reports_error(make):
    daemon, p = make()
    reply = daemon.tag("aside")
    assert reply["ok"] is False and "unknown tag" in reply["error"]
    assert daemon.status()["tag"] == "prose"
    assert p["cues"].played == ["error"]
