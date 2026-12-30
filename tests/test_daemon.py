from datetime import datetime

import pytest
from voice_bridge.daemon import Daemon
from voice_bridge.markers import MarkerStore
from voice_bridge.wtype import Key, Text

NOW = datetime(2026, 12, 30, 12, 34, 56)
MARKER_TAIL = [Key("Escape"), Key("s", ("ctrl",)), Text("i")]
INSERT_PREPARE = [Key("Escape"), Key("Escape"), Text("i")]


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


class FakePaster:
    def __init__(self):
        self.pasted = []
        self.fail = False

    def paste(self, text):
        if self.fail:
            raise RuntimeError("clipboard missing")
        self.pasted.append(text)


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
        paster = FakePaster()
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
            paster=paster,
        )
        return daemon, {
            "handy": handy,
            "injector": injector,
            "cues": cues,
            "paster": paster,
            "scheduler": scheduler,
            "markers": markers,
            "clock": clock,
            "log": log,
        }

    return _make


def test_initial_status(make):
    daemon, _ = make()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}


def test_session_starts_handy_and_cues_tag(make):
    daemon, p = make()
    assert daemon.session_toggle() == {"ok": True, "state": "recording", "tag": "prose"}
    assert p["handy"].calls == ["start"]
    assert p["cues"].played == ["prose"]


def test_session_stops_commits_resets_and_guards_insert(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.session_toggle() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]
    reply = daemon.commit("Hello.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": "Hello.\n\n"}
    assert p["scheduler"].pending() == []
    assert p["injector"].sent == [INSERT_PREPARE]


def test_end_paragraph_stops_commits_restarts(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.end_paragraph() == {"ok": True, "state": "finishing", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]
    reply = daemon.commit("First paragraph.")
    assert reply == {"ok": True, "state": "finishing", "tag": "prose", "text": "First paragraph.\n\n"}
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
    out1 = daemon.commit("I had an idea.")["text"]
    p["scheduler"].fire_pending()
    daemon.tag("comment")
    out2 = daemon.commit("maybe move the opening.")["text"]
    p["scheduler"].fire_pending()
    daemon.tag("prose")
    out3 = daemon.commit("check this fact.")["text"]
    p["scheduler"].fire_pending()
    daemon.end_paragraph()
    out4 = daemon.commit("I'll continue.")["text"]
    assert out1 + out2 + out3 + out4 == (
        "I had an idea. *maybe move the opening.* <!-- check this fact. --> I'll continue.\n\n"
    )
    assert daemon.status()["tag"] == "prose"
    assert p["injector"].sent == [INSERT_PREPARE, INSERT_PREPARE, INSERT_PREPARE, INSERT_PREPARE]


def test_tag_switch_commits_old_chunk_inline_and_restarts_under_new_tag(make):
    daemon, p = make()
    daemon.session_toggle()
    assert daemon.tag("thought") == {"ok": True, "state": "finishing", "tag": "thought"}
    assert p["handy"].calls == ["start", "stop"]
    assert p["cues"].played == ["prose", "thought"]
    reply = daemon.commit("Lead in.")
    assert reply == {"ok": True, "state": "finishing", "tag": "thought", "text": "Lead in. "}
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "thought"}
    assert p["handy"].calls == ["start", "stop", "start"]
    assert daemon.end_paragraph() == {"ok": True, "state": "finishing", "tag": "prose"}
    reply = daemon.commit("A thought.")
    assert reply == {"ok": True, "state": "finishing", "tag": "prose", "text": "*A thought.*\n\n"}


def test_empty_inline_chunk_outputs_nothing_and_sends_no_guard(make):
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


def test_commit_while_idle_passes_through_without_guard(make):
    daemon, p = make()
    assert daemon.commit("plain handy text") == {"ok": True, "state": "idle", "tag": "prose", "text": "plain handy text"}
    assert p["injector"].sent == []
    assert p["cues"].played == []
    assert p["scheduler"].pending() == []


def test_commit_while_recording_from_own_hotkey(make):
    daemon, p = make()
    daemon.session_toggle()
    reply = daemon.commit("Stopped by itself.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": "Stopped by itself.\n\n"}
    assert p["handy"].calls == ["start"]
    assert p["scheduler"].pending() == []
    assert p["injector"].sent == [INSERT_PREPARE]


def test_empty_fallback_restarts_and_late_commit_is_formatted_while_recording(make):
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
    assert reply == {"ok": True, "state": "recording", "tag": "prose", "text": "Late text.\n\n"}
    assert p["handy"].calls == ["start", "stop", "start"]
    assert p["injector"].sent == [INSERT_PREPARE]


