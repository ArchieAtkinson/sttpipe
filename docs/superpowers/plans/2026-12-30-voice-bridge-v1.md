# voice-bridge v1 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A local controller that toggles Prose (Handy dictation) and Command (spoken phrase → local Parakeet → strict parser → Helix key macro via `wtype`), with a Markdown pad opened in Helix.

**Architecture:** One Python package (`voice_bridge`) with pure modules for parsing and macro rendering, thin adapters for every side effect (`wtype`, Handy, audio capture, cues, `sherpa-onnx`), a daemon state machine, and a Unix-socket server + CLI. Tests use fakes for adapters; real Helix in a PTY pins the macro key sequences and their end states.

**Tech Stack:** Python 3.12+ (devshell has `python314`), `uv`, `pytest`, `pexpect`; optional runtime extra `sherpa-onnx`; `wtype`; PipeWire/PulseAudio CLI tools.

**Spec:** `docs/superpowers/specs/2026-12-30-voice-bridge-design.md`

## Global Constraints

- FOSS and fully local. No LLM anywhere. No step may rewrite dictated words.
- `wtype` only for key injection; no `dotool`, no `input` group.
- Never read Helix's buffer, cursor, selection or mode.
- English command grammar; templates case-insensitive; arguments keep the speaker's case.
- Commands are matched strictly by full template; no partial/fuzzy match, nothing typed when unmatched.
- **Every macro starts with `Key("Escape")` and ends in insert mode with no live selection**, so Prose dictation is safe immediately after any command (owner decision, 2026-12-30). Helix's default `Escape` in normal mode does not collapse a selection.
- On any component exception: cancel Handy if Prose was active, cancel the capture if one exists, clear state, play the error cue, reply `ok: false`.
- Handy raw only and already running: `handy --toggle-transcription` for press/release, `--cancel` on mode switch or error. `handy --toggle-post-process` is never called.
- No cap on command recording length in v1; captures stop with SIGINT so the WAV header is flushed; socket client timeout 15 s.
- Niri ≥ 26.12 on Wayland, Helix in Ghostty; English dictation; tests run with `uv run pytest`.
- Package `voice_bridge`, console script `voice-bridge`.

## Review Focus

1. Regex/replacement metacharacters, `/`, and `$` in arguments (`go to heading C++`, `replace a/b with $5 / 2`) must be typed literally and must not break command syntax — Task 3 escaping tests, Task 10 fixture.
2. Near-miss, filler-only or empty utterances must never inject keys — Task 2 parser tests, Task 7 daemon test.
3. A second press while talking, or a mode toggle mid-recording, must cancel cleanly and never leave Handy or a capture process running — Task 6/7/8.
4. Component failures (missing binary, ASR error, empty transcript, player failure) must cue an error, reset state, cancel Handy/capture, and leave the daemon usable — Task 6, 7, 9.
5. Commands issued from insert mode or with a live selection must still act on the right text and leave Helix ready to dictate (no selection, insert mode) — Task 10 fixtures, which type a literal character after each macro without pressing `i`.

---

### Task 1: Package scaffold, config and pad helper

**Files:**
- Create: `pyproject.toml`, `src/voice_bridge/__init__.py`, `src/voice_bridge/config.py`, `tests/conftest.py`, `tests/test_config.py`

**Interfaces:**
- Produces: `Config` frozen dataclass: `pad_path: Path`, `socket_path: Path`, `handy_bin: str`, `wtype_bin: str`, `key_delay_ms: int`, `player_cmd: tuple[str, ...]`, `capture_cmd: tuple[str, ...]`, `model_dir: Path`, `cue_dir: Path`.
- Produces: `load_config(path: Path | None = None, env: Mapping[str, str] | None = None) -> Config`; `None` path means `$XDG_CONFIG_HOME/voice-bridge/config.toml` (default `~/.config/...`); missing file → defaults; TOML keys are the field names; `~` expanded on all Path fields; unknown keys ignored; list values for `player_cmd`/`capture_cmd` become tuples.
- Produces: `ensure_pad(config: Config) -> None` — `pad_path.parent.mkdir(parents=True, exist_ok=True)` then `pad_path.touch(exist_ok=True)`; never overwrites existing content.
- Produces fixture `config` in `tests/conftest.py`: a `Config` whose paths all live under pytest's `tmp_path`.
- Defaults: `pad_path=~/notes/pad.md`; `socket_path=$XDG_RUNTIME_DIR/voice-bridge.sock` (if unset: `tempfile.gettempdir()/voice-bridge-<uid>.sock`); `handy_bin="handy"`; `wtype_bin="wtype"`; `key_delay_ms=25`; `player_cmd=("pw-play",)`; `capture_cmd=("pw-cat", "--record", "--format", "s16", "--rate", "16000", "--channels", "1")`; `model_dir=$XDG_DATA_HOME/voice-bridge/models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8` (default `~/.local/share`); `cue_dir=$XDG_CACHE_HOME/voice-bridge/cues` (default `~/.cache`).

- [ ] **Step 1: Create `pyproject.toml`**

```toml
[project]
name = "voice-bridge"
version = "0.1.0"
description = "Voice mode controller for Helix"
requires-python = ">=3.12"
dependencies = []

[project.optional-dependencies]
asr = ["sherpa-onnx>=1.12"]

[project.scripts]
voice-bridge = "voice_bridge.cli:main"

[dependency-groups]
dev = ["pytest>=8", "pexpect>=4.9"]

[build-system]
requires = ["hatchling"]
build-backend = "hatchling.build"

[tool.hatch.build.targets.wheel]
packages = ["src/voice_bridge"]

[tool.pytest.ini_options]
testpaths = ["tests"]
markers = ["integration: drives real helix in a PTY"]
```

- [ ] **Step 2: Write failing tests (`tests/conftest.py`, `tests/test_config.py`)**

```python
# tests/conftest.py
import pytest
from voice_bridge.config import Config, load_config


@pytest.fixture
def config(tmp_path, monkeypatch) -> Config:
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path / "run"))
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "data"))
    monkeypatch.setenv("XDG_CACHE_HOME", str(tmp_path / "cache"))
    monkeypatch.setenv("HOME", str(tmp_path / "home"))
    return load_config(tmp_path / "missing.toml")
```

