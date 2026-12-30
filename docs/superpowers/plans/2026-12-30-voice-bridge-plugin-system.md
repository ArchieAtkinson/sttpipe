# Voice-Bridge Plugin System Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn voice-bridge into a plugin host with an in-process Python text-plugin and editor-plugin API, a typed-output ledger supporting remove/replace, sample-indexed token/input timeline, subprocess hooks, and the Helix integration extracted as the first editor plugin. Audio plugins are deferred to v2.

**Architecture:** The daemon keeps capture, STT, segments/barriers and one 16 kHz sample clock. STT emits word tokens with optional token timings; a chain of text plugins transforms tokens and can return actions. Formatted output goes through a per-segment `SegmentOutput` ledger that can rewind and re-render trailing output for remove/replace, and through an `EditorPlugin` (built-in `HelixEditor` wraps wtype). Hooks are one-shot subprocess scripts receiving a JSON event and returning JSON actions.

**Tech Stack:** Python 3.14, pytest, unittest.mock, tomllib; Rust worker (`native/stt-worker`) using transcribe-cpp 0.6 `Stream::snapshot()`; existing wtype/Helix PTY integration tests.

**Spec:** `docs/superpowers/specs/2026-12-30-voice-bridge-plugin-system-design.md`

## Global Constraints

- Python tests run with `uv run pytest`; existing tests must keep passing after every task.
- Keep `live_typing = true` default behaviour: typed committed text is append-only except explicit plugin/script remove/replace actions.
- Sample rate is 16000 Hz (16 samples per ms). One timeline clock: capture samples from session start.
- Audio plugins are out of scope for this plan (v2).
- Do not change CLI commands, Niri binds, cue tones, or marker log format.
- Plugin failures in text processing are logged and that plugin is disabled; they never stop capture/STT. Hook failures are logged and never stop the session. Editor errors propagate as typing errors (fail session), matching existing injector failure.
- Do not introduce third-party Python dependencies.

## Review Focus

- A text plugin raises on the first or middle token: the plugin is disabled, original tokens pass through unmodified, and the session keeps recording.
- Remove/replace through escaped characters and wrappers (thought `*`, comment `--`): the ledger deletes the right number of typed characters and retypes the re-rendered suffix.
- With `live_typing = false`, a final text that revises committed updates must still type the final text once with no error cue and no partial output.
- A hook returning non-zero, malformed JSON, an invalid action, or timing out: the session continues and no action is applied.
- Backspace deletion in Helix: deleting regular characters, multibyte characters, and a newline/wrapper suffix leaves the buffer as the ledger expects.

---

### Task 1: Config keys for plugins, editor and hooks

**Files:**
- Modify: `src/voice_bridge/config.py`
- Test: `tests/test_config.py`

**Interfaces:**
- Produces: `HOOK_EVENTS: tuple[str, ...] = ("session_start", "session_stop", "segment_final", "tag", "marker", "end_paragraph", "session_toggle")`
- Produces: `Config` fields at end: `plugin_dir: Path`, `plugins: tuple[str, ...]`, `editor: str`, `hook_timeout_ms: int`, `hooks: dict[str, tuple[str, ...]]`
- Consumes: existing config loading/overrides pattern in `config.py`.

- [ ] **Step 1: Write failing config tests**

Add to `tests/test_config.py`:

```python
def test_plugin_and_hook_defaults(config, tmp_path):
    assert config.plugin_dir == tmp_path / "home" / ".config" / "voice-bridge" / "plugins"
    assert config.plugins == ()
    assert config.editor == "helix"
    assert config.hook_timeout_ms == 2000
    assert config.hooks == {}


def test_plugin_and_hook_overrides(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text(
        'plugin_dir = "~/plugins"\n'
        'plugins = ["commands", "cleanup"]\n'
        'editor = "myeditor"\n'
        'hook_timeout_ms = 500\n'
        '[hooks]\n'
        'segment_final = ["~/bin/notify"]\n'
        'marker = ["~/bin/mark --flag"]\n',
        encoding="utf-8",
    )
    cfg = load_config(cfg_file)
    assert cfg.plugin_dir == tmp_path / "home" / "plugins"
    assert cfg.plugins == ("commands", "cleanup")
    assert cfg.editor == "myeditor"
    assert cfg.hook_timeout_ms == 500
    assert cfg.hooks == {
        "segment_final": ("~/bin/notify",),
        "marker": ("~/bin/mark --flag",),
    }


def test_unknown_hook_event_is_rejected(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text('[hooks]\nnope = ["/bin/true"]\n', encoding="utf-8")
    with pytest.raises(ValueError, match="unknown hook event"):
        load_config(cfg_file)
```

Add `import pytest` at the top of `tests/test_config.py`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_config.py -v`
Expected: FAIL with missing attributes / unknown event not validated.

- [ ] **Step 3: Implement config fields**

In `config.py`:
- Add `HOOK_EVENTS` tuple as above.
- Add the five fields to `Config` after `live_typing`.
- In `_default_config`, compute `config_home = Path(env.get("XDG_CONFIG_HOME", str(home / ".config")))` and fill defaults: `plugin_dir=config_home / "voice-bridge" / "plugins"`, `plugins=()`, `editor="helix"`, `hook_timeout_ms=2000`, `hooks={}`.
- In `load_config`: `plugin_dir` goes through the Path/expanduser loop; `editor` through the string loop; `hook_timeout_ms` through the int loop; parse `plugins` as `tuple(str(x) for x in data["plugins"])`; parse `hooks` table: keys must be in `HOOK_EVENTS` else `raise ValueError(f"unknown hook event: {name!r}")`; values must be list of strings converted to tuples.

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_config.py -v`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/config.py tests/test_config.py
git commit -m "feat: add plugin, editor and hook config keys"
```

---

### Task 2: Editor plugin protocol and Helix editor plugin

**Files:**
- Create: `src/voice_bridge/plugin_api.py`
- Create: `src/voice_bridge/helix.py`
- Modify: `src/voice_bridge/daemon.py`
- Modify: `src/voice_bridge/cli.py`
- Modify: `tests/test_daemon.py`
- Modify: `tests/integration/test_helix_markers.py`
- Test: `tests/test_helix.py`

**Interfaces:**
- Produces in `plugin_api.py`:
  - `class EditorPlugin(Protocol): insert(self, text: str, *, prepare: bool) -> None; delete(self, count: int) -> None; marker(self, number: int) -> None; command(self, name: str, args: dict[str, Any]) -> bool`
- Produces in `helix.py`:
  - `INSERT_PREPARE`, `MARKER_TAIL`, `text_steps(text: str) -> list[Step]`, `type_steps(text: str) -> list[Step]`, `marker_steps(number: int) -> list[Step]`, `delete_steps(count: int) -> list[Step]`
  - `class HelixEditor: def __init__(self, injector)`, implements `insert`, `delete`, `marker`, `command`, plus `set_error_callback(callback)` forwarding to `injector.set_error_callback` if present.
- Consumes: `voice_bridge.wtype.Key`, `Text`, `Step`.
- Changes: `Daemon.__init__` parameter `injector` becomes `editor: EditorPlugin`.

- [ ] **Step 1: Write failing Helix plugin unit tests**

Create `tests/test_helix.py`:

```python
from voice_bridge.helix import (
    INSERT_PREPARE,
    MARKER_TAIL,
    HelixEditor,
    delete_steps,
    marker_steps,
    text_steps,
    type_steps,
)
from voice_bridge.wtype import Key, Text


