from array import array
from dataclasses import replace
from datetime import datetime

import pytest
from voice_bridge.capture import AudioFrame
from voice_bridge.daemon import Daemon
from voice_bridge.helix import MARKER_TAIL, HelixEditor
from voice_bridge.markers import MarkerStore
from voice_bridge.plugin_api import Action, TextResult, Token
from voice_bridge.wtype import Key, Text

NOW = datetime(2026, 12, 30, 12, 34, 56)


def typed(steps):
    steps = list(steps)
    if steps and steps[-len(MARKER_TAIL) :] == MARKER_TAIL:
        assert isinstance(steps[0], Text)
        return steps[0].text
    out = []
    for step in steps:
        if isinstance(step, Text):
            out.append(step.text)
        elif isinstance(step, Key) and step.name == "Return":
            out.append("\n")
        elif isinstance(step, Key) and step.name == "BackSpace":
            continue
        else:
            raise AssertionError(f"unexpected step: {step}")
    return "".join(out)


def buffer_text(sent):
    buf = ""
    for steps in sent:
        steps = list(steps)
        if len(steps) >= len(MARKER_TAIL) and steps[-len(MARKER_TAIL) :] == MARKER_TAIL:
            steps = steps[: -len(MARKER_TAIL)]
        for step in steps:
            if isinstance(step, Text):
                buf += step.text
            elif isinstance(step, Key) and step.name == "Return":
                buf += "\n"
            elif isinstance(step, Key) and step.name == "BackSpace":
                buf = buf[:-1]
    return buf


class FakeInjector:
    def __init__(self):
        self.sent = []
        self.typed = []
        self.fail = False

    def send(self, steps):
        if self.fail:
            raise RuntimeError("wtype missing")
        self.sent.append(list(steps))
        self.typed.append(typed(steps))

    @property
    def text(self):
        return "".join(self.typed)


class FakeCues:
    def __init__(self):
        self.played = []

    def play(self, cue):
        self.played.append(cue)


class FakeCapture:
    def __init__(self):
        self.on_frame = None
        self.on_error = None
        self.running = False
        self.cursor = 0
        self.start_count = 0
        self.stop_count = 0

    def start(self, on_frame, on_error=None):
        self.on_frame = on_frame
        self.on_error = on_error
        self.running = True
        self.cursor = 0
        self.start_count += 1

    def stop(self):
        self.running = False
        self.stop_count += 1

    def emit(self, samples):
        assert self.on_frame is not None
        frame = AudioFrame(self.cursor, b"\0" * (samples * 4))
        self.cursor += samples
        self.on_frame(frame)


class FakeStt:
    def __init__(self):
        self.calls = []
        self.fail_start = None
        self.on_update = None
        self.on_final = None
        self.on_error = None
        self.on_ready = None
        self.samples = {}
        self.current = None

    def start(self, *, on_update, on_final, on_error, on_ready=None):
        if self.fail_start is not None:
            raise self.fail_start
        self.on_update = on_update
        self.on_final = on_final
        self.on_error = on_error
        self.on_ready = on_ready

    def begin(self, segment, stream):
        self.calls.append(("begin", segment, dict(stream)))
        self.current = segment
        self.samples[segment] = 0

    def feed(self, segment, samples):
        self.calls.append(("feed", segment, len(samples)))
        self.samples[segment] = self.samples.get(segment, 0) + len(samples) // 4

    def end(self, segment):
        self.calls.append(("end", segment))

    def cancel(self, segment):
        self.calls.append(("cancel", segment))

    def update(self, committed, tentative="", segment=None, tokens=()):
        self.on_update(
            self.current if segment is None else segment, committed, tentative, list(tokens)
        )

    def final(self, text, segment=None, tokens=()):
        self.on_final(self.current if segment is None else segment, text, list(tokens))

    def error(self, exc):
        self.on_error(exc)

    def close(self):
        self.calls.append(("close",))


@pytest.fixture
def make(config, tmp_path):
    def _make(live_typing=True, plugins=(), **overrides):
        settings = {"stt_feed_ms": 20, **overrides}
        cfg = replace(
            config,
            live_typing=live_typing,
            markers_path=tmp_path / "markers.md",
            **settings,
        )
        capture = FakeCapture()
        stt = FakeStt()
        injector = FakeInjector()
        cues = FakeCues()
        markers = MarkerStore(cfg.markers_path)
        editor = HelixEditor(injector)
        daemon = Daemon(
            cfg,
            capture=capture,
            stt=stt,
            editor=editor,
            cues=cues,
            markers=markers,
            now=lambda: NOW,
            log=lambda message: None,
            plugins=plugins,
        )
        return daemon, capture, stt, injector, cues, markers

    return _make