```python
# tests/test_config.py
import os
from voice_bridge.config import ensure_pad, load_config


def test_defaults_without_config_file(config, tmp_path):
    assert config.pad_path == tmp_path / "home" / "notes" / "pad.md"
    assert config.socket_path == tmp_path / "run" / "voice-bridge.sock"
    assert config.handy_bin == "handy"
    assert config.wtype_bin == "wtype"
    assert config.key_delay_ms == 25
    assert config.player_cmd == ("pw-play",)
    assert config.capture_cmd == ("pw-cat", "--record", "--format", "s16", "--rate", "16000", "--channels", "1")
    assert config.model_dir == tmp_path / "data" / "voice-bridge" / "models" / "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8"
    assert config.cue_dir == tmp_path / "cache" / "voice-bridge" / "cues"


def test_toml_overrides_and_tilde(config, tmp_path):
    cfg_file = tmp_path / "config.toml"
    cfg_file.write_text('pad_path = "~/pad.md"\nkey_delay_ms = 50\nplayer_cmd = ["paplay"]\nignored = 1\n', encoding="utf-8")
    cfg = load_config(cfg_file)
    assert cfg.pad_path == tmp_path / "home" / "pad.md"
    assert cfg.key_delay_ms == 50
    assert cfg.player_cmd == ("paplay",)
    assert cfg.handy_bin == "handy"


def test_socket_fallback_without_xdg_runtime_dir(tmp_path, monkeypatch):
    monkeypatch.delenv("XDG_RUNTIME_DIR", raising=False)
    monkeypatch.setenv("HOME", str(tmp_path))
    cfg = load_config(tmp_path / "missing.toml")
    assert cfg.socket_path.name == f"voice-bridge-{os.getuid()}.sock"


def test_ensure_pad_creates_and_keeps_content(config):
    ensure_pad(config)
    assert config.pad_path.is_file()
    config.pad_path.write_text("keep", encoding="utf-8")
    ensure_pad(config)
    assert config.pad_path.read_text(encoding="utf-8") == "keep"
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `uv sync && uv run pytest tests/test_config.py -q`
Expected: collection error, `ModuleNotFoundError: No module named 'voice_bridge'`.

- [ ] **Step 4: Implement `src/voice_bridge/__init__.py` (empty) and `src/voice_bridge/config.py`**

Per Interfaces. Use `tomllib`; compute defaults from `env or os.environ`; `Path(value).expanduser()` for Path fields; `ensure_pad` as described.

- [ ] **Step 5: Run tests to verify they pass**

Run: `uv run pytest tests/test_config.py -q`
Expected: 4 passed.

- [ ] **Step 6: Commit**

```bash
git add pyproject.toml src/voice_bridge/__init__.py src/voice_bridge/config.py tests/conftest.py tests/test_config.py
git commit -m "feat: scaffold voice-bridge package and config"
```

---

### Task 2: Command parser

**Files:**
- Create: `src/voice_bridge/parser.py`, `tests/test_parser.py`

**Interfaces:**
- Produces: `Action` frozen dataclass: `name: str`, `args: dict[str, str] = field(default_factory=dict)`.
- Produces: `normalize_utterance(text: str) -> str`, `parse_command(text: str) -> Action | None`.
- Actions: `delete_paragraph()`; `move_selection(where="top"|"bottom")`; `goto_heading(target)`; `insert_at_heading(target)`; `goto_top()`; `goto_bottom()`; `replace(old, new)`; `new_paragraph()`; `undo()`; `redo()`; `save()`; `open_pad()`.
- Normalisation: replace `’` with `'`, collapse whitespace, strip; strip repeated leading fillers (`um+`, `uh+`, `erm+`, `okay`, `ok`, `so`, `hey`, each optionally followed by a comma) case-insensitively; strip trailing `.?!` and whitespace. Case is otherwise preserved.
- Templates (full match, `re.IGNORECASE`), first match wins:
  - `(?:delete|remove|kill)\s+(?:(?:the|this|that)\s+)?paragraph` → `delete_paragraph`
  - `(?:move|take|put)\s+(?:(?:this|that|the)\s+)?selection\s+(?:to\s+)?(?:the\s+)?(top|bottom)(?:\s+of\s+(?:the\s+)?(?:file|page|document))?` → `move_selection` (`where` lowercased)
  - `(?:go|jump|move)\s+to\s+(?:the\s+)?(?:heading|section)\s+(.+)` → `goto_heading` (`target` stripped)
  - `(?:insert|type|write|add)\s+(?:at|under|after)\s+(?:the\s+)?(?:heading|section)\s+(.+)` → `insert_at_heading` (`target` stripped)
  - `go\s+to\s+(?:the\s+)?(?:top|start)\s+of\s+(?:the\s+)?(?:file|page|document)` → `goto_top`
  - `go\s+to\s+(?:the\s+)?(?:bottom|end)\s+of\s+(?:the\s+)?(?:file|page|document)` → `goto_bottom`
  - `replace\s+(.+?)\s+with\s+(.+)` → `replace` (`old`, `new` stripped, case preserved; splits at the first ` with `)
  - `new\s+paragraph` → `new_paragraph`
  - `undo(?:\s+that)?` → `undo`
  - `redo(?:\s+that)?` → `redo`
  - `save(?:\s+(?:the\s+)?file)?` → `save`
  - `(?:open|show)\s+(?:the\s+)?pad` → `open_pad`

- [ ] **Step 1: Write failing tests (`tests/test_parser.py`)**

```python
import pytest
from voice_bridge.parser import Action, parse_command


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("delete paragraph", Action("delete_paragraph")),
        ("Delete the paragraph.", Action("delete_paragraph")),
        ("um, delete this paragraph", Action("delete_paragraph")),
        ("move this selection to the top of the page", Action("move_selection", {"where": "top"})),
        ("move selection to bottom", Action("move_selection", {"where": "bottom"})),
        ("go to heading Morning Pages", Action("goto_heading", {"target": "Morning Pages"})),
        ("jump to section 2", Action("goto_heading", {"target": "2"})),
        ("insert at heading Morning Pages", Action("insert_at_heading", {"target": "Morning Pages"})),
        ("go to top of file", Action("goto_top")),
        ("go to the end of the document", Action("goto_bottom")),
        ("replace Tuesday with Friday", Action("replace", {"old": "Tuesday", "new": "Friday"})),
        ("replace the cat with the dog with spots", Action("replace", {"old": "the cat", "new": "the dog with spots"})),
        ("new paragraph", Action("new_paragraph")),
        ("undo that", Action("undo")),
        ("redo", Action("redo")),
        ("save file", Action("save")),
        ("open the pad", Action("open_pad")),
    ],
)
def test_parse_known_commands(text, expected):
    assert parse_command(text) == expected


@pytest.mark.parametrize(
    "text",
    ["", "   ", "um,", "delete the paragraph please", "the quick brown fox jumps", "go to heading", "replace with Friday", "replace Tuesday with"],
)
def test_non_commands_return_none(text):
    assert parse_command(text) is None


def test_trailing_whitespace_and_repeated_fillers():
    assert parse_command("  So, uh,   delete paragraph?  ") == Action("delete_paragraph")
```