class FakeInjector:
    def __init__(self):
        self.sent = []

    def send(self, steps):
        self.sent.append(list(steps))


def test_insert_prepares_only_when_asked():
    injector = FakeInjector()
    editor = HelixEditor(injector)
    editor.insert("Hi", prepare=True)
    editor.insert("!", prepare=False)
    assert injector.sent == [type_steps("Hi"), text_steps("!")]
    assert injector.sent[0][: len(INSERT_PREPARE)] == INSERT_PREPARE
    assert injector.sent[1] == [Text("!")]


def test_delete_sends_backspaces():
    injector = FakeInjector()
    HelixEditor(injector).delete(3)
    assert injector.sent == [[Key("BackSpace"), Key("BackSpace"), Key("BackSpace")]]
    assert delete_steps(0) == []


def test_marker_steps_are_preserved():
    injector = FakeInjector()
    HelixEditor(injector).marker(4)
    assert injector.sent == [marker_steps(4)]
    assert injector.sent[0][-len(MARKER_TAIL) :] == MARKER_TAIL
    assert injector.sent[0][len(INSERT_PREPARE)] == Text("[M4] ")


def test_command_jumplist_and_unknown():
    injector = FakeInjector()
    editor = HelixEditor(injector)
    assert editor.command("jumplist", {}) is True
    assert editor.command("nope", {}) is False
    assert injector.sent == [[Key("Escape"), Key("s", ("ctrl",)), Text("i")]]
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_helix.py -v`
Expected: FAIL `ModuleNotFoundError: voice_bridge.helix`.

- [ ] **Step 3: Implement plugin_api.py and helix.py, move daemon helpers**

- Create `plugin_api.py` with `from __future__ import annotations`, imports, and the `EditorPlugin` Protocol above.
- Move `INSERT_PREPARE`, `MARKER_TAIL`, `_stderr_log`? (keep `_stderr_log` in daemon), `text_steps`, `type_steps`, `marker_steps` from `daemon.py` into `helix.py` unchanged. Add `delete_steps(count)` returning `[Key("BackSpace") for _ in range(count)]` when count > 0 else `[]`.
- Implement `HelixEditor` methods using those step builders and `self.injector.send(...)`; `insert` uses `type_steps` when `prepare` else `text_steps`; `delete` sends only if count > 0; `marker` sends `marker_steps(number)`; `command` supports `"jumplist"` sending `[Key("Escape"), Key("s", ("ctrl",)), Text("i")]` and returns True, otherwise False.
- In `daemon.py`: remove the moved constants/functions; replace `self.injector` with `self.editor`; `_type_for_segment` calls `self.editor.insert(text, prepare=not segment.insert_ready)` then sets `insert_ready = True`; `_write_marker` calls `self.editor.marker(number)`; error callback setup uses `getattr(self.editor, "set_error_callback", None)`.
- In `cli.py` `_serve`: construct `Daemon(..., editor=HelixEditor(typing), ...)` instead of `injector=typing` (import `HelixEditor` from `voice_bridge.helix`). Task 7 replaces this with plugin loading.
- Update `tests/test_daemon.py` `make` helper to build `HelixEditor(injector)` and pass `editor=editor`; update imports `INSERT_PREPARE`, `MARKER_TAIL` to come from `voice_bridge.helix`.
- Update `tests/integration/test_helix_markers.py` imports of `marker_steps`, `type_steps` to `voice_bridge.helix`; in `_send` add `elif step.name == "BackSpace": child.send("\x7f")`. Add tests:

```python
def test_backspace_deletes_typed_character(tmp_path):
    steps = [*type_steps("ab"), Key("BackSpace"), *text_steps("c")]
    assert run_helix(tmp_path, "Hello\n", steps=steps) == "acHello\n"


def test_backspace_deletes_multibyte_character(tmp_path):
    steps = [*type_steps("aé"), Key("BackSpace"), *text_steps("c")]
    assert run_helix(tmp_path, "Hello\n", steps=steps) == "acHello\n"
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_helix.py tests/test_daemon.py -v`
Expected: PASS. (Integration test runs with `uv run pytest -m integration tests/integration/test_helix_markers.py -v` when helix is on PATH; otherwise it skips.)

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/plugin_api.py src/voice_bridge/helix.py src/voice_bridge/daemon.py src/voice_bridge/cli.py tests/test_helix.py tests/test_daemon.py tests/integration/test_helix_markers.py
git commit -m "refactor: extract Helix typing into editor plugin"
```

---

### Task 3: Segment output ledger with rewindable remove/replace

**Files:**
- Create: `src/voice_bridge/output.py`
- Modify: `src/voice_bridge/daemon.py`
- Test: `tests/test_output.py`

**Interfaces:**
- Produces in `output.py`:
  - `class SegmentOutput`:
    - `__init__(self, tag: str)`
    - `raw: str` property, `emitted: str` property, `content: bool` property, `closed: bool` property
    - `feed(self, raw_delta: str) -> str` — returns newly formatted text to type
    - `finish(self) -> str` — closes wrapper; raises no error if called again? (calls after done return `""` like formatter)
    - `discard_pending_whitespace(self) -> None`
    - `remove(self, count: int) -> tuple[int, str]` — returns `(chars_to_delete, text_to_retype)` for removing `count` trailing emitted characters; raises `ValueError` for count out of range or when closed
    - `replace(self, count: int, raw_delta: str) -> tuple[int, str]` — remove `count` trailing emitted characters and feed `raw_delta` as raw text; returns combined delete/retype pair; raises `ValueError` same as remove.
- Consumes: `formatting.IncrementalFormatter`.
- Changes: `Segment` in daemon uses `SegmentOutput` instead of `IncrementalFormatter`.

- [ ] **Step 1: Write failing output ledger tests**

Create `tests/test_output.py`:

```python
import pytest
from voice_bridge.output import SegmentOutput


def test_feed_and_finish_match_formatter():
    out = SegmentOutput("thought")
    chunks = [out.feed("hel"), out.feed("lo "), out.finish()]
    assert "".join(chunks) == "*hello*"
    assert out.emitted == "*hello*"
    assert out.content is True


def test_remove_retypes_only_needed_suffix():
    out = SegmentOutput("thought")
    assert out.feed("hello") == "*hello"
    assert out.remove(2) == (2, "")
    assert out.emitted == "*hel"
    assert out.feed("p") == "p"
    assert out.emitted == "*help"


def test_remove_through_escaped_thought_content():
    out = SegmentOutput("thought")
    assert out.feed("a*b") == "*a\\*b"
    assert out.remove(1) == (1, "")
    assert out.emitted == "*a\\*"
    assert out.finish() == "*"


def test_replace_trailing_text():
    out = SegmentOutput("prose")
    out.feed("hello")
    assert out.replace(2, "XY") == (2, "XY")
    assert out.emitted == "helXY"


def test_remove_entire_segment_output():
    out = SegmentOutput("prose")
    out.feed("hi")
    assert out.remove(2) == (2, "")
    assert out.emitted == ""
    assert out.content is False


def test_remove_out_of_range_and_closed_rejected():
    out = SegmentOutput("prose")
    out.feed("hi")
    with pytest.raises(ValueError):
        out.remove(3)
    out.finish()
    with pytest.raises(ValueError):
        out.remove(1)
    with pytest.raises(ValueError):
        out.replace(1, "x")
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_output.py -v`
Expected: FAIL `ModuleNotFoundError: voice_bridge.output`.

- [ ] **Step 3: Implement SegmentOutput and wire into daemon**

Implementation requirements for `SegmentOutput`:
- Own a `IncrementalFormatter(tag)`, `self._raw`, `self._emitted`, and `self._origin: list[int]` mapping each emitted character to the index of the raw character that produced it.
- `feed` loops over each character of `raw_delta`, records its raw index, calls `self._formatter.feed(char)`, appends returned characters to `_emitted` with that raw index in `_origin`, and returns the concatenated new output. (Calling `feed` with one character at a time preserves exact `IncrementalFormatter` behaviour.)
- `finish` calls `self._formatter.finish()`; maps each closing character to the last raw index if raw is non-empty, appends and returns; sets `closed = True`.
- `content` returns the formatter's body-seen state (store a flag set when `feed` returns non-empty or expose from formatter via `self._formatter.content` before finish; after finish it remains true).
- `remove(count)`: validate not closed, `1 <= count <= len(_emitted)` (or allow `count == 0` returning `(0, "")`); compute `cut = len(_emitted) - count`; `keep_raw = "" if cut == 0 else self._raw[: self._origin[cut]]`; re-render `keep_raw` through a fresh `IncrementalFormatter(tag)` using the same char-by-char mapping to get `new_emitted` and `new_origin`; find common prefix length of old `_emitted` and `new_emitted`; replace state with `_raw = keep_raw`, `_emitted = new_emitted`, `_origin = new_origin`; return `(len(old) - common, new_emitted[common:])`.
- `replace(count, raw_delta)`: call remove for the delete/retype pair, then `feed(raw_delta)` for appended output and return `(delete_count, retype_text + appended)`; state updated. Validate closed before mutating.
- `discard_pending_whitespace` forwards to formatter.
- In `daemon.py`: replace `Segment.formatter` with `Segment.output: SegmentOutput` created in `__post_init__`; update `_type_for_segment` (no change), `_on_update` calls `segment.output.feed(delta)` instead of `segment.formatter.feed(delta)`; `_complete_segment` uses `segment.output.feed(delta)` and `segment.output.finish()`, plus `segment.output.discard_pending_whitespace()` before feeding the final suffix; `_on_final` separator checks `segment.output.content` instead of `segment.formatter.content`; `_fail` finishes via `segment.output.finish()`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_output.py tests/test_daemon.py tests/test_formatting.py -v`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/output.py src/voice_bridge/daemon.py tests/test_output.py
git commit -m "feat: add rewindable segment output ledger"
```

---

### Task 4: STT token timings and word TokenBuilder

**Files:**
- Modify: `src/voice_bridge/plugin_api.py`
- Create: `src/voice_bridge/tokens.py`
- Modify: `src/voice_bridge/stt.py`
- Modify: `src/voice_bridge/daemon.py`
- Modify: `native/stt-worker/src/main.rs`
- Modify: `tests/test_stt.py`
- Modify: `tests/test_daemon.py`
- Test: `tests/test_tokens.py`

**Interfaces:**
- Produces in `plugin_api.py`:
  - `@dataclass(frozen=True) class SttToken: text: str; t0_ms: int | None = None; t1_ms: int | None = None`
  - `@dataclass(frozen=True) class Token: text: str; segment: int; tag: str; t0_sample: int | None = None; t1_sample: int | None = None`
- Changes in `stt.py` Protocol `SttWorker` and `SttProcess`:
  - `on_update(segment: int, committed: str, tentative: str, tokens: list[SttToken]) -> None`
  - `on_final(segment: int, text: str, tokens: list[SttToken]) -> None`
  - Worker NDJSON update/final events may contain `"tokens": [{"text": str, "t0_ms": int|null, "t1_ms": int|null}]`; missing tokens yields `[]`.
- Produces in `tokens.py`:
  - `split_delta(delta: str) -> list[str]` — regex `r"\s*\S+\s*|\s+"`, dropping empty strings.
  - `class TokenBuilder: __init__(self, segment: int, tag: str, start_sample: int); feed(self, delta: str, stt_tokens: Sequence[SttToken], audio_end_sample: int) -> list[Token]`

- [ ] **Step 1: Write failing token tests**

Create `tests/test_tokens.py`:

```python
from voice_bridge.plugin_api import SttToken
from voice_bridge.tokens import TokenBuilder, split_delta


def test_split_delta_keeps_whitespace_with_words():
    assert split_delta("Hello world") == ["Hello ", "world"]
    assert split_delta(" leading") == [" leading"]
    assert split_delta("  ") == ["  "]


def test_token_times_use_stt_token_rows():
    builder = TokenBuilder(segment=2, tag="thought", start_sample=16000)
    tokens = builder.feed(
        "Hello world",
        [SttToken("Hello", 0, 400), SttToken("world", 400, 800)],
        audio_end_sample=30000,
    )
    assert [(t.text, t.t0_sample, t.t1_sample) for t in tokens] == [
        ("Hello ", 16000, 22400),
        ("world", 22400, 28800),
    ]
    assert all(t.segment == 2 and t.tag == "thought" for t in tokens)


def test_token_times_fall_back_to_audio_bounds_without_timings():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=8000)
    tokens = builder.feed("Hello", [SttToken("Hello")], audio_end_sample=16000)
    assert [(t.t0_sample, t.t1_sample) for t in tokens] == [(8000, 16000)]


def test_token_times_fall_back_when_rows_do_not_match_text():
    builder = TokenBuilder(segment=0, tag="prose", start_sample=0)
    tokens = builder.feed("Hello", [SttToken("unrelated", 0, 100)], audio_end_sample=3200)
    assert [(t.t0_sample, t.t1_sample) for t in tokens] == [(0, 3200)]
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_tokens.py -v`
Expected: FAIL `ModuleNotFoundError: voice_bridge.tokens`.