def test_empty_fallback_on_session_stop_goes_idle_and_late_commit_formats(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.session_toggle()
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose"}
    assert p["handy"].calls == ["start", "stop"]
    reply = daemon.commit("Late stop.")
    assert reply == {"ok": True, "state": "idle", "tag": "prose", "text": "Late stop.\n\n"}
    assert p["injector"].sent == [INSERT_PREPARE]
    assert daemon.commit("normal handy") == {"ok": True, "state": "idle", "tag": "prose", "text": "normal handy"}


def test_late_slot_keeps_old_tag_boundary_and_markers(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")
    daemon.commit("Lead in.")
    p["scheduler"].fire_pending()
    assert daemon.status()["tag"] == "thought"
    assert daemon.marker()["marker"] == 1
    daemon.end_paragraph()
    p["scheduler"].fire_pending()  # fallback fires before the hook
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "prose"}
    assert daemon.marker()["marker"] == 2  # belongs to the new chunk
    reply = daemon.commit("Delayed thought.")
    assert reply == {"ok": True, "state": "recording", "tag": "prose", "text": "*Delayed thought.*\n\n"}
    lines = p["markers"].path.read_text(encoding="utf-8").splitlines()
    assert lines[-1] == "- [M1] 2026-12-30 12:34:56 [thought] \u2014 Delayed thought."
    assert all("[M2]" not in line for line in lines)
    assert p["paster"].pasted == ["[M1]", "[M2]"]
    assert p["injector"].sent == [
        INSERT_PREPARE, INSERT_PREPARE, MARKER_TAIL, INSERT_PREPARE, MARKER_TAIL, INSERT_PREPARE,
    ]


def test_late_slot_expiry_logs_markers_and_clears(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    daemon.marker()
    p["scheduler"].fire_pending()  # fallback
    expiry = p["scheduler"].pending()
    assert len(expiry) == 1 and expiry[0]["delay"] == 10.0
    assert p["markers"].path.exists() is False
    p["scheduler"].fire(expiry[0])
    lines = p["markers"].path.read_text(encoding="utf-8").splitlines()
    assert lines[-1] == "- [M1] 2026-12-30 12:34:56 [prose] \u2014 (no utterance)"
    assert p["scheduler"].pending() == []


def test_new_finish_flushes_late_slot_before_starting_next_chunk(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.end_paragraph()
    daemon.marker()
    p["scheduler"].fire_pending()  # fallback; M1 moves to late slot
    assert p["scheduler"].pending()[0]["delay"] == 10.0
    daemon.end_paragraph()  # flushes late slot (assumes empty)
    lines = p["markers"].path.read_text(encoding="utf-8").splitlines()
    assert lines[-1] == "- [M1] 2026-12-30 12:34:56 [prose] \u2014 (no utterance)"
    reply = daemon.commit("Second.")
    assert reply["text"] == "Second.\n\n"
    assert reply["state"] == "finishing"


def test_marker_when_idle_guards_insert_and_logs(make):
    daemon, p = make()
    assert daemon.marker() == {"ok": True, "state": "idle", "tag": "prose", "marker": 1}
    assert p["paster"].pasted == ["[M1]"]
    assert p["injector"].sent == [INSERT_PREPARE, MARKER_TAIL]
    assert p["cues"].played == ["marker"]
    line = p["markers"].path.read_text(encoding="utf-8").splitlines()[-1]
    assert line == "- [M1] 2026-12-30 12:34:56 [prose] \u2014 (no utterance)"
    assert daemon.marker()["marker"] == 2


def test_marker_during_chunk_is_logged_with_chunk_text_and_tag(make):
    daemon, p = make()
    daemon.session_toggle()
    daemon.tag("thought")
    daemon.commit("Lead in.")
    p["scheduler"].fire_pending()
    assert daemon.status() == {"ok": True, "state": "recording", "tag": "thought"}
    assert daemon.marker()["marker"] == 1
    daemon.end_paragraph()
    assert p["markers"].path.exists() is False
    daemon.commit("A thought worth keeping.")
    lines = p["markers"].path.read_text(encoding="utf-8").splitlines()
    assert lines[-1] == "- [M1] 2026-12-30 12:34:56 [thought] \u2014 A thought worth keeping."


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


def test_marker_paste_failure_reports(make):
    daemon, p = make()
    p["paster"].fail = True
    reply = daemon.marker()
    assert reply == {"ok": False, "state": "idle", "tag": "prose", "error": "clipboard missing"}
    assert p["cues"].played == ["error"]
    assert p["injector"].sent == [INSERT_PREPARE]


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