- [ ] **Step 2: Run to verify it fails**

Run: `uv run pytest tests/test_parser.py -q`
Expected: collection error, module not found.

- [ ] **Step 3: Implement `src/voice_bridge/parser.py`**

Templates as a list of `(compiled_regex, builder)` pairs in the order given, applied with `.fullmatch(normalized)`; builder returns `None` when a required arg is empty.

- [ ] **Step 4: Run to verify it passes**

Run: `uv run pytest tests/test_parser.py -q`
Expected: all passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/parser.py tests/test_parser.py
git commit -m "feat: add strict deterministic command parser"
```

---

### Task 3: Helix macros and escaping

**Files:**
- Create: `src/voice_bridge/macros.py`, `tests/test_macros.py`

**Interfaces:**
- Produces: `Key(name: str, mods: tuple[str, ...] = ())` and `Text(text: str)` frozen dataclasses; `Step = Key | Text`.
- Produces: `escape_regex(value: str) -> str` — prefixes `\` before each character in `\.+*?()|[]{}^$/`, leaves everything else (including spaces) unchanged. (`/` is escaped because it delimits `:s`.)
- Produces: `escape_replacement(value: str) -> str` — in order: `\` → `\\`, `/` → `\/`, `$` → `$$`.
- Produces: `render_action(action: Action, config: Config) -> list[Step]`; raises `ValueError(f"unknown action: {action.name}")` for unknown names and `ValueError` for missing/unknown args.
- Initial macro sequences (all end in insert mode; the Task 10 Helix fixtures are the source of truth — update both when tuning):
  - `delete_paragraph`: `[Key("Escape"), Text("mip"), Text("d"), Text("i")]` — insert at deletion point.
  - `move_selection top`: `[Key("Escape"), Text("d"), Text("gg"), Text("P"), Text("o")]`; `bottom`: `[Key("Escape"), Text("d"), Text("ge"), Text("p"), Text("o")]` — insert on a new line after the moved block.
  - `goto_heading`: `[Key("Escape"), Text(f"/(?i){escape_regex(target)}"), Key("Return"), Text("gl"), Text("a")]` — insert at end of heading line.
  - `insert_at_heading`: `[Key("Escape"), Text(f"/(?i){escape_regex(target)}"), Key("Return"), Text("o")]` — insert on a new line under the heading.
  - `goto_top`: `[Key("Escape"), Text("gg"), Text("i")]`; `goto_bottom`: `[Key("Escape"), Text("ge"), Text("gl"), Text("a")]` — insert at start/end of file.
  - `replace`: `[Key("Escape"), Key("s", ("ctrl",)), Text("%"), Text(f":s/{escape_regex(old)}/{escape_replacement(new)}/g"), Key("Return"), Key("o", ("ctrl",)), Text("i")]` — save cursor, replace all, jump back, insert. (If `Ctrl-o` does not restore the position cleanly, tune in Task 10; the fixture, not this sequence, is correct.)
  - `new_paragraph`: `[Key("Escape"), Text("o"), Key("Return")]` — insert on the new line.
  - `undo`: `[Key("Escape"), Text("u"), Text("i")]`; `redo`: `[Key("Escape"), Text("U"), Text("i")]`.
  - `save`: `[Key("Escape"), Text(":w"), Key("Return"), Text("i")]`.
  - `open_pad`: `[Key("Escape"), Text(f":open {path}"), Key("Return"), Text("ge"), Text("gl"), Text("a")]` — `path` is `str(config.pad_path.expanduser())`, wrapped in double quotes if it contains whitespace or quotes; insert at end of pad.

- [ ] **Step 1: Write failing tests (`tests/test_macros.py`)**

```python
import pytest
from voice_bridge.macros import Key, Text, render_action
from voice_bridge.parser import Action


def test_delete_paragraph(config):
    assert render_action(Action("delete_paragraph"), config) == [Key("Escape"), Text("mip"), Text("d"), Text("i")]


def test_move_selection(config):
    assert render_action(Action("move_selection", {"where": "top"}), config) == [Key("Escape"), Text("d"), Text("gg"), Text("P"), Text("o")]
    assert render_action(Action("move_selection", {"where": "bottom"}), config) == [Key("Escape"), Text("d"), Text("ge"), Text("p"), Text("o")]


def test_goto_heading_escapes_regex(config):
    assert render_action(Action("goto_heading", {"target": "C++ (beta)/2"}), config) == [
        Key("Escape"), Text(r"/(?i)C\+\+ \(beta\)\/2"), Key("Return"), Text("gl"), Text("a"),
    ]


def test_replace_escapes_delimiter_and_replacement(config):
    assert render_action(Action("replace", {"old": "a/b.c", "new": "$5 / 2"}), config) == [
        Key("Escape"), Key("s", ("ctrl",)), Text("%"), Text(r":s/a\/b\.c/$$5 \/ 2/g"), Key("Return"), Key("o", ("ctrl",)), Text("i"),
    ]


def test_insert_at_heading_opens_line(config):
    assert render_action(Action("insert_at_heading", {"target": "Morning"}), config) == [
        Key("Escape"), Text("/(?i)Morning"), Key("Return"), Text("o"),
    ]


def test_open_pad_uses_config_path(config):
    steps = render_action(Action("open_pad"), config)
    assert steps[1] == Text(f":open {config.pad_path}")
    assert steps[-1] == Text("a")


def test_simple_macros(config):
    assert render_action(Action("goto_top"), config) == [Key("Escape"), Text("gg"), Text("i")]
    assert render_action(Action("goto_bottom"), config) == [Key("Escape"), Text("ge"), Text("gl"), Text("a")]
    assert render_action(Action("save"), config) == [Key("Escape"), Text(":w"), Key("Return"), Text("i")]
    assert render_action(Action("new_paragraph"), config) == [Key("Escape"), Text("o"), Key("Return")]
    assert render_action(Action("undo"), config) == [Key("Escape"), Text("u"), Text("i")]
    assert render_action(Action("redo"), config) == [Key("Escape"), Text("U"), Text("i")]


def test_unknown_action_raises(config):
    with pytest.raises(ValueError, match="unknown action: nope"):
        render_action(Action("nope"), config)