- [ ] **Step 3: Implement token types, builder, STT client and worker**

- Add `SttToken` and `Token` frozen dataclasses to `plugin_api.py`.
- Implement `tokens.py`: `split_delta` via `re.findall(r"\s*\S+\s*|\s+", delta)`. `TokenBuilder` keeps `self._raw` (cumulative committed delta text), `self._cursor` index into STT token text, and `self._last_sample` (initialized to `start_sample`). In `feed`: append delta to `self._raw`; build `concat = "".join(t.text for t in stt_tokens)`; keep cumulative char boundaries for each row (start/end offsets); for each piece from `split_delta`, search `piece.strip()` in `concat` starting at `self._cursor` (advance cursor to end of match); find all rows whose char span overlaps the match; if any overlapping rows have non-None t0/t1, map `t0_sample = start_sample + min(t0_ms) * 16`, `t1_sample = start_sample + max(t1_ms) * 16`; else (no match or missing times) `t0_sample = self._last_sample`, `t1_sample = max(t0_sample, audio_end_sample)`. Set `self._last_sample = t1_sample`. Return list of `Token(text=piece, segment=..., tag=..., t0_sample=..., t1_sample=...)`. Empty/whitespace-only piece with no rows still gets fallback span.
- In `stt.py`: parse `tokens` from update/final JSON as `list[SttToken]` (with `text` string and `t0_ms`/`t1_ms` ints or None); pass as 4th/3rd callback argument. Update both `_read_loop` branches.
- In `native/stt-worker/src/main.rs`: add `TokenRow { text: String, t0_ms: Option<i64>, t1_ms: Option<i64> }` serialized; add `tokens: Vec<TokenRow>` to `Event::Update` and `Event::Final`. Add helper `fn stream_tokens(stream: &Stream<'_>) -> Vec<TokenRow>` that uses `stream.snapshot()`; `timed = matches!(snapshot.timestamp_kind, TimestampKind::Token | TimestampKind::Word)`; map each token to text and `timed.then_some(t0_ms)` / `timed.then_some(t1_ms)`. Use in update (`after `let text = stream.text();`) and final; import `TimestampKind` from `transcribe_cpp`.
- In `daemon.py`: update `_on_update(self, segment_id, committed, tentative, tokens)` and `_on_final(self, segment_id, text, tokens)` signatures (ignore `tokens` for now, Task 5 uses them). Update `FakeStt` in `tests/test_daemon.py`: `update(self, committed, tentative="", segment=None, tokens=())` calls `on_update(..., list(tokens))`; `final(self, text, segment=None, tokens=())` calls `on_final(..., list(tokens))`.
- Update `tests/test_stt.py` fake worker to include `tokens` on update/final and assert `SttProcess` passes `SttToken` objects; add test that a worker event without `tokens` yields `[]`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_tokens.py tests/test_stt.py tests/test_daemon.py -v`
Run: `cargo build --release --manifest-path native/stt-worker/Cargo.toml`
Expected: Python tests PASS and cargo build succeeds.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/plugin_api.py src/voice_bridge/tokens.py src/voice_bridge/stt.py src/voice_bridge/daemon.py native/stt-worker/src/main.rs tests/test_tokens.py tests/test_stt.py tests/test_daemon.py
git commit -m "feat: emit token timings from stt worker and build word tokens"
```

---

### Task 5: Text plugin pipeline in daemon

**Files:**
- Modify: `src/voice_bridge/plugin_api.py`
- Create: `src/voice_bridge/pipeline.py`
- Modify: `src/voice_bridge/daemon.py`
- Test: `tests/test_pipeline.py`
- Modify: `tests/test_daemon.py`

**Interfaces:**
- Produces in `plugin_api.py`:
  - `@dataclass(frozen=True) class Action: kind: str; text: str = ""; count: int = 0; command: str = ""; args: dict[str, Any] = field(default_factory=dict)`
  - `@dataclass class TextResult: tokens: list[Token] = field(default_factory=list); actions: list[Action] = field(default_factory=list)`
  - `class TextPlugin(Protocol): feed(self, token: Token) -> TextResult; flush(self) -> TextResult`
- Produces in `pipeline.py`:
  - `class TextPipeline: __init__(self, plugins: Sequence[TextPlugin] = (), log: Callable[[str], None] | None = None); feed(self, token: Token) -> tuple[list[Token], list[Action]]; flush(self) -> tuple[list[Token], list[Action]]; active: list[TextPlugin]`
- Changes in `daemon.py`:
  - `Daemon.__init__(..., plugins: Sequence[TextPlugin] = ())` builds `self.pipeline = TextPipeline(plugins, log=self._log)`.
  - `Segment` gains `token_builder: TokenBuilder` created in `__post_init__` with `(id, tag, start_sample)`.
  - Committed deltas go through `TokenBuilder` -> `TextPipeline`; tokens are emitted to `SegmentOutput` in order. `live_typing = true`: feed pipeline per update; `live_typing = false`: feed pipeline at final from the final text tokens; flush pipeline at final in both modes.
  - Action returns from the pipeline are ignored in this task (Task 6 adds execution).

- [ ] **Step 1: Write failing pipeline tests**

Create `tests/test_pipeline.py`:

```python
from voice_bridge.pipeline import TextPipeline
from voice_bridge.plugin_api import Action, TextResult, Token


def tok(text):
    return Token(text=text, segment=0, tag="prose", t0_sample=0, t1_sample=100)


class Upper:
    def feed(self, token):
        return TextResult([Token(token.text.upper(), token.segment, token.tag,
                                  token.t0_sample, token.t1_sample)])

    def flush(self):
        return TextResult()


class HoldFirst:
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


class DropAndAct:
    def feed(self, token):
        if token.text.strip() == "marker":
            return TextResult(actions=[Action(kind="trigger", command="marker")])
        return TextResult([token])

    def flush(self):
        return TextResult()


class Broken:
    def feed(self, token):
        raise RuntimeError("boom")

    def flush(self):
        raise RuntimeError("boom")


def test_pipeline_transforms_in_order():
    pipe = TextPipeline([Upper(), HoldFirst()])
    tokens, actions = pipe.feed(tok("a"))
    assert (tokens, actions) == ([], [])
    tokens, actions = pipe.feed(tok("b"))
    assert [t.text for t in tokens] == ["A", "B"]


def test_pipeline_flush_releases_held_token():
    pipe = TextPipeline([HoldFirst()])
    assert pipe.feed(tok("a")) == ([], [])
    tokens, actions = pipe.flush()
    assert [t.text for t in tokens] == ["a"]


def test_pipeline_collects_actions_and_drops_tokens():
    pipe = TextPipeline([DropAndAct()])
    tokens, actions = pipe.feed(tok("marker "))
    assert tokens == []
    assert actions == [Action(kind="trigger", command="marker")]


def test_pipeline_disables_failing_plugin_and_passes_tokens():
    logs = []
    pipe = TextPipeline([Broken(), Upper()], log=logs.append)
    tokens, _ = pipe.feed(tok("a"))
    assert [t.text for t in tokens] == ["A"]
    assert len(pipe.active) == 1
    assert any("boom" in line for line in logs)
    tokens, _ = pipe.feed(tok("b"))
    assert [t.text for t in tokens] == ["B"]
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_pipeline.py -v`
Expected: FAIL `ModuleNotFoundError: voice_bridge.pipeline`.

- [ ] **Step 3: Implement pipeline and daemon token integration**

`TextPipeline`:
- `feed(token)`: `current = [token]`, `actions = []`; for each plugin in `list(self.active)`: transform `current` through `plugin.feed`; if plugin raises, log and remove from `self.active`, keep input tokens unchanged for remaining plugins; collect returned actions in order; continue with next plugin. Return `(current, actions)`.
- `flush()`: for each plugin in `list(self.active)`: call `plugin.flush()`; on error log/disable/pass-through; tokens returned are then fed through the remaining active plugins via the same feed helper. Return `(tokens, actions)`.

Daemon (keep all existing tests green):
- Remove `self.injector` references already gone; `self.pipeline = TextPipeline(plugins, log=self._log)`.
- Add helper `_process_tokens(segment, tokens, actions_sink)`: for each token: call `pipeline.feed(token)`, emit returned tokens via `_emit_token_text(segment, token.text)`, collect actions; `_flush_pipeline(segment, actions_sink)` calls `pipeline.flush()` and emits returned tokens. `_emit_token_text(segment, text)`: `formatted = segment.output.feed(text)`; if formatted: `_type_for_segment(segment, formatted)`.
- `_on_update`: if `not self.config.live_typing`: return (existing behaviour). Else validate append-only prefix as before, compute `delta`, update `segment.raw_fed = committed`; derive tokens with `segment.token_builder.feed(delta, tokens, self._segment_sent_until)`; call `_process_tokens(segment, derived, actions)`. (Actions currently dropped after collection; Task 6 calls `_apply_actions`.)
- `_complete_segment(segment, final_text, final_tokens)`: keep existing stable-prefix/revision rules:
  - Determine `delta`: if `not segment.raw_fed`: `delta = final_text`; elif `final_text.startswith(segment.raw_fed.strip())`: `segment.output.discard_pending_whitespace()`; `delta = final_text[len(segment.raw_fed.strip()):]`; else revision: log, play error cue, `delta = ""`.
  - Derive tokens from `delta` using `segment.token_builder.feed(delta, final_tokens, self._segment_sent_until)`; call `_process_tokens`; call `_flush_pipeline`; then `closing = segment.output.finish()`; type closing via `_type_for_segment` if non-empty. Return `segment.output.content`.
- `_on_final(segment_id, text, tokens)`: call `content = self._complete_segment(segment, text, tokens)`; if `content`: type separator (`"\n\n"` if boundary.paragraph_end else `" "`) via `_type_for_segment`. Rest unchanged.
- Note: for `live_typing = false`, `_on_update` never set `raw_fed`, so `_complete_segment` sees empty `raw_fed` and derives tokens from the full final text; flush still runs.

Add daemon tests:
```python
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
    from voice_bridge.pipeline import TextPipeline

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
```

Add `plugins` kwarg to `make` helper: `def _make(live_typing=True, plugins=(), **overrides)` passing `plugins=plugins` to Daemon. Test `test_live_typing_false_runs_plugins_on_final_tokens`: use Upper plugin; `make(live_typing=False, plugins=[Upper()])`; start; capture.emit; stt.update("helo"); assert injector.text == ""; session_toggle; stt.final("Hello."); assert injector.text == "HELLO.\n\n"; assert "error" not in cues.played. (Existing revision test with live true unchanged.)

Also test failing plugin through daemon? Pipeline test covers; daemon logs through pipeline. Add one:
```python
def test_failing_text_plugin_is_bypassed_in_daemon(make):
    class Broken:
        def feed(self, token): raise RuntimeError("boom")
        def flush(self): raise RuntimeError("boom")
    daemon, capture, stt, injector, _, _ = make(plugins=[Broken()])
    start(daemon, capture); capture.emit(16000)
    stt.update("Hello")
    assert injector.text == "Hello"
```

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_pipeline.py tests/test_daemon.py -v`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/plugin_api.py src/voice_bridge/pipeline.py src/voice_bridge/daemon.py tests/test_pipeline.py tests/test_daemon.py
git commit -m "feat: route tokens through text plugin pipeline"
```

---

### Task 6: Plugin actions, typed edits, triggers and editor commands

**Files:**
- Modify: `src/voice_bridge/daemon.py`
- Test: `tests/test_daemon.py`

**Interfaces:**
- Consumes: `Action`, `TextPlugin`, `SegmentOutput.remove/replace`, `EditorPlugin.insert/delete/command`, daemon existing `tag`, `marker`, `end_paragraph`, `session_toggle`.
- Produces: `Daemon._apply_action(action: Action) -> None` and `Daemon._apply_actions(actions: Sequence[Action]) -> None`; actions are applied after the tokens returned by the same `TextResult` are emitted; within a `TextResult` order is tokens first, then actions in list order; actions from consecutive tokens/flush are applied in order.
- Action semantics:
  - `append`: raw text formatted through the open segment's `SegmentOutput`; while idle types directly via `editor.insert(text, prepare=True)`.
  - `remove` (`count`): trailing emitted characters of the open, non-ending, non-closed segment; writer returns `(delete, retype)`; call `editor.delete(delete)` if delete > 0, then `editor.insert(retype, prepare=False)` if retype non-empty.
  - `replace` (`count`, `text`): writer.replace; same editor calls.
  - `trigger`: `command` in `"tag"` (arg `name`), `"marker"`, `"end-paragraph"`, `"session-toggle"`; call daemon method; unknown logs.
  - `command`: `editor.command(action.command, action.args)`; if False logs unsupported.
  - Unknown kind / invalid remove count / edit while no open segment: log and ignore; session continues.

- [ ] **Step 1: Write failing daemon action tests**

Add to `tests/test_daemon.py` (adjust imports as needed from `voice_bridge.plugin_api import Action, TextResult, Token`, `voice_bridge.wtype import Key`):

```python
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
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_daemon.py -k "action" -v`
Expected: FAIL because actions are dropped/`_apply_action` missing.

- [ ] **Step 3: Implement `_apply_action` and wire it into token processing**

- In daemon, implement `_apply_actions` iterating `_apply_action` under existing lock (call from `_on_update`/`_complete_segment` after emitting returned tokens from each `TextResult` and from `_flush_pipeline`).
- Implement each action kind as specified in Interfaces. For append on open segment: if `self._segment is not None and not self._segment.ending and not self._segment.output.closed`: `formatted = self._segment.output.feed(action.text)`; if formatted: `_type_for_segment(self._segment, formatted)`. While `self.state == IDLE`: `self.editor.insert(action.text, prepare=True)`. Otherwise log ignored.
- For remove/replace: require `self._segment is not None and not self._segment.ending and not self._segment.output.closed`; if not, log and return. Wrap `segment.output.remove/replace` in `try/except ValueError` -> log and return. Call `self.editor.delete(delete)` when delete > 0, `self.editor.insert(insert, prepare=False)` when insert.
- Trigger map: `"tag"` calls `self.tag(str(action.args.get("name", "")))`; `"marker"` -> `self.marker()`; `"end-paragraph"` -> `self.end_paragraph()`; `"session-toggle"` -> `self.session_toggle()`; unknown logs. (Daemon lock is an RLock so re-entrant calls are safe.)
- Command calls `self.editor.command(action.command, action.args)`; false -> log unsupported.
- Be careful: when a plugin action triggers `tag`/`marker`, it may change `self._segment`/boundaries; after applying actions continue with normal token processing where safe. For the test where token "marker " triggers marker, token is dropped so no further token emitted; `_add_boundary` handles pipeline.

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_daemon.py -v`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/daemon.py tests/test_daemon.py
git commit -m "feat: execute plugin actions for append, edit, trigger and commands"
```

---

### Task 7: Plugin loading, registry and CLI wiring

**Files:**
- Modify: `src/voice_bridge/plugin_api.py`
- Create: `src/voice_bridge/plugins.py`
- Modify: `src/voice_bridge/cli.py`
- Test: `tests/test_plugins.py`

**Interfaces:**
- Produces in `plugin_api.py`:
  - `class PluginRegistry: texts: list[TextPlugin]; editors: dict[str, EditorPlugin]; def text(self, plugin: TextPlugin) -> None; def editor(self, name: str, plugin: EditorPlugin) -> None`
- Produces in `plugins.py`:
  - `load_plugins(config: Config, injector: Any, log: Callable[[str], None] | None = None) -> tuple[list[TextPlugin], EditorPlugin]`
  - Plugin module convention: module exports `register(registry: PluginRegistry) -> None`.
  - Resolution order per name in `config.plugins`: file `config.plugin_dir / f"{name}.py"` loaded via `importlib.util.spec_from_file_location`, else `importlib.import_module(name)`. Import or `register` failure logs and skips that module.
  - Built-in editor `"helix"` registers `HelixEditor(injector)`. If `config.editor` is not among registered editors after loading plugins, raise `RuntimeError(f"editor plugin not found: {config.editor}")`.
- Changes in `cli.py` `_serve`: after creating `typing = AsyncInjector(...)`, call `plugins, editor = load_plugins(config, typing)` and construct `Daemon(..., editor=editor, plugins=plugins, ...)`, replacing the direct `editor=HelixEditor(typing)` construction from Task 2 and removing the `HelixEditor` import if unused.

- [ ] **Step 1: Write failing plugin loader tests**

Create `tests/test_plugins.py`:

```python
from dataclasses import replace

import pytest
from voice_bridge.helix import HelixEditor
from voice_bridge.plugin_api import TextResult, Token
from voice_bridge.plugins import load_plugins


class FakeInjector:
    def send(self, steps):
        pass


def _write_plugin(directory, name, body):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{name}.py").write_text(body, encoding="utf-8")


UPPER = """
from voice_bridge.plugin_api import TextResult, Token

class Upper:
    def feed(self, token):
        return TextResult([Token(token.text.upper(), token.segment, token.tag,
                                  token.t0_sample, token.t1_sample)])
    def flush(self):
        return TextResult()

def register(registry):
    registry.text(Upper())
"""


def test_loads_file_plugin_and_default_helix_editor(config, tmp_path):
    _write_plugin(tmp_path / "plugins", "upper", UPPER)
    cfg = replace(config, plugin_dir=tmp_path / "plugins", plugins=("upper",))
    texts, editor = load_plugins(cfg, FakeInjector())
    assert isinstance(editor, HelixEditor)
    assert len(texts) == 1
    token = Token("hi", 0, "prose")
    out = texts[0].feed(token)
    assert out.tokens[0].text == "HI"


def test_missing_plugin_is_logged_and_skipped(config, tmp_path):
    logs = []
    cfg = replace(config, plugin_dir=tmp_path / "plugins", plugins=("missing",))
    texts, editor = load_plugins(cfg, FakeInjector(), log=logs.append)
    assert texts == []
    assert isinstance(editor, HelixEditor)
    assert any("missing" in line for line in logs)


def test_custom_editor_plugin(config, tmp_path):
    _write_plugin(
        tmp_path / "plugins",
        "fake_editor",
        """
class FakeEditor:
    def insert(self, text, *, prepare): pass
    def delete(self, count): pass
    def marker(self, number): pass
    def command(self, name, args): return False

def register(registry):
    registry.editor("fake", FakeEditor())
""",
    )
    cfg = replace(
        config,
        plugin_dir=tmp_path / "plugins",
        plugins=("fake_editor",),
        editor="fake",
    )
    _, editor = load_plugins(cfg, FakeInjector())
    assert type(editor).__name__ == "FakeEditor"


def test_unknown_editor_raises(config, tmp_path):
    cfg = replace(config, plugin_dir=tmp_path / "plugins", editor="nope")
    with pytest.raises(RuntimeError, match="editor plugin not found"):
        load_plugins(cfg, FakeInjector())
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_plugins.py -v`
Expected: FAIL `ModuleNotFoundError: voice_bridge.plugins`.

- [ ] **Step 3: Implement registry, loader and CLI wiring**

- Add `PluginRegistry` to `plugin_api.py` with list/dict fields and methods.
- Implement `plugins.py` as specified; use `Path`s, `importlib`, `shlex` not needed. Register built-in helix first as `registry.editor("helix", HelixEditor(injector))`; load modules in listed order; log with `logs` or `print(... file=sys.stderr)` default. Catch `Exception as exc` around import/register and log `plugin <name> failed: <exc>`.
- Update `cli.py` `_serve` as specified; keep `typing.start()` before serving.

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_plugins.py tests/test_cli.py -v`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/plugin_api.py src/voice_bridge/plugins.py src/voice_bridge/cli.py tests/test_plugins.py
git commit -m "feat: load text and editor plugins from config"
```

---

### Task 8: Sample-indexed timeline

**Files:**
- Create: `src/voice_bridge/timeline.py`
- Modify: `src/voice_bridge/daemon.py`
- Test: `tests/test_timeline.py`
- Modify: `tests/test_daemon.py`

**Interfaces:**
- Produces in `timeline.py`:
  - `@dataclass(frozen=True) class TimelineEvent: name: str; at_sample: int; data: dict[str, Any]`
  - `class Timeline: __init__(self); event(self, name: str, at_sample: int, **data: Any) -> None; token(self, token: Token) -> None; payload(self) -> dict[str, Any]`
- `payload()` returns:
  ```python
  {
    "events": [
      {"name": e.name, "at_sample": e.at_sample, "at_ms": e.at_sample / 16.0, "data": dict(e.data)}
      ...
    ],
    "tokens": [
      {"text": t.text, "segment": t.segment, "tag": t.tag,
       "t0_sample": t.t0_sample, "t1_sample": t.t1_sample,
       "t0_ms": None if t.t0_sample is None else t.t0_sample / 16.0,
       "t1_ms": None if t.t1_sample is None else t.t1_sample / 16.0}
      ...
    ],
  }
  ```
- Daemon `self.timeline = Timeline()` public. Records tokens derived from STT before pipeline transformation (original token text/spans) via `timeline.token(token)`. Records events:
  - `session_start` at sample 0 with `tag=...` when a session starts.
  - `session_toggle` at captured sample with `action="start"` or `"stop"` when toggle is accepted.
  - `tag` at captured sample with `name=...` when tag changes or is set idle (at sample 0 when idle).
  - `marker` at captured sample (0 idle) with `number=...`.
  - `end_paragraph` at captured sample.
  - `segment_final` at boundary.at_sample with `segment=id`, `tag=segment.tag`, `text=final_text`, `marker=boundary.marker`, `next_tag=boundary.next_tag` when a segment finalises.
  - `session_stop` at boundary.at_sample with `tag=segment.tag` when finalising the stopping segment.

- [ ] **Step 1: Write failing timeline tests**

Create `tests/test_timeline.py`:

```python
from voice_bridge.plugin_api import Token
from voice_bridge.timeline import Timeline


def test_timeline_payload_converts_samples_to_ms():
    timeline = Timeline()
    timeline.event("tag", 16000, name="thought")
    timeline.token(Token("hi ", 2, "thought", 8000, 16000))
    timeline.token(Token("there", 2, "thought"))
    payload = timeline.payload()
    assert payload["events"] == [
        {"name": "tag", "at_sample": 16000, "at_ms": 1000.0, "data": {"name": "thought"}}
    ]
    assert payload["tokens"][0] == {
        "text": "hi ",
        "segment": 2,
        "tag": "thought",
        "t0_sample": 8000,
        "t1_sample": 16000,
        "t0_ms": 500.0,
        "t1_ms": 1000.0,
    }
    assert payload["tokens"][1]["t0_ms"] is None
```

Add daemon test:

```python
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
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_timeline.py tests/test_daemon.py -k "timeline or records_tokens" -v`
Expected: FAIL `ModuleNotFoundError: voice_bridge.timeline`.

- [ ] **Step 3: Implement Timeline and daemon recording**

- Create `timeline.py` with dataclass and class above (store lists; `payload` deep-copies data dicts).
- In `daemon.py`: instantiate `self.timeline = Timeline()`; record tokens in `_on_update` and `_complete_segment` after `TokenBuilder.feed` returns (before pipeline) and in live_typing false final path; add `self.timeline.event(...)` in `session_toggle`, `tag`, `marker`, `end_paragraph`, `_on_final` as specified. For idle marker/tag at sample 0. Ensure `session_start` recorded when starting a session; `session_toggle` start event also recorded (both accepted). `segment_final` recorded in `_on_final` even for empty segments; `session_stop` recorded when boundary.next_tag is None.

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_timeline.py tests/test_daemon.py -v`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/timeline.py src/voice_bridge/daemon.py tests/test_timeline.py tests/test_daemon.py
git commit -m "feat: record sample-indexed timeline events and tokens"
```

---

### Task 9: Subprocess hooks and daemon events

**Files:**
- Create: `src/voice_bridge/hooks.py`
- Modify: `src/voice_bridge/daemon.py`
- Test: `tests/test_hooks.py`
- Modify: `tests/test_daemon.py`

**Interfaces:**
- Produces in `hooks.py`:
  - `parse_actions(text: str) -> list[Action]`: parses JSON list of objects into `Action`s. Ops: `append` (`text`), `remove` (`count`), `replace` (`count`, `text`), `trigger` (`command`, `args`), `command` (`name`, `args`). Raises `ValueError` on malformed JSON, non-list, unknown op, or missing/wrong-typed required field.
  - `class HookRunner: __init__(self, hooks: Mapping[str, Sequence[str]], timeout_s: float, on_actions: Callable[[list[Action]], None], log: Callable[[str], None] | None = None); fire(self, event: str, payload: dict[str, Any]) -> None; close(self) -> None`
    - Each command string is split with `shlex.split`; first token `~` expanded with `os.path.expanduser`.
    - Fire spawns a daemon thread per configured command for that event; runs `subprocess.run(argv, input=json.dumps(payload).encode(), capture_output=True, timeout=self.timeout_s)`; non-zero return code, timeout, or `parse_actions` failure logs and applies nothing; valid actions call `on_actions(actions)`.
    - `close()` joins outstanding threads (each bounded by its subprocess timeout; wait for join with a small margin per thread).
- Changes in `daemon.py`:
  - `Daemon.__init__(..., hooks: HookRunner | None = None)`: if `hooks is None`, create `HookRunner(self.config.hooks, self.config.hook_timeout_ms / 1000, on_actions=self._on_hook_actions, log=self._log)`; store `self.hooks`; `self._closed = False`.
  - `_on_hook_actions(actions)`: under lock, if not `self._closed`: `_apply_actions(actions)`.
  - `close()`: set `_closed = True`, stop capture, close stt, `self.hooks.close()`.
  - `_fire_hook(event, at_sample, **data)`: The event was already recorded on `self.timeline` by the call site; build payload `{"event": event, "at_sample": at_sample, "at_ms": at_sample / 16.0, "state": self.state, "tag": self._tag, "data": data, "timeline": self.timeline.payload()}` and call `self.hooks.fire(event, payload)`. Call after `timeline.event(...)` for every event in Task 8. In `session_toggle` starting a session, record/fire `session_start` only after `self.state = RECORDING` and `self._segment` has been created (so an immediate hook action sees an open segment).
- Hook action application is asynchronous; applies at the time the action is handled (current `_captured_samples` for triggers).

- [ ] **Step 1: Write failing hook tests**

Create `tests/test_hooks.py`:

```python
import json
import sys
import time

import pytest
from voice_bridge.hooks import HookRunner, parse_actions
from voice_bridge.plugin_api import Action


def test_parse_actions_all_ops():
    raw = json.dumps([
        {"op": "append", "text": "x"},
        {"op": "remove", "count": 2},
        {"op": "replace", "count": 1, "text": "y"},
        {"op": "trigger", "command": "tag", "args": {"name": "thought"}},
        {"op": "command", "name": "jumplist", "args": {}},
    ])
    assert parse_actions(raw) == [
        Action(kind="append", text="x"),
        Action(kind="remove", count=2),
        Action(kind="replace", count=1, text="y"),
        Action(kind="trigger", command="tag", args={"name": "thought"}),
        Action(kind="command", command="jumplist", args={}),
    ]


@pytest.mark.parametrize("bad", ["not json", "{}", '[{"op":"append"}]', '[{"op":"nope"}]'])
def test_parse_actions_rejects_bad_output(bad):
    with pytest.raises(ValueError):
        parse_actions(bad)


def test_hook_runner_sends_payload_and_returns_actions(tmp_path):
    script = tmp_path / "hook.py"
    script.write_text(
        "import json, sys\n"
        "payload = json.load(sys.stdin)\n"
        "assert payload['event'] == 'marker'\n"
        "print(json.dumps([{'op': 'append', 'text': ' [hooked]'}]))\n",
        encoding="utf-8",
    )
    got = []
    done = __import__("threading").Event()
    def on_actions(actions):
        got.extend(actions)
        done.set()
    runner = HookRunner(
        {"marker": (f"{sys.executable} {script}",)},
        timeout_s=2,
        on_actions=on_actions,
    )
    try:
        runner.fire("marker", {"event": "marker", "at_sample": 0})
        assert done.wait(5)
        assert got == [Action(kind="append", text=" [hooked]")]
    finally:
        runner.close()


def test_hook_failures_are_logged_and_ignored(tmp_path):
    logs = []
    bad = tmp_path / "bad.py"
    bad.write_text("print('not json')\n", encoding="utf-8")
    failed = tmp_path / "fail.py"
    failed.write_text("import sys; sys.exit(3)\n", encoding="utf-8")
    slow = tmp_path / "slow.py"
    slow.write_text("import time; time.sleep(5)\n", encoding="utf-8")
    got = []
    runner = HookRunner(
        {
            "marker": (
                f"{sys.executable} {bad}",
                f"{sys.executable} {failed}",
                f"{sys.executable} {slow}",
            )
        },
        timeout_s=0.3,
        on_actions=got.extend,
        log=logs.append,
    )
    try:
        runner.fire("marker", {"event": "marker"})
        runner.close()
        assert got == []
        assert len(logs) == 3
    finally:
        pass
```

Add daemon hook tests:
```python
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
```
`make` helper gains `hooks=()`? Name conflict with config `hooks` field. `make(live_typing=True, plugins=(), **overrides)` currently `replace(config, live_typing=..., markers_path=..., **overrides)`; pass `hooks={"tag": ...}` via `make(hooks=cfg_hooks)` works through overrides directly. But need pass `hook_timeout_ms=500` maybe default 2000 fine in tests. In test config `replace` hooks. Daemon __init__ creates HookRunner from config.hooks automatically.

Also test bad hook does not break session: maybe covered by HookRunner; add daemon test script exits nonzero on marker -> marker still typed/state recording. Good to include maybe.

- [ ] **Step 2: Run tests to verify they fail**

Run: `uv run pytest tests/test_hooks.py -v`
Expected: FAIL `ModuleNotFoundError: voice_bridge.hooks`.

- [ ] **Step 3: Implement hooks and wire into daemon**

Implement `parse_actions`, `HookRunner` per Interfaces. Validate required fields: append text is str; remove/replace count is int >= 0; replace text str; trigger command str, args dict; command name str, args dict. Unknown extra fields ignored? Keep simple required keys only.
In daemon add hooks creation, `_fire_hook`, `_on_hook_actions`, close, and call `_fire_hook` after every `timeline.event` added in Task 8. Ensure `_fire_hook` is called while lock held; `HookRunner.fire` only spawns a thread, no blocking. For `session_stop` in `_on_final`, record event then fire after state transitions or before? Spec: state in payload should reflect event; for `session_stop` better after `state = IDLE`/tag prose set so payload shows idle; set event at boundary sample. Tests may not care. For `segment_final` fire before moving to next segment or after? Payload timeline includes tokens; state/tag current. Keep call right after timeline event.

- [ ] **Step 4: Run tests to verify they pass**

Run: `uv run pytest tests/test_hooks.py tests/test_daemon.py -v`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/hooks.py src/voice_bridge/daemon.py tests/test_hooks.py tests/test_daemon.py
git commit -m "feat: run subprocess hooks with timeline payload and actions"
```

---

### Task 10: Documentation and full verification

**Files:**
- Modify: `README.md`

**Interfaces:** none new; documents implemented config keys, plugin API, hooks, actions and timeline payload.

- [ ] **Step 1: Update README**

Add to the Configuration table: `plugin_dir`, `plugins`, `editor`, `hook_timeout_ms`, `hooks`. Add a "Plugins and hooks" section covering:
- Text plugin example with `register(registry)`, a `TextPlugin` implementing `feed`/`flush`, and `TextResult`/`Token`/`Action` from `voice_bridge.plugin_api`; note plugin exceptions disable that plugin and pass tokens through.
- Editor plugin protocol and built-in `helix` plugin (editor plugin owns insert preparation, typing, Backspace deletion, marker jumplist, custom `jumplist` command).
- Action vocabulary (`append`, `remove`, `replace`, `trigger`, `command`) and v1 edit barriers (closed segments, separators, closed wrappers, markers).
- Hook events list (`session_start`, `session_stop`, `segment_final`, `tag`, `marker`, `end_paragraph`, `session_toggle`), stdin JSON shape (`event`, `at_sample`, `at_ms`, `state`, `tag`, `data`, `timeline`), stdout JSON action example, timeout behaviour.
- One line noting audio plugins are deferred to v2.
- `live_typing = false` still runs text plugins at segment final.

- [ ] **Step 2: Run the full Python suite**

Run: `uv run pytest -v`
Expected: PASS.

- [ ] **Step 3: Run integration and worker build**

Run: `uv run pytest -m integration -v`
Expected: PASS where helix is on PATH (otherwise skipped).
Run: `cargo build --release --manifest-path native/stt-worker/Cargo.toml`
Expected: exits 0.

- [ ] **Step 4: Commit**

```bash
git add README.md
git commit -m "docs: document plugin API, actions and hooks"
```