def start(daemon, capture):
    assert daemon.session_toggle()["ok"]
    assert capture.running


def test_initial_status(make):
    daemon, _, _, _, _, _ = make()
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose", "input_level": 0.0}


def emit_audio(capture, value, samples=1280):
    data = array("f", [value] * samples).tobytes()
    capture.on_frame(AudioFrame(capture.cursor, data))
    capture.cursor += samples


def test_input_level_rises_with_audio_and_resets_on_stop(make):
    daemon, capture, _, _, _, _ = make()
    start(daemon, capture)
    assert daemon.status()["input_level"] == 0.0
    emit_audio(capture, 0.1)
    loud = daemon.status()["input_level"]
    assert 0.3 < loud < 0.4
    assert daemon.session_toggle()["ok"]
    assert daemon.status()["input_level"] == 0.0


def test_input_level_decays_after_silence(make):
    daemon, capture, stt, _, _, _ = make()
    start(daemon, capture)
    emit_audio(capture, 0.1)
    loud = daemon.status()["input_level"]
    emit_audio(capture, 0.0)
    quieter = daemon.status()["input_level"]
    assert 0.0 < quieter < loud
    for _ in range(20):
        emit_audio(capture, 0.0)
    assert daemon.status()["input_level"] == 0.0
    stt.error(RuntimeError("worker died"))
    assert daemon.status()["input_level"] == 0.0


def test_input_level_resets_when_capture_fails(make):
    daemon, capture, _, _, _, _ = make()
    start(daemon, capture)
    emit_audio(capture, 0.1)
    assert daemon.status()["input_level"] > 0
    capture.on_error(RuntimeError("capture died"))
    assert daemon.status()["state"] == "idle"
    assert daemon.status()["input_level"] == 0.0


def test_session_start_opens_stream_and_capture(make):
    daemon, capture, stt, _, cues, _ = make()
    start(daemon, capture)
    assert daemon.status()["state"] == "recording"
    assert stt.calls[0] == ("begin", 0, {"mode": "cache_aware", "att_right": 6})
    assert cues.played == ["prose"]


def test_buffered_mode_sends_parakeet_geometry(make):
    daemon, capture, stt, _, _, _ = make(stt_stream_mode="buffered")
    start(daemon, capture)
    assert stt.calls[0] == (
        "begin",
        0,
        {"mode": "buffered", "left_ms": 5600, "chunk_ms": 1040, "right_ms": 1040},
    )


def test_audio_is_batched_to_configured_feed_size(make):
    daemon, capture, stt, _, _, _ = make(stt_feed_ms=160)
    start(daemon, capture)
    capture.emit(1280)
    assert stt.samples[0] == 0
    capture.emit(1280)
    assert stt.samples[0] == 2560
    capture.emit(1280)
    daemon.session_toggle()
    assert stt.samples[0] == 3840