```

- [ ] **Step 2: Run to verify it fails**

Run: `uv run pytest tests/test_macros.py -q`
Expected: collection error, module not found.

- [ ] **Step 3: Implement `src/voice_bridge/macros.py`**

Per Interfaces. Validate `where` is `top` or `bottom`; missing/empty args raise `ValueError`.

- [ ] **Step 4: Run to verify it passes**

Run: `uv run pytest tests/test_macros.py -q`
Expected: all passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/macros.py tests/test_macros.py
git commit -m "feat: render commands as Helix macros ending in insert mode"
```

---

### Task 4: wtype injector

**Files:**
- Create: `src/voice_bridge/wtype.py`, `tests/test_wtype.py`

**Interfaces:**
- Produces: `Injector` Protocol with `send(self, steps: Sequence[Step]) -> None`.
- Produces: `WtypeInjector(binary: str = "wtype", delay_s: float = 0.025, run=subprocess.run, sleep=time.sleep)`.
- `send` maps:
  - `Key(name, mods=())` → `[binary, *("-M", m for m in mods), "-k", name, *("-m", m for m in mods)]`
  - non-empty `Text(text)` → `[binary, "--", text]`
  - empty `Text` skipped.
  Calls `run(argv, check=True)` then `sleep(delay_s)` per invocation; lets exceptions propagate.

- [ ] **Step 1: Write failing tests (`tests/test_wtype.py`)**

```python
import subprocess
import pytest
from voice_bridge.macros import Key, Text
from voice_bridge.wtype import WtypeInjector


def test_sends_keys_and_text_in_order():
    calls, sleeps = [], []
    inj = WtypeInjector(binary="wtype", delay_s=0.02, run=lambda argv, check: calls.append(argv), sleep=sleeps.append)
    inj.send([Key("Escape"), Text("mip"), Key("s", ("ctrl",)), Text("d")])
    assert calls == [
        ["wtype", "-k", "Escape"],
        ["wtype", "--", "mip"],
        ["wtype", "-M", "ctrl", "-k", "s", "-m", "ctrl"],
        ["wtype", "--", "d"],
    ]
    assert sleeps == [0.02, 0.02, 0.02, 0.02]


def test_empty_text_is_skipped():
    calls, sleeps = [], []
    inj = WtypeInjector(run=lambda argv, check: calls.append(argv), sleep=sleeps.append)
    inj.send([Text(""), Text("x")])
    assert calls == [["wtype", "--", "x"]]
    assert sleeps == [0.025]


def test_failure_propagates():
    def boom(argv, check):
        raise subprocess.CalledProcessError(1, argv)

    with pytest.raises(subprocess.CalledProcessError):
        WtypeInjector(run=boom, sleep=lambda s: None).send([Key("Escape")])
```

- [ ] **Step 2: Run to verify it fails**

Run: `uv run pytest tests/test_wtype.py -q`
Expected: collection error.

- [ ] **Step 3: Implement `src/voice_bridge/wtype.py`**

- [ ] **Step 4: Run to verify it passes**

Run: `uv run pytest tests/test_wtype.py -q`
Expected: 3 passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/wtype.py tests/test_wtype.py
git commit -m "feat: inject Helix key steps through wtype"
```

---

### Task 5: Handy client

**Files:**
- Create: `src/voice_bridge/handy.py`, `tests/test_handy.py`

**Interfaces:**
- Produces: `HandyClient(binary: str = "handy", run=subprocess.run)` with `start()`, `stop()`, `cancel()`.
- `start()` and `stop()` both run `[binary, "--toggle-transcription"]`; `cancel()` runs `[binary, "--cancel"]`; each with `check=True`.

- [ ] **Step 1: Write failing tests (`tests/test_handy.py`)**

```python
from voice_bridge.handy import HandyClient


def test_toggle_and_cancel():
    calls = []
    handy = HandyClient(binary="handy", run=lambda argv, check: calls.append(argv))
    handy.start()
    handy.stop()
    handy.cancel()
    assert calls == [["handy", "--toggle-transcription"], ["handy", "--toggle-transcription"], ["handy", "--cancel"]]
```

- [ ] **Step 2: Run to verify it fails**

Run: `uv run pytest tests/test_handy.py -q`
Expected: collection error.

- [ ] **Step 3: Implement `src/voice_bridge/handy.py`**

- [ ] **Step 4: Run to verify it passes**

Run: `uv run pytest tests/test_handy.py -q`
Expected: 1 passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/handy.py tests/test_handy.py
git commit -m "feat: add Handy toggle/cancel client"
```

---

### Task 6: Cue tones and player

**Files:**
- Create: `src/voice_bridge/cues.py`, `tests/test_cues.py`

**Interfaces:**
- Produces: `TONE_SPECS: dict[str, tuple[int, int]] = {"prose": (660, 90), "command": (440, 140), "error": (220, 220)}` (Hz, ms).
- Produces: `write_tone(path: Path, freq_hz: int, duration_ms: int, sample_rate: int = 44100) -> None` — mono 16-bit PCM sine at amplitude 0.2 full scale, `sample_rate * duration_ms // 1000` frames; creates parent dirs.
- Produces: `CuePlayer(player_cmd: Sequence[str], cue_dir: Path, run=subprocess.run)` with `play(cue: str) -> None`: unknown cue raises `ValueError`; writes `cue_dir / f"{cue}.wav"` if absent; runs `[*player_cmd, str(path)]` with `check=False`; swallows `OSError` and `subprocess.SubprocessError` (playback failure never raises).

- [ ] **Step 1: Write failing tests (`tests/test_cues.py`)**

```python
import array
import subprocess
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
    player.play("prose")
    assert calls == [["pw-play", str(tmp_path / "prose.wav")]]
    assert (tmp_path / "prose.wav").exists()
    assert set(TONE_SPECS) == {"prose", "command", "error"}


def test_unknown_cue_raises_and_player_failure_is_swallowed(tmp_path):
    def boom(argv, check):
        raise FileNotFoundError()

    player = CuePlayer(["pw-play"], tmp_path, run=boom)
    with pytest.raises(ValueError):
        player.play("nope")
    player.play("error")
```

- [ ] **Step 2: Run to verify it fails**

Run: `uv run pytest tests/test_cues.py -q`
Expected: collection error.

- [ ] **Step 3: Implement `src/voice_bridge/cues.py`**

Use `math.sin`, `array("h")` and `wave` from the stdlib.

- [ ] **Step 4: Run to verify it passes**

Run: `uv run pytest tests/test_cues.py -q`
Expected: 3 passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/cues.py tests/test_cues.py
git commit -m "feat: add tone cues and player"
```

---

### Task 7: Daemon state machine

**Files:**
- Create: `src/voice_bridge/daemon.py`, `tests/test_daemon.py`

**Interfaces:**
- Produces: `Mode(StrEnum)`: `PROSE = "prose"`, `COMMAND = "command"`.
- Produces: `Daemon(config: Config, handy, injector, capture_factory: Callable[[], Capture], transcriber, cues)` where `handy` has `start/stop/cancel`; `injector` has `send(steps)`; capture has `start() -> None`, `stop() -> Path`, `cancel() -> None`; `transcriber` has `transcribe(wav_path: Path) -> str`; `cues` has `play(name: str)`.
- Produces: `mode: Mode` (initially `PROSE`), `status()`, `mode_toggle()`, `talk_press()`, `talk_release()` — each returns `{"ok": True, "mode": "<mode>"}`, or on a component exception `{"ok": False, "mode": "<mode>", "error": "<message>"}`.
- Semantics: exactly the state table in the spec. On exception in any public method: if active was prose call `handy.cancel()`; if a capture exists call `capture.cancel()`; set active and capture to `None`; `cues.play("error")`; return `ok: False`. Unmatched Command transcript: `cues.play("error")`, inject nothing, return `ok: True`. `mode_toggle` plays the new mode cue; no startup cue. Successful Command: no extra cue. Clear active/capture before transcribing.

- [ ] **Step 1: Write failing tests (`tests/test_daemon.py`)**

```python
from pathlib import Path
import pytest
from voice_bridge.daemon import Daemon, Mode
from voice_bridge.macros import render_action
from voice_bridge.parser import Action


class FakeHandy:
    def __init__(self): self.calls = []; self.fail_on = None
    def _do(self, name):
        self.calls.append(name)
        if self.fail_on == name: raise RuntimeError(f"handy {name} failed")
    def start(self): self._do("start")
    def stop(self): self._do("stop")
    def cancel(self): self._do("cancel")


class FakeInjector:
    def __init__(self): self.sent = []
    def send(self, steps): self.sent.append(list(steps))


class FakeCapture:
    def __init__(self): self.calls = []; self.path = Path("/tmp/voice-bridge-test.wav")
    def start(self): self.calls.append("start")
    def stop(self): self.calls.append("stop"); return self.path
    def cancel(self): self.calls.append("cancel")


class FakeTranscriber:
    def __init__(self, text="delete paragraph"): self.text = text; self.paths = []
    def transcribe(self, wav_path): self.paths.append(wav_path); return self.text


class FakeCues:
    def __init__(self): self.played = []
    def play(self, cue): self.played.append(cue)


@pytest.fixture
def make(config):
    def _make(text="delete paragraph"):
        parts = {"handy": FakeHandy(), "injector": FakeInjector(), "capture": FakeCapture(),
                 "transcriber": FakeTranscriber(text), "cues": FakeCues()}
        daemon = Daemon(config, parts["handy"], parts["injector"], lambda: parts["capture"], parts["transcriber"], parts["cues"])
        return daemon, parts
    return _make
```

Tests (all reply dictionaries asserted in full where shown):

```python
def test_initial_status(make):
    daemon, _ = make()
    assert daemon.status() == {"ok": True, "mode": "prose"}


def test_toggle_flips_and_cues(make):
    daemon, p = make()
    assert daemon.mode_toggle() == {"ok": True, "mode": "command"}
    assert daemon.mode_toggle() == {"ok": True, "mode": "prose"}
    assert p["cues"].played == ["command", "prose"]


def test_prose_talk_roundtrip(make):
    daemon, p = make()
    daemon.talk_press(); daemon.talk_release()
    assert p["handy"].calls == ["start", "stop"]


def test_command_roundtrip_injects_macro(make, config):
    daemon, p = make("delete paragraph")
    daemon.mode_toggle(); daemon.talk_press()
    assert daemon.talk_release() == {"ok": True, "mode": "command"}
    assert p["capture"].calls == ["start", "stop"]
    assert p["transcriber"].paths == [Path("/tmp/voice-bridge-test.wav")]
    assert p["injector"].sent == [render_action(Action("delete_paragraph"), config)]
    assert p["cues"].played == ["command"]


def test_unknown_command_plays_error_and_injects_nothing(make):
    daemon, p = make("the quick brown fox")
    daemon.mode_toggle(); daemon.talk_press()
    assert daemon.talk_release() == {"ok": True, "mode": "command"}
    assert p["injector"].sent == []
    assert p["cues"].played == ["command", "error"]


def test_double_press_and_stray_release(make):
    daemon, p = make()
    daemon.talk_release()
    daemon.talk_press(); daemon.talk_press(); daemon.talk_release(); daemon.talk_release()
    assert p["handy"].calls == ["start", "stop"]


def test_toggle_cancels_prose_recording(make):
    daemon, p = make()
    daemon.talk_press()
    assert daemon.mode_toggle() == {"ok": True, "mode": "command"}
    daemon.talk_release()
    assert p["handy"].calls == ["start", "cancel"]


def test_toggle_cancels_command_recording(make):
    daemon, p = make("delete paragraph")
    daemon.mode_toggle(); daemon.talk_press()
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
    daemon.talk_press(); daemon.talk_release()
    assert p["handy"].calls == ["start", "stop", "cancel", "start", "stop"]


def test_transcriber_failure_errors_and_recovers(make, config):
    daemon, p = make()
    def boom(_): raise RuntimeError("asr exploded")
    p["transcriber"].transcribe = boom
    daemon.mode_toggle(); daemon.talk_press()
    assert daemon.talk_release() == {"ok": False, "mode": "command", "error": "asr exploded"}
    assert p["cues"].played == ["command", "error"]
    p["transcriber"].transcribe = lambda _: "delete paragraph"
    daemon.talk_press(); daemon.talk_release()
    assert p["injector"].sent == [render_action(Action("delete_paragraph"), config)]


def test_injector_failure_errors_and_recovers(make, config):
    daemon, p = make()
    def boom(steps): raise RuntimeError("wtype missing")
    p["injector"].send = boom
    daemon.mode_toggle(); daemon.talk_press()
    assert daemon.talk_release() == {"ok": False, "mode": "command", "error": "wtype missing"}
    assert p["cues"].played == ["command", "error"]
    p["injector"].send = lambda steps: p["injector"].sent.append(list(steps))
    daemon.talk_press(); daemon.talk_release()
    assert p["injector"].sent == [render_action(Action("delete_paragraph"), config)]