def test_committed_text_is_typed_once_and_final_only_adds_suffix(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hello")
    assert injector.text == "Hello"
    stt.update("Hello world")
    assert injector.text == "Hello world"
    daemon.session_toggle()
    stt.final("Hello world.")
    assert injector.text == "Hello world.\n\n"
    assert daemon.status()["state"] == "idle"
    assert daemon.status()["tag"] == "prose"


def test_text_is_typed_without_insert_preparation(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hel")
    stt.update("Hello")
    assert injector.sent[0] == [Text("Hel")]
    assert injector.sent[1] == [Text("lo")]
    daemon.session_toggle()
    stt.final("Hello.")
    assert injector.sent[2] == [Text("."), Key("Return"), Key("Return")]
    assert injector.text == "Hello.\n\n"


def test_marker_steps_start_with_marker_text(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    daemon.marker()
    stt.final("Hello")
    marker_index = next(
        index for index, steps in enumerate(injector.sent) if steps and steps[0] == Text("[M1] ")
    )
    assert injector.sent[marker_index] == [Text("[M1] "), *MARKER_TAIL]


def test_tentative_changes_are_never_typed(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hi", " guess")
    stt.update("Hi", " there")
    assert injector.text == "Hi"


def test_live_typing_off_types_whole_segment_at_final(make):
    daemon, capture, stt, injector, _, _ = make(live_typing=False)
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hello")
    assert injector.text == ""
    daemon.session_toggle()
    stt.final("Hello.")
    assert injector.text == "Hello.\n\n"


def test_audio_after_barrier_waits_for_next_segment(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    assert stt.samples[0] == 8000
    daemon.marker()
    capture.emit(1280)
    assert stt.samples[0] == 8000
    stt.final("Hi")
    assert stt.samples[1] == 1280
    assert injector.text == "Hi [M1] "
    assert daemon.status()["state"] == "recording"


def test_tag_switch_types_old_and_new_wrappers(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hello")
    daemon.tag("comment")
    capture.emit(1280)
    stt.final("Hello.")
    assert injector.text == "Hello. "
    stt.update("note")
    assert injector.text == "Hello. <!-- note"
    daemon.session_toggle()
    stt.final("note.")
    assert injector.text == "Hello. <!-- note. -->\n\n"
    assert daemon.status()["state"] == "idle"
    assert daemon.status()["tag"] == "prose"


def test_end_paragraph_types_break_and_continues_prose(make):
    daemon, capture, stt, injector, _, _ = make()
    daemon.tag("thought")
    start(daemon, capture)
    capture.emit(8000)
    stt.update("a")
    daemon.end_paragraph()
    stt.final("a*")
    assert injector.text == "*a\\**\n\n"
    assert daemon.status()["state"] == "recording"
    assert daemon.status()["tag"] == "prose"


def test_marker_writes_after_text_then_continues(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hello")
    daemon.marker()
    stt.final("Hello.")
    assert injector.text == "Hello. [M1] "
    assert (daemon.config.markers_path).read_text().endswith(
        "- [M1] 2026-12-30 12:34:56 [prose] \u2014 Hello.\n"
    )
    capture.emit(1280)
    stt.update("Next", segment=1)
    assert injector.text == "Hello. [M1] Next"


def test_empty_segment_marker_logs_no_utterance(make):
    daemon, capture, stt, injector, _, markers = make()
    start(daemon, capture)
    daemon.marker()
    stt.final("")
    assert injector.text == "[M1] "
    assert markers.path.read_text().endswith("[prose] \u2014 (no utterance)\n")
    assert daemon.status()["state"] == "recording"


def test_marker_then_tag_queues_both_boundaries(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    daemon.marker()
    daemon.tag("comment")
    stt.final("one")
    assert injector.text == "one [M1] "
    stt.final("")
    assert daemon.status()["tag"] == "comment"
    capture.emit(1280)
    stt.update("two", segment=2)
    daemon.session_toggle()
    stt.final("two", segment=2)
    assert injector.text == "one [M1] <!-- two -->\n\n"


def test_marker_while_idle_writes_immediately(make):
    daemon, _, _, injector, _, markers = make()
    daemon.tag("thought")
    reply = daemon.marker()
    assert reply["marker"] == 1
    assert injector.text == "[M1] "
    assert markers.path.read_text().endswith("[thought] \u2014 (no utterance)\n")


def test_tag_while_idle_sets_tag_and_cues(make):
    daemon, _, _, _, cues, _ = make()
    daemon.tag("comment")
    assert daemon.status()["tag"] == "comment"
    assert cues.played == ["comment"]
    daemon.tag("comment")
    assert cues.played == ["comment"]


def test_commands_ignored_while_stopping(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    daemon.session_toggle()
    assert daemon._stopping
    daemon.tag("comment")
    daemon.marker()
    stt.final("bye")
    assert injector.text == "bye\n\n"
    assert daemon.status() == {"ok": True, "state": "idle", "tag": "prose", "input_level": 0.0}
    assert stt.calls[-1] == ("end", 0)


def test_final_revision_closes_wrapper_without_repairing(make):
    daemon, capture, stt, injector, cues, _ = make()
    start(daemon, capture)
    daemon.tag("comment")
    stt.final("")
    capture.emit(8000)
    stt.update("helo")
    daemon.session_toggle()
    stt.final("Hello.")
    assert injector.text == "<!-- helo -->\n\n"
    assert "error" in cues.played


def test_final_may_drop_committed_trailing_space_without_repair(make):
    daemon, capture, stt, injector, cues, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hello ")
    assert injector.text == "Hello"
    daemon.session_toggle()
    stt.final("Hello.")
    assert injector.text == "Hello.\n\n"
    assert "error" not in cues.played


def test_final_suffix_supplies_internal_space_after_committed_space(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hello ")
    daemon.session_toggle()
    stt.final("Hello world")
    assert injector.text == "Hello world\n\n"


def test_stale_final_is_ignored(make):
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.final("old", segment=99)
    assert injector.text == ""
    assert daemon.status()["state"] == "recording"


def test_worker_error_fails_session_and_keeps_typed_text(make):
    daemon, capture, stt, injector, cues, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hi")
    stt.error(RuntimeError("worker died"))
    assert injector.text == "Hi"
    assert daemon.status()["state"] == "idle"
    assert cues.played[-1] == "error"
    assert not capture.running


def test_capture_error_fails_session(make):
    daemon, capture, _, _, cues, _ = make()
    start(daemon, capture)
    capture.on_error(RuntimeError("no mic"))
    assert daemon.status()["state"] == "idle"
    assert cues.played[-1] == "error"


def test_injector_failure_reports_error(make):
    daemon, capture, stt, injector, cues, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    injector.fail = True
    reply = None
    stt.update("boom")
    assert daemon.status()["state"] == "idle"
    assert cues.played[-1] == "error"


def test_dead_worker_is_restarted_on_next_session(make):
    daemon, capture, old, _, _, _ = make()
    fresh = FakeStt()
    daemon._stt_factory = lambda: fresh
    daemon.prepare()
    old.error(RuntimeError("worker exited"))
    assert daemon.status()["state"] == "idle"
    assert daemon.session_toggle()["ok"] is True
    assert daemon.stt is fresh
    assert fresh.calls[0] == ("begin", 0, {"mode": "cache_aware", "att_right": 6})
    assert capture.running


def test_worker_start_failure_blocks_session(make):
    daemon, capture, stt, _, cues, _ = make()
    stt.fail_start = RuntimeError("no worker")
    reply = daemon.session_toggle()
    assert reply["ok"] is False
    assert daemon.status()["state"] == "idle"
    assert not capture.running


def test_invalid_tag_is_an_error(make):
    daemon, _, _, _, _, _ = make()
    reply = daemon.tag("nope")
    assert reply["ok"] is False
    assert daemon.status()["state"] == "idle"


def test_text_plugin_rewrites_tokens_live(make):
    from voice_bridge.plugin_api import TextResult, Token

    class Upper:
        def feed(self, token):
            return TextResult([Token(token.text.upper(), token.segment, token.tag,
                                      token.t0_sample, token.t1_sample)])
        def flush(self):
            return TextResult()

    daemon, capture, stt, injector, _, _ = make(plugins=[Upper()])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hello world")
    assert injector.text == "HELLO WORLD"
    daemon.session_toggle()
    stt.final("Hello world.")
    assert injector.text == "HELLO WORLD.\n\n"


def test_text_plugin_holdback_defers_typing(make):
    from voice_bridge.plugin_api import TextResult

    class Hold:
        def __init__(self):
            self.held = None
        def feed(self, token):
            if self.held is None:
                self.held = token
                return TextResult()
            out = [self.held, token]
            self.held = None
            return TextResult(out)
        def flush(self):
            if self.held is None:
                return TextResult()
            held, self.held = self.held, None
            return TextResult([held])

    daemon, capture, stt, injector, _, _ = make(plugins=[Hold()])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("one")
    assert injector.text == ""
    stt.update("one two")
    assert injector.text == "one two"
    daemon.session_toggle()
    stt.final("one two.")
    assert injector.text == "one two.\n\n"


def test_live_typing_false_runs_plugins_on_final_tokens(make):
    from voice_bridge.plugin_api import TextResult, Token

    class Upper:
        def feed(self, token):
            return TextResult([Token(token.text.upper(), token.segment, token.tag,
                                      token.t0_sample, token.t1_sample)])
        def flush(self):
            return TextResult()

    daemon, capture, stt, injector, cues, _ = make(live_typing=False, plugins=[Upper()])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("helo")
    assert injector.text == ""
    daemon.session_toggle()
    stt.final("Hello.")
    assert injector.text == "HELLO.\n\n"
    assert "error" not in cues.played


def test_failing_text_plugin_is_bypassed_in_daemon(make):
    class Broken:
        def feed(self, token): raise RuntimeError("boom")
        def flush(self): raise RuntimeError("boom")
    daemon, capture, stt, injector, _, _ = make(plugins=[Broken()])
    start(daemon, capture); capture.emit(16000)
    stt.update("Hello")
    assert injector.text == "Hello"


def _echo_then(action, text="hi"):
    class Plugin:
        def feed(self, token):
            return TextResult([token], [action])
        def flush(self):
            return TextResult()
    return Plugin()


def test_plugin_append_action_types_after_token(make):
    plugin = _echo_then(Action(kind="append", text="!"))
    daemon, capture, stt, injector, _, _ = make(plugins=[plugin])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    assert injector.text == "Hi!"


def test_plugin_remove_action_backspaces_trailing_text(make):
    plugin = _echo_then(Action(kind="remove", count=2))
    daemon, capture, stt, injector, _, _ = make(plugins=[plugin])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    assert injector.sent[-1] == [Key("BackSpace"), Key("BackSpace")]


def test_plugin_replace_action_deletes_then_inserts(make):
    plugin = _echo_then(Action(kind="replace", count=2, text="yo"))
    daemon, capture, stt, injector, _, _ = make(plugins=[plugin])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    assert injector.sent[-2] == [Key("BackSpace"), Key("BackSpace")]
    assert injector.sent[-1] == [Text("yo")]


def test_plugin_remove_beyond_open_segment_is_ignored(make):
    plugin = _echo_then(Action(kind="remove", count=99))
    daemon, capture, stt, injector, cues, _ = make(plugins=[plugin])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    assert daemon.status()["state"] == "recording"
    assert "error" not in cues.played
    assert all(not s or not isinstance(s[0], Key) or s[0].name != "BackSpace" for s in injector.sent)


def test_plugin_trigger_action_runs_daemon_command(make):
    class Parser:
        def feed(self, token):
            if token.text.strip() == "marker":
                return TextResult(actions=[Action(kind="trigger", command="marker")])
            return TextResult([token])
        def flush(self):
            return TextResult()
    daemon, capture, stt, injector, _, _ = make(plugins=[Parser()])
    start(daemon, capture)
    capture.emit(8000)
    stt.update("marker ")
    assert daemon.status()["state"] == "recording"
    stt.final("marker ")
    assert "[M1] " in injector.text


def test_plugin_command_action_dispatches_to_editor(make):
    plugin = _echo_then(Action(kind="command", command="jumplist"))
    daemon, capture, stt, injector, _, _ = make(plugins=[plugin])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    assert [Key("Escape"), Key("s", ("ctrl",)), Text("i")] == injector.sent[-1]


def test_append_action_while_idle_types_text(make):
    # call daemon._apply_action directly while idle
    daemon, _, _, injector, _, _ = make()
    daemon._apply_action(Action(kind="append", text="hello"))
    assert injector.text == "hello"


def test_final_append_action_applies_before_finish_and_separator(make):
    class Plugin:
        def feed(self, token):
            return TextResult([token], [Action(kind="append", text="!")])
        def flush(self):
            return TextResult()

    daemon, capture, stt, injector, _, _ = make(live_typing=False, plugins=[Plugin()])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    daemon.session_toggle()
    stt.final("Hi")
    assert injector.text == "Hi!\n\n"


def test_final_result_tokens_are_emitted_before_its_actions(make):
    class Plugin:
        def feed(self, token):
            word = token.text.strip()
            action = Action(kind="append", text="1" if word == "one" else "2")
            return TextResult([Token(word, token.segment, token.tag)], [action])
        def flush(self):
            return TextResult()

    daemon, capture, stt, injector, _, _ = make(live_typing=False, plugins=[Plugin()])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("one two")
    daemon.session_toggle()
    stt.final("one two")
    assert injector.text == "one1two2\n\n"


def test_unknown_action_trigger_and_unsupported_command_are_logged(make):
    daemon, _, _, injector, _, _ = make()
    logs = []
    daemon._log = logs.append
    daemon._apply_action(Action(kind="bogus"))
    daemon._apply_action(Action(kind="trigger", command="nope"))
    daemon._apply_action(Action(kind="command", command="nope"))
    assert len(logs) == 3
    assert daemon.status()["state"] == "idle"
    assert injector.sent == []


def test_actions_on_idle_or_closed_segment_are_logged_and_ignored(make):
    daemon, capture, _, injector, _, _ = make()
    logs = []
    daemon._log = logs.append
    daemon._apply_action(Action(kind="remove", count=1))
    daemon._apply_action(Action(kind="replace", count=1, text="x"))
    assert daemon.status()["state"] == "idle"
    assert injector.sent == []
    start(daemon, capture)
    daemon._segment.output.finish()
    daemon._apply_action(Action(kind="append", text="x"))
    daemon._apply_action(Action(kind="remove", count=1))
    assert injector.sent == []
    assert daemon.status()["state"] == "recording"
    assert sum("ignored" in message for message in logs) == 4


def test_plugin_replace_beyond_open_segment_is_ignored(make):
    plugin = _echo_then(Action(kind="replace", count=99, text="x"))
    daemon, capture, stt, injector, cues, _ = make(plugins=[plugin])
    logs = []
    daemon._log = logs.append
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    assert daemon.status()["state"] == "recording"
    assert "error" not in cues.played
    assert injector.text == "Hi"
    assert all(
        not s or not isinstance(s[0], Key) or s[0].name != "BackSpace"
        for s in injector.sent
    )
    assert logs


def test_daemon_records_tokens_and_input_events(make):
    from voice_bridge.plugin_api import SttToken
    daemon, capture, stt, injector, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    stt.update("hello", tokens=[SttToken("Hello", 0, 500)])
    daemon.tag("thought")
    payload = daemon.timeline.payload()
    assert any(e["name"] == "session_start" and e["at_sample"] == 0 for e in payload["events"])
    tag_event = next(e for e in payload["events"] if e["name"] == "tag")
    assert tag_event["at_sample"] == 8000
    assert tag_event["data"] == {"name": "thought"}
    token = next(t for t in payload["tokens"] if t["text"].strip() == "hello")
    assert token["t0_sample"] == 0
    assert token["t1_sample"] == 8000


def test_daemon_records_session_events_and_segment_final(make):
    daemon, capture, stt, _, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    daemon.session_toggle()
    stt.final("bye")
    events = daemon.timeline.payload()["events"]
    assert events[0] == {
        "name": "session_start",
        "at_sample": 0,
        "at_ms": 0.0,
        "data": {"tag": "prose"},
    }
    toggles = [e for e in events if e["name"] == "session_toggle"]
    assert [(e["at_sample"], e["data"]) for e in toggles] == [
        (0, {"action": "start"}),
        (8000, {"action": "stop"}),
    ]
    finals = [e for e in events if e["name"] == "segment_final"]
    assert finals == [
        {
            "name": "segment_final",
            "at_sample": 8000,
            "at_ms": 500.0,
            "data": {
                "segment": 0,
                "tag": "prose",
                "text": "bye",
                "marker": None,
                "next_tag": None,
            },
        }
    ]
    stops = [e for e in events if e["name"] == "session_stop"]
    assert stops == [
        {"name": "session_stop", "at_sample": 8000, "at_ms": 500.0, "data": {"tag": "prose"}}
    ]


def test_daemon_records_segment_final_at_boundary_and_no_stop_on_tag_switch(make):
    daemon, capture, stt, _, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    daemon.tag("comment")
    capture.emit(1280)
    stt.final("one")
    events = daemon.timeline.payload()["events"]
    finals = [e for e in events if e["name"] == "segment_final"]
    assert finals == [
        {
            "name": "segment_final",
            "at_sample": 8000,
            "at_ms": 500.0,
            "data": {
                "segment": 0,
                "tag": "prose",
                "text": "one",
                "marker": None,
                "next_tag": "comment",
            },
        }
    ]
    assert not any(e["name"] == "session_stop" for e in events)


def test_daemon_records_segment_final_for_empty_segment(make):
    daemon, capture, stt, _, _, _ = make()
    start(daemon, capture)
    daemon.marker()
    stt.final("")
    finals = [
        e for e in daemon.timeline.payload()["events"] if e["name"] == "segment_final"
    ]
    assert finals == [
        {
            "name": "segment_final",
            "at_sample": 0,
            "at_ms": 0.0,
            "data": {
                "segment": 0,
                "tag": "prose",
                "text": "",
                "marker": 1,
                "next_tag": "prose",
            },
        }
    ]


def test_daemon_records_idle_tag_at_sample_zero(make):
    daemon, _, _, _, _, _ = make()
    daemon.tag("thought")
    events = daemon.timeline.payload()["events"]
    assert events == [
        {"name": "tag", "at_sample": 0, "at_ms": 0.0, "data": {"name": "thought"}}
    ]
    daemon.tag("thought")
    assert len(daemon.timeline.payload()["events"]) == 1


def test_daemon_records_marker_while_idle(make):
    daemon, _, _, _, _, _ = make()
    daemon.marker()
    assert daemon.timeline.payload()["events"] == [
        {"name": "marker", "at_sample": 0, "at_ms": 0.0, "data": {"number": 1}}
    ]


def test_daemon_records_marker_while_recording(make):
    daemon, capture, _, _, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    daemon.marker()
    markers = [e for e in daemon.timeline.payload()["events"] if e["name"] == "marker"]
    assert markers == [
        {"name": "marker", "at_sample": 8000, "at_ms": 500.0, "data": {"number": 1}}
    ]


def test_daemon_records_end_paragraph_event(make):
    daemon, capture, _, _, _, _ = make()
    start(daemon, capture)
    capture.emit(8000)
    daemon.end_paragraph()
    paragraphs = [
        e for e in daemon.timeline.payload()["events"] if e["name"] == "end_paragraph"
    ]
    assert paragraphs == [
        {"name": "end_paragraph", "at_sample": 8000, "at_ms": 500.0, "data": {}}
    ]


def test_daemon_records_final_tokens_when_live_typing_off(make):
    daemon, capture, stt, _, _, _ = make(live_typing=False)
    start(daemon, capture)
    capture.emit(8000)
    stt.update("hello")
    assert daemon.timeline.payload()["tokens"] == []
    daemon.session_toggle()
    stt.final("hello")
    tokens = daemon.timeline.payload()["tokens"]
    assert len(tokens) == 1
    assert tokens[0]["text"].strip() == "hello"
    assert tokens[0]["t0_sample"] == 0
    assert tokens[0]["t1_sample"] == 8000


def test_daemon_records_original_tokens_before_plugins(make):
    class Upper:
        def feed(self, token):
            return TextResult(
                [
                    Token(
                        token.text.upper(),
                        token.segment,
                        token.tag,
                        token.t0_sample,
                        token.t1_sample,
                    )
                ]
            )

        def flush(self):
            return TextResult()

    daemon, capture, stt, injector, _, _ = make(plugins=[Upper()])
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hello world")
    assert injector.text == "HELLO WORLD"
    tokens = daemon.timeline.payload()["tokens"]
    assert [t["text"] for t in tokens] == ["Hello ", "world"]


def test_hook_event_payload_includes_timeline(make, tmp_path):
    import json, sys, time
    from voice_bridge.plugin_api import SttToken
    capture_file = tmp_path / "payload.json"
    script = tmp_path / "hook.py"
    script.write_text(
        "import json, pathlib, sys\n"
        "p = json.load(sys.stdin)\n"
        f"pathlib.Path({str(capture_file)!r}).write_text(json.dumps(p))\n",
        encoding="utf-8",
    )
    daemon, capture, stt, injector, _, _ = make(hooks={"tag": (f"{sys.executable} {script}",)})
    start(daemon, capture)
    capture.emit(8000)
    stt.update("hello", tokens=[SttToken("Hello", 0, 500)])
    daemon.tag("thought")
    deadline = time.time() + 5
    while time.time() < deadline and not capture_file.exists():
        time.sleep(0.05)
    payload = json.loads(capture_file.read_text())
    assert payload["event"] == "tag"
    assert payload["at_sample"] == 8000
    assert payload["timeline"]["tokens"][0]["text"] == "hello"
    assert payload["timeline"]["events"][-1]["name"] == "tag"


def test_hook_append_action_types_into_open_segment(make, tmp_path):
    import json, sys, time
    script = tmp_path / "hook.py"
    script.write_text(
        "import json\n"
        "print(json.dumps([{'op': 'append', 'text': 'hello'}]))\n",
        encoding="utf-8",
    )
    daemon, capture, stt, injector, _, _ = make(
        hooks={"session_start": (f"{sys.executable} {script}",)}
    )
    start(daemon, capture)
    deadline = time.time() + 5
    while time.time() < deadline and "hello" not in injector.text:
        time.sleep(0.05)
    assert "hello" in injector.text


def test_trigger_hook_action_changes_tag(make, tmp_path):
    import json, sys, time
    script = tmp_path / "hook.py"
    script.write_text(
        "import json\n"
        "print(json.dumps([{'op': 'trigger', 'command': 'tag', 'args': {'name': 'comment'}}]))\n",
        encoding="utf-8",
    )
    daemon, capture, stt, injector, _, _ = make(
        hooks={"session_start": (f"{sys.executable} {script}",)}
    )
    start(daemon, capture)
    deadline = time.time() + 5
    while time.time() < deadline and daemon.status()["tag"] != "comment":
        time.sleep(0.05)
    assert daemon.status()["tag"] == "comment"


def test_failed_hook_does_not_break_session(make, tmp_path):
    import sys
    script = tmp_path / "fail.py"
    script.write_text("import sys; sys.exit(4)\n", encoding="utf-8")
    daemon, capture, stt, injector, _, _ = make(
        hooks={"tag": (f"{sys.executable} {script}",)}
    )
    start(daemon, capture)
    capture.emit(8000)
    daemon.tag("thought")
    assert daemon.status()["state"] == "recording"
    assert daemon.status()["tag"] == "thought"


@pytest.mark.parametrize("args", [{"name": "typo"}, {}])
def test_invalid_trigger_tag_is_logged_and_ignored_while_recording(make, args):
    plugin = _echo_then(Action(kind="trigger", command="tag", args=args))
    daemon, capture, stt, injector, cues, _ = make(plugins=[plugin])
    logs = []
    daemon._log = logs.append
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hi")
    assert daemon.status() == {
        "ok": True,
        "state": "recording",
        "tag": "prose",
        "input_level": 0.0,
    }
    assert cues.played == ["prose"]
    assert injector.text == "Hi"
    assert any(
        "trigger tag" in message and "ignored" in message for message in logs
    )


@pytest.mark.parametrize("live_typing", [True, False])
@pytest.mark.parametrize(
    ("action", "expected"),
    [
        (Action(kind="remove", count=1), "Hello las\n\n"),
        (Action(kind="replace", count=1, text="X"), "Hello lasX\n\n"),
    ],
)
def test_final_token_remove_and_replace_apply(make, live_typing, action, expected):
    class Plugin:
        def feed(self, token):
            actions = [action] if token.text.strip() == "last" else []
            return TextResult([token], actions)

        def flush(self):
            return TextResult()

    daemon, capture, stt, injector, _, _ = make(
        live_typing=live_typing, plugins=[Plugin()]
    )
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hello" if live_typing else "Hello last")
    daemon.session_toggle()
    stt.final("Hello last")
    assert buffer_text(injector.sent) == expected


@pytest.mark.parametrize("live_typing", [True, False])
@pytest.mark.parametrize(
    ("action", "expected"),
    [
        (Action(kind="remove", count=1), "H\n\n"),
        (Action(kind="replace", count=1, text="X"), "HX\n\n"),
    ],
)
def test_flush_remove_and_replace_apply(make, live_typing, action, expected):
    class Plugin:
        def feed(self, token):
            return TextResult([token])

        def flush(self):
            return TextResult(actions=[action])

    daemon, capture, stt, injector, _, _ = make(
        live_typing=live_typing, plugins=[Plugin()]
    )
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hi")
    daemon.session_toggle()
    stt.final("Hi")
    assert buffer_text(injector.sent) == expected


class RaisingEditor:
    def __init__(self, *, fail_on):
        self.fail_on = fail_on
        self.done = []

    def _maybe_fail(self, name):
        if name == self.fail_on:
            raise RuntimeError(f"editor {name} failed")

    def insert(self, text, *, prepare):
        self._maybe_fail("insert")
        self.done.append(("insert", text))

    def delete(self, count):
        self._maybe_fail("delete")
        self.done.append(("delete", count))

    def marker(self, number):
        self._maybe_fail("marker")
        self.done.append(("marker", number))

    def command(self, name, args):
        self._maybe_fail("command")
        self.done.append(("command", name))
        return True


def test_editor_error_from_plugin_action_fails_session(make):
    plugin = _echo_then(Action(kind="remove", count=1))
    daemon, capture, stt, injector, cues, _ = make(plugins=[plugin])
    daemon.editor = RaisingEditor(fail_on="delete")
    start(daemon, capture)
    capture.emit(8000)
    stt.update("Hi")
    assert daemon.status()["state"] == "idle"
    assert cues.played[-1] == "error"


def test_hook_action_editor_error_fails_session(make):
    daemon, capture, stt, injector, cues, _ = make()
    daemon.editor = RaisingEditor(fail_on="insert")
    start(daemon, capture)
    capture.emit(8000)
    daemon._on_hook_actions([Action(kind="append", text="x")])
    assert daemon.status()["state"] == "idle"
    assert cues.played[-1] == "error"


def test_failed_text_plugin_stays_disabled_in_next_session(make):
    class Broken:
        def __init__(self):
            self.calls = 0

        def feed(self, token):
            self.calls += 1
            raise RuntimeError("boom")

        def flush(self):
            raise RuntimeError("boom")

    plugin = Broken()
    daemon, capture, stt, injector, _, _ = make(plugins=[plugin])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Hello")
    assert injector.text == "Hello"
    assert plugin.calls == 1
    daemon.session_toggle()
    stt.final("Hello")
    assert daemon.status()["state"] == "idle"
    start(daemon, capture)
    capture.emit(16000)
    stt.update("Bye")
    assert injector.text == "Hello\n\nBye"
    assert plugin.calls == 1


def test_text_plugin_instance_state_persists_across_sessions(make):
    class Counter:
        def __init__(self):
            self.count = 0

        def feed(self, token):
            self.count += 1
            return TextResult(
                [
                    Token(
                        f"{token.text.strip()}{self.count}",
                        token.segment,
                        token.tag,
                        token.t0_sample,
                        token.t1_sample,
                    )
                ]
            )

        def flush(self):
            return TextResult()

    plugin = Counter()
    daemon, capture, stt, injector, _, _ = make(plugins=[plugin])
    start(daemon, capture)
    capture.emit(16000)
    stt.update("a")
    daemon.session_toggle()
    stt.final("a")
    assert daemon.status()["state"] == "idle"
    start(daemon, capture)
    capture.emit(16000)
    stt.update("b")
    assert buffer_text(injector.sent) == "a1\n\nb2"
    assert plugin.count == 2