```

- [ ] **Step 2: Run to verify they fail**

Run: `uv run pytest tests/test_daemon.py -q`
Expected: collection error.

- [ ] **Step 3: Implement `src/voice_bridge/daemon.py`**

Track `self.mode`, `self._active` (`"prose" | "command" | None`), `self._capture`. Centralise the try/except per public method; the error path cancels capture (if any), calls `handy.cancel()` if the active talk was prose, clears state, cues `"error"`, and returns the error reply. In `talk_release`, clear active/capture before transcribing.

- [ ] **Step 4: Run to verify they pass**

Run: `uv run pytest tests/test_daemon.py -q`
Expected: 11 passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/daemon.py tests/test_daemon.py
git commit -m "feat: add Prose/Command daemon state machine"
```

---

### Task 8: Audio capture and sherpa-onnx transcriber

**Files:**
- Create: `src/voice_bridge/audio.py`, `src/voice_bridge/asr.py`, `tests/test_audio.py`, `tests/test_asr.py`

**Interfaces:**
- `audio.py`: `Capture` Protocol (`start() -> None`, `stop() -> Path`, `cancel() -> None`) and `PwCatCapture(cmd: Sequence[str], path: Path, popen=subprocess.Popen)`.
  - `start`: `self._proc = popen([*cmd, str(path)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)`.
  - `stop`: `proc.send_signal(signal.SIGINT)` (flushes the WAV header), `proc.wait(timeout=5)`, return `path`; on `subprocess.TimeoutExpired`: `proc.kill()`, `proc.wait()`, return `path`; clear `self._proc`.
  - `cancel`: if a process exists send SIGINT and `wait(timeout=5)` (kill + wait on timeout); always `path.unlink(missing_ok=True)`; clear `self._proc`; idempotent when idle.
- `asr.py`: `Transcriber` Protocol (`transcribe(wav_path: Path) -> str`) and `SherpaTranscriber(model_dir: Path)`.
  - Constructor does no I/O and does not import `sherpa_onnx`.
  - `transcribe`: required files are `encoder.int8.onnx`, `decoder.int8.onnx`, `joiner.int8.onnx`, `tokens.txt` under `model_dir`; if any is missing raise `FileNotFoundError(model_dir)`. On first use import `sherpa_onnx` and build an offline transducer recogniser for `sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8` per the sherpa-onnx docs (`num_threads=2`, `sample_rate=16000`, `feature_dim=80`, `decoding_method="greedy_search"`), read the WAV with `sherpa_onnx.read_wave`, decode one stream, return `stream.result.text.strip()`. Empty text returns `""`.

- [ ] **Step 1: Write failing tests (`tests/test_audio.py`, `tests/test_asr.py`)**

```python
# tests/test_audio.py
import signal
import subprocess
import pytest
from voice_bridge.audio import PwCatCapture


class FakeProc:
    def __init__(self, hang=False): self.signals = []; self.killed = False; self.hang = hang; self.waits = []
    def send_signal(self, sig): self.signals.append(sig)
    def wait(self, timeout=None):
        self.waits.append(timeout)
        if self.hang and len([w for w in self.waits if w is not None]) == 1:
            raise subprocess.TimeoutExpired("pw-cat", timeout)
        return 0
    def kill(self): self.killed = True


def test_start_stop_roundtrip(tmp_path):
    calls = []
    proc = FakeProc()
    cap = PwCatCapture(["pw-cat", "--record"], tmp_path / "cmd.wav", popen=lambda argv, **kw: calls.append(argv) or proc)
    cap.start()
    assert cap.stop() == tmp_path / "cmd.wav"
    assert calls == [["pw-cat", "--record", str(tmp_path / "cmd.wav")]]
    assert proc.signals == [signal.SIGINT]


def test_stop_kills_on_timeout(tmp_path):
    proc = FakeProc(hang=True)
    cap = PwCatCapture(["pw-cat"], tmp_path / "cmd.wav", popen=lambda argv, **kw: proc)
    cap.start()
    cap.stop()
    assert proc.killed is True


def test_cancel_kills_and_unlinks(tmp_path):
    path = tmp_path / "cmd.wav"; path.write_bytes(b"x")
    proc = FakeProc(hang=True)
    cap = PwCatCapture(["pw-cat"], path, popen=lambda argv, **kw: proc)
    cap.start(); cap.cancel()
    assert proc.killed is True and not path.exists()
    cap.cancel()  # idempotent when idle
```

```python
# tests/test_asr.py
import pytest
from voice_bridge.asr import SherpaTranscriber


def test_constructor_is_lazy(tmp_path):
    SherpaTranscriber(tmp_path / "missing-model")


def test_transcribe_without_model_raises_file_not_found(tmp_path):
    with pytest.raises(FileNotFoundError):
        SherpaTranscriber(tmp_path / "missing-model").transcribe(tmp_path / "x.wav")
```

- [ ] **Step 2: Run to verify they fail**

Run: `uv run pytest tests/test_audio.py tests/test_asr.py -q`
Expected: collection errors.

- [ ] **Step 3: Implement `src/voice_bridge/audio.py` and `src/voice_bridge/asr.py`**

Import `sherpa_onnx` inside the loader method only, so the base install (without the `asr` extra) passes the tests.

- [ ] **Step 4: Run to verify they pass**

Run: `uv run pytest tests/test_audio.py tests/test_asr.py -q`
Expected: 5 passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/audio.py src/voice_bridge/asr.py tests/test_audio.py tests/test_asr.py
git commit -m "feat: add audio capture and local Parakeet transcriber"
```

---

### Task 9: Unix-socket server and CLI

**Files:**
- Create: `src/voice_bridge/server.py`, `src/voice_bridge/cli.py`, `src/voice_bridge/__main__.py`, `tests/test_server.py`, `tests/test_cli.py`

**Interfaces:**
- `server.py`:
  - `COMMANDS = {"mode-toggle": "mode_toggle", "talk-press": "talk_press", "talk-release": "talk_release", "status": "status"}`
  - `dispatch(daemon, request: dict) -> dict`: look up `request["cmd"]`; missing/non-string/unknown → `{"ok": False, "error": f"unknown command: {cmd}"}`; otherwise call the daemon method and return its dict.
  - `Server(socket_path: Path, daemon)`: unlinks a stale path, binds a Unix stream server on `socket_path`, serves one JSON request line per connection and replies one JSON line; `serve_forever()`, `shutdown()`, `server_close()`.
  - `send_command(socket_path: Path, command: str, timeout: float = 15.0) -> dict`: connect, send `{"cmd": command}\n`, read one line, `json.loads`. Connection errors propagate (`OSError`).
- `cli.py`: `main(argv: Sequence[str] | None = None) -> int`.
  - Usage: `voice-bridge [--config PATH] {serve,mode-toggle,talk-press,talk-release,status}`.
  - Non-`serve`: `send_command(config.socket_path, command)`; print the returned `mode` to stdout; on `OSError` print `voice-bridge: <error>` to stderr and return 1; on reply `ok` false print `error` to stderr and return 1; else 0.
  - `serve`: `ensure_pad(config)`, then build `HandyClient(config.handy_bin)`, `WtypeInjector(config.wtype_bin, config.key_delay_ms / 1000)`, `CuePlayer(config.player_cmd, config.cue_dir)`, capture factory `lambda: PwCatCapture(config.capture_cmd, Path(tempfile.gettempdir()) / f"voice-bridge-{os.getpid()}-{uuid4().hex}.wav")`, `SherpaTranscriber(config.model_dir)`; run `Server(...).serve_forever()`; `KeyboardInterrupt` → return 0; unlink the socket on exit.
- `__main__.py`: `raise SystemExit(main())`.

- [ ] **Step 1: Write failing tests (`tests/test_server.py`, `tests/test_cli.py`)**

```python
# tests/test_server.py
import threading
import pytest
from voice_bridge.server import Server, send_command


class FakeDaemon:
    def __init__(self): self.mode = "prose"; self.calls = []
    def status(self): return {"ok": True, "mode": self.mode}
    def mode_toggle(self): self.calls.append("toggle"); self.mode = "command" if self.mode == "prose" else "prose"; return self.status()
    def talk_press(self): self.calls.append("press"); return self.status()
    def talk_release(self): self.calls.append("release"); return self.status()


@pytest.fixture
def running(tmp_path):
    sock = tmp_path / "vb.sock"
    daemon = FakeDaemon()
    server = Server(sock, daemon)
    t = threading.Thread(target=server.serve_forever, daemon=True); t.start()
    yield sock, daemon
    server.shutdown(); server.server_close(); t.join(timeout=2)


def test_roundtrip(running):
    sock, daemon = running
    assert send_command(sock, "mode-toggle") == {"ok": True, "mode": "command"}
    assert send_command(sock, "talk-press") == {"ok": True, "mode": "command"}
    assert daemon.calls == ["toggle", "press"]


def test_unknown_command(running):
    sock, _ = running
    assert send_command(sock, "bogus") == {"ok": False, "error": "unknown command: bogus"}


def test_stale_socket_file_is_replaced(tmp_path):
    sock = tmp_path / "vb.sock"; sock.write_text("stale")
    server = Server(sock, FakeDaemon())
    t = threading.Thread(target=server.serve_forever, daemon=True); t.start()
    try:
        assert send_command(sock, "status") == {"ok": True, "mode": "prose"}
    finally:
        server.shutdown(); server.server_close(); t.join(timeout=2)
```

```python
# tests/test_cli.py
import threading
import pytest
from voice_bridge.cli import main
from voice_bridge.server import Server
from test_server import FakeDaemon


@pytest.fixture
def cli_env(tmp_path):
    sock = tmp_path / "vb.sock"
    cfg = tmp_path / "config.toml"
    cfg.write_text(f'socket_path = "{sock}"\n', encoding="utf-8")
    server = Server(sock, FakeDaemon())
    t = threading.Thread(target=server.serve_forever, daemon=True); t.start()
    yield ["--config", str(cfg)]
    server.shutdown(); server.server_close(); t.join(timeout=2)


def test_status_prints_mode(cli_env, capsys):
    assert main([*cli_env, "status"]) == 0
    assert capsys.readouterr().out.strip() == "prose"


def test_mode_toggle_roundtrip(cli_env, capsys):
    assert main([*cli_env, "mode-toggle"]) == 0
    assert main([*cli_env, "status"]) == 0
    assert capsys.readouterr().out.strip().splitlines()[-1] == "command"


def test_connection_error_returns_one(tmp_path, capsys):
    cfg = tmp_path / "config.toml"
    cfg.write_text(f'socket_path = "{tmp_path / "nope.sock"}"\n', encoding="utf-8")
    assert main(["--config", str(cfg), "status"]) == 1
    assert "voice-bridge:" in capsys.readouterr().err
```

- [ ] **Step 2: Run to verify they fail**

Run: `uv run pytest tests/test_server.py tests/test_cli.py -q`
Expected: collection errors.

- [ ] **Step 3: Implement `src/voice_bridge/server.py`, `src/voice_bridge/cli.py`, `src/voice_bridge/__main__.py`**

Use `socketserver.ThreadingUnixStreamServer` with `daemon_threads = True` (or single-threaded `UnixStreamServer`) and a `StreamRequestHandler`. `Server.__init__` sets `allow_reuse_address`, unlinks a stale socket path, and binds. `cli.main` uses `argparse`; `serve` ensures the pad before serving and unlinks the socket in a `finally`.

- [ ] **Step 4: Run to verify they pass**

Run: `uv run pytest tests/test_server.py tests/test_cli.py -q`
Expected: 6 passed.

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/server.py src/voice_bridge/cli.py src/voice_bridge/__main__.py tests/test_server.py tests/test_cli.py
git commit -m "feat: add socket server and CLI"
```

---

### Task 10: Helix fixture tests and macro tuning

**Files:**
- Create: `tests/integration/__init__.py` (empty), `tests/integration/test_helix_macros.py`
- Modify: `src/voice_bridge/macros.py`, `tests/test_macros.py` (only where a fixture forces a sequence change)

**Interfaces:**
- Consumes: `render_action`, `Key`, `Text` from `voice_bridge.macros`; `Action` from `voice_bridge.parser`; `config` fixture.
- Produces: PTY helper `run_helix(tmp_path, cfg, initial: str, pre: str, steps: list[Step], post: str = "") -> str` returning the saved file text.
  - Skip whole module when `shutil.which("helix") is None` (`pytest.mark.skipif`).
  - Launch `helix doc.md` via `pexpect.spawn` with `cwd=tmp_path`, `encoding="utf-8"`, `dimensions=(40, 120)`, `timeout=15`, env copy of `os.environ` with `TERM="xterm-256color"`, `HOME=tmp_path/"home"`, `XDG_CONFIG_HOME=tmp_path/"xdg"`, `XDG_DATA_HOME=tmp_path/"data"`; wait for `doc.md` in output plus a short settle sleep.
  - Send `pre` (raw Helix keys: cursor positioning / selection / insert mode), sleep, then each step (`Key("Escape")` → `\x1b`, `Key("Return")` → `\r`, `Key(name, mods)` using control codes for ctrl chords, `Text` → its text), sleeping 0.08 s between steps; then `post` (characters typed with NO `i` — this proves the macro ended in insert mode); then `\x1b` and `:wq\r`; wait for exit; return saved file text.
  - `cfg` is used for `pad_path` in the `open_pad` test if added; other tests pass `config`.

- [ ] **Step 1: Write the fixture tests (`tests/integration/test_helix_macros.py`)**

Each test runs the action through `parse_command`-equivalent `Action` → `render_action(action, config)` → `run_helix`, and compares the saved Markdown exactly:

```python
# Fixtures and expected saved files. `post="Z"` is typed right after the macro with no `i`.
def test_delete_paragraph_from_normal_mode(config, tmp_path):
    # action delete_paragraph; initial "Alpha one.\nAlpha two.\n\nBeta stays.\n"; pre ""; post "Z"
    # expected "ZBeta stays.\n"

def test_delete_paragraph_from_insert_mode(config, tmp_path):
    # same initial; pre "i"; post "Z"; expected "ZBeta stays.\n"

def test_move_selection_to_top(config, tmp_path):
    # action move_selection {"where": "top"}; initial "One.\n\nTwo.\n\nThree.\n"; pre "3gmip"; post "Z"
    # expected "Two.\nZ\n\nOne.\n\nThree.\n"

def test_goto_heading_ends_at_line_end_in_insert(config, tmp_path):
    # action goto_heading {"target": "Morning"}; initial "# Morning\n\nBody.\n"; pre ""; post "Z"
    # expected "# MorningZ\n\nBody.\n"

def test_insert_at_heading_opens_line_below(config, tmp_path):
    # action insert_at_heading {"target": "Evening"}; initial "# Morning\n\nBody.\n\n## Evening\n"; pre ""; post "X"
    # expected "# Morning\n\nBody.\n\n## Evening\nX\n"

def test_replace_is_literal_and_returns_to_cursor(config, tmp_path):
    # action replace {"old": "5 dollars", "new": "$10 (approx)"}; initial "First line.\nCost is 5 dollars.\n"
    # pre "2g"; post "Z"
    # expected "First line.\nZCost is $10 (approx).\n"
```

Write the assertions literally in the test bodies (the comments are the expected values, not placeholders). `pre="3gmip"`: line 3 holds `Two.`, `mip` selects the paragraph as the keyboard user would; the macro's leading `Escape` must leave that selection intact, and `post="Z"` must land as the first character of the line below the moved block.

- [ ] **Step 2: Run to verify the fixtures fail or expose macro bugs**

Run: `uv run pytest tests/integration -q -m integration`
Expected: at least one failure (spacing/newline differences from the initial sequences, cursor restore in `replace`, or Helix start/quit handling in the helper).

- [ ] **Step 3: Tune `src/voice_bridge/macros.py` until every fixture passes**

Keep macro changes minimal; when a sequence changes, update the corresponding assertions in `tests/test_macros.py` in the same edit. The Helix fixtures — not the unit-test literals — define correct behaviour. Every macro must leave Helix in insert mode (the `post` characters prove it) with no live selection.

- [ ] **Step 4: Run the whole suite to verify it passes**

Run: `uv run pytest -q`
Expected: all passed, no skips (devshell provides `helix`).

- [ ] **Step 5: Commit**

```bash
git add src/voice_bridge/macros.py tests/test_macros.py tests/integration
git commit -m "test: pin Helix macros and end states with PTY fixtures"
```

---

### Task 11: README, Niri binds and model helper

**Files:**
- Create: `README.md`, `scripts/fetch-model.sh` (executable)

**Interfaces:**
- `scripts/fetch-model.sh`: downloads `https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2` and extracts it under `${XDG_DATA_HOME:-$HOME/.local/share}/voice-bridge/models/`; `set -euo pipefail`, `curl -fsSL`, `tar -xj`.
- `README.md` covers: prerequisites (Niri ≥ 26.12, Handy running with post-processing off, PipeWire clients, `wtype`, devshell); setup (`uv sync`, `uv sync --extra asr` — if `sherpa-onnx` has no wheel for the devshell's Python 3.14, create the venv with `uv venv --python 3.12` first — `./scripts/fetch-model.sh`, `uv run --extra asr voice-bridge serve`); config file keys and defaults (table from Task 1); Niri binds block:

```kdl
binds {
    Mod+Alt+Space { spawn "/home/archie/empty/.venv/bin/voice-bridge" "mode-toggle"; }
    Mod+Alt+V {
        press { spawn "/home/archie/empty/.venv/bin/voice-bridge" "talk-press"; }
        release { spawn "/home/archie/empty/.venv/bin/voice-bridge" "talk-release"; }
    }
}
```

  (plus a note to adjust the path if the checkout moves, and that `serve` must be running as the user); the command table from the spec including the "ends in insert mode at" column; the operating rules (Prose at session start needs insert mode, every Command returns you to insert mode ready to dictate, "move selection" without a selection moves the one-character cursor's character — two `u` may be needed, wait for Handy's paste before issuing a command, no command-recording length cap in v1, Handy must already be running); manual smoke checklist (Niri binds, real Handy press/release into Helix, real mic command, mode/error cues, pad creation and `open pad`).

- [ ] **Step 1: Write `scripts/fetch-model.sh` and `README.md`**

- [ ] **Step 2: Verify the script parses and the README commands are accurate**

Run: `bash -n scripts/fetch-model.sh && uv run pytest -q`
Expected: no shell syntax errors; all tests passed.

- [ ] **Step 3: Commit**

```bash
git add README.md scripts/fetch-model.sh
git commit -m "docs: add setup, Niri binds and model helper"
```

---

## Self-review notes

- Spec coverage: two-key toggle (Tasks 7, 9, 11), Handy orchestration and cancel-on-error (5, 7), Parakeet command ASR (8, 11), strict parser incl. first-`with` split (2), Helix macros/wtype incl. chords and `\` `/` `$` escaping (3, 4, 10), always-insert end state (3, 10), cue/error handling (6, 7), pad creation and open (1, 9, 11), no-Helix-state constraint (global; no task reads Helix state). Phase 2 items intentionally absent.
- Builder-check items resolved: end state = insert mode (owner decision); error path cancels Handy and capture; `/` and `$` escaping in `replace`; pad created by `serve`; selection-less `move selection` hazard described accurately; Handy must be running; startup state defined; no record cap documented.
- Deliberately left to the builder: exact ASR constructor call, cue pitches, Niri path in README, threaded vs single-threaded socket server, Python interpreter fallback for `sherpa-onnx`.
