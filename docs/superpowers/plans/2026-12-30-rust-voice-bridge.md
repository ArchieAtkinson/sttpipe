# voice-bridge Rust Port Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Port voice-bridge from Python to a single portable Rust binary: a neutral, streaming core (`voice-bridge-core`) with capture, STT protocol, segment/barrier logic, formatting and output ledger, plus a `voice-bridge` binary hosting Lua 5.4 transformer/consumer plugins (`helix`, `hooks`, `cues`) and a software Wayland overlay.

**Architecture:** A Cargo workspace under `native/` holds the existing `stt-worker`, the library `voice-bridge-core` (no editor, shell, wtype, hook, or typing-queue concepts), and the `voice-bridge` binary (CLI, config, Lua host, plugin dispatcher, bundled plugins, overlay). Core emits ordered neutral output ops, lifecycle/input events and session commands to a sink; Lua consumers run on per-plugin serial worker threads and return actions applied under the daemon lock. Bundled plugins live at repo `plugins/{helix,hooks,cues}.lua` and are embedded with `include_str!` as a fallback after `plugin_dir`.

**Tech Stack:** Rust 2021 (edition of `stt-worker`), serde/serde_json/toml/base64, mlua with vendored Lua 5.4, smithay-client-toolkit, tiny-skia, fontdue + embedded OFL font, `std::thread` blocking I/O (no async runtime); Rust unit tests (`cargo test`); existing pytest integration test `tests/integration/test_helix_markers.py`.

**Spec:** `docs/superpowers/specs/2026-12-30-rust-voice-bridge-design.md`

## Global Constraints

- `voice-bridge-core` must contain no editor, shell, wtype, hook, JSON-hook or typing-queue types, config keys or dependencies. The crate split is the enforcement.
- One portable binary; no Python, `uv`, venv, GTK or PyGObject at runtime.
- Wire protocols unchanged: Unix-socket JSON requests/replies, STT worker NDJSON (`begin`, `audio`, `end`, `cancel`, `shutdown`; `ready`, `update`, `final`, `error`), hook payload JSON and hook action JSON. Socket mode 0600.
- `config.toml` keys/defaults unchanged except `editor` removed and `plugins` default `["helix", "hooks", "cues"]`; explicit `plugins = []` disables all. Unknown hook event names still abort startup (via `hooks.lua` `validate`).
- Lua 5.4 vendored through mlua. Plugins resolve `<plugin_dir>/<name>.lua` first, then the embedded plugin, else log and skip. The loader/registry grants no bundled plugin a privileged path.
- Allowed core dependencies: `serde`, `serde_json`, `toml`, `base64`, `mlua` (plus their transitive crates). Binary-only dependencies also include `libc` (local-time formatting for markers) and the overlay crates listed below. Overlay-only dependencies in the binary: `smithay-client-toolkit`, `tiny-skia`, `fontdue`, one embedded OFL-licensed font.
- No async runtime; threads with blocking I/O only. Sample rate 16000 Hz, 16 samples/ms, `BYTES_PER_SAMPLE = 4`.
- Lua error in a callback logs and disables that plugin for the process lifetime. `host.fail(message)` is the fatal path: stop capture/STT, go idle, log, emit `error{source="plugin"}`, keep serving. Instruction budget guards infinite loops.
- Behaviour parity: every old `tests/test_*.py` module maps to an owning Rust test module (mapping table at end); pytest is the behavioural spec until removed.

## Review Focus

- **Ordering under concurrency and batching:** hook jobs complete out of order (Task 10 `hooks_concurrent_jobs_apply_actions_out_of_order`); `helix.lua` text coalescing preserves order around markers/boundaries (Task 9 `helix_on_ops_coalesces_text_only_batches`; Task 6 `dispatcher_batches_consecutive_ops_preserving_order`).
- **`wtype` failure mid-segment:** kills the session, closes/settles state, emits `error{source="plugin"}` and `cues.lua` plays the error tone (Task 9 `helix_wtype_failure_marks_fatal`; Task 7 `fatal_plugin_failure_stops_session_and_emits_error`).
- **Unknown hook event still fails startup:** `hooks.lua validate(config)` raises and startup aborts before serving (Task 10 `hooks_validate_rejects_unknown_event`; Task 8 `startup_aborts_on_plugin_validate_error`).
- **Unicode/whitespace formatting and rewind parity:** char-by-char `feed`+`finish` equals `format_block` including combining characters and whitespace runs (Task 1 `incremental_matches_block_for_every_split`; Task 2 `remove_and_replace_respect_unicode_origin`).
- **Overlay keybinds from included Niri files:** relative `include`, `optional=true`, nested block comments and spawn wrapping (Task 12 `niri_reads_includes_and_skips_optional_missing`).

## File Structure

- `native/Cargo.toml` — workspace members `stt-worker`, `voice-bridge-core`, `voice-bridge`; `resolver = "2"`.
- `native/voice-bridge-core/src/` — `lib.rs`, `formatting.rs`, `tokens.rs`, `timeline.rs`, `output.rs`, `markers.rs`, `stream.rs`, `pipeline.rs`, `capture.rs`, `stt.rs`, `server.rs`, `daemon.rs`. Unit tests inline per module; cross-module tests under `native/voice-bridge-core/tests/`.
- `native/voice-bridge/src/` — `main.rs`, `config.rs`, `cli.rs`, `plugin/{mod,host,loader,transform,dispatch}.rs`, `overlay/{mod,model,niri,client,render}.rs`.
- `plugins/helix.lua`, `plugins/hooks.lua`, `plugins/cues.lua` — embedded with `include_str!("../../../plugins/<name>.lua")`.
- Tests: inline `#[cfg(test)]` modules plus `native/voice-bridge/tests/`; keep `tests/integration/test_helix_markers.py`, adapted to drive the Rust binary.

## Wire and Data Contracts (pinned)

These shapes are frozen; Rust serde structs for Lua/hook/socket JSON must round-trip them without renaming fields.

- **Socket request/reply:** client sends one line `{"cmd": "tag", "tag": "thought"}` (or `session-toggle`, `end-paragraph`, `marker`, `status`); reply one line `{"ok": true, "state": "recording", "tag": "thought", "input_level": 0.123}`; errors `{"ok": false, "error": "..."}` plus state/tag/input_level. `tag` reply fields unchanged; `marker` reply includes `"marker": n`. Unknown command: `{"ok": false, "error": "unknown command: {cmd}"}`.
- **STT NDJSON:** outbound `{"cmd":"begin","segment":0,"stream":{...}}`, `{"cmd":"audio","segment":0,"pcm":"<base64 f32le>"}`, `end`, `cancel`, `shutdown`; inbound `ready`, `update` (`segment`, `committed`, `tentative`, `tokens:[{text,t0_ms?,t1_ms?}]`), `final` (`segment`, `text`, `tokens`), `error` (`message`). Malformed line error text starts `bad stt event:`; EOF error is `stt worker exited`.
- **Hook payload/event table:** `{event, at_sample, at_ms, state, tag, data, timeline:{events:[{name,at_sample,at_ms,data}], tokens:[{text,segment,tag,t0_sample,t1_sample,t0_ms,t1_ms}]}}`; `error` data is `{message, source}` with source in `stt`, `capture`, `plugin`, `stt-final`.
- **Hook/Lua actions:** append `{op="append", text}`; remove `{op="remove", count}`; replace `{op="replace", count, text}`; trigger `{op="trigger", command="tag"|"marker"|"end-paragraph"|"session-toggle", args={}}`; command `{op="command", name, args={}}`. Validation errors: `hook action field 'count' must be a non-negative integer` (booleans rejected), `hook action field 'args' must be an object`, `unknown hook action op: '{op}'`.
- **Lua token table:** `{text, segment, tag, t0_sample, t1_sample}`; transformer returns `{tokens={...}, actions={...}}` (missing fields = empty). Consumer ops: `{op="append", segment=n|nil, text}`, `{op="replace", segment=n, count=n, text}`, `{op="marker", number=n}`, `{op="command", name, args}`. `on_command` returns boolean true for handled; false/nil is ignored by the dispatcher, and `helix.lua` itself logs `unsupported plugin command: {name}` for names it does not know.
- **Config view:** Lua `config` mirrors parsed `config.toml` with defaults filled: `socket_path`, `wtype_bin`, `key_delay_ms`, `player_cmd`, `cue_dir`, `markers_path`, `capture_bin`, `capture_target` (nil when unset), `stt_worker_bin`, `model_path`, `stt_stream_mode`, `stt_att_right`, `stt_feed_ms`, `stt_backend`, `stt_perf_log`, `stt_left_ms`, `stt_chunk_ms`, `stt_right_ms`, `live_typing`, `niri_config_path`, `overlay_binds`, `plugin_dir`, `plugins`, `hook_timeout_ms`, `hooks`. `editor` is absent.
- **Error/log strings pinned by old tests:** `"text plugin {name} disabled: {err}"`, `"plugin {name} failed: {err}"`, `"plugin {kind} action ignored: {err}"`, `"plugin append action ignored: no open segment"`, `"plugin trigger tag ignored: unknown tag: {name:?}"`, `"unknown plugin trigger command: {cmd:?}"`, `"unknown plugin action kind: {kind:?}"`, `"unsupported editor command: {name:?}"` → in the new model this last one is the consumer's `on_command` false path plus `"unsupported plugin command: {name}"`; `"segment {id} finalized without a boundary"`, `"ignoring final text for stale segment {id}"`, `"ignoring non-append committed text for segment {id}"`, `"stt worker failed to start: {err}"`, `"restarting stt worker after: {err}"`, `"error: {err}"`, `"manual marker while idle"` equivalent log lines stay as in `daemon.py`.
- **Errors emitted to `error` event:** STT worker failure → `source="stt"`; capture failure → `"capture"`; plugin `fail` / fatal typing failure → `"plugin"`; final-prefix revision → `"stt-final"` (session continues, only cue/log/event, no state reset). Every `error` event resets state to idle, tag to `prose`, stops capture and cancels/allows close of the open segment exactly like `_fail`, except `stt-final`.

---

### Task 1: Workspace, core crate skeleton, formatting port

**Files:**
- Create: `native/Cargo.toml`, `native/voice-bridge-core/Cargo.toml`, `native/voice-bridge-core/src/lib.rs`, `native/voice-bridge-core/src/formatting.rs`

**Interfaces:**
- Produces: `pub enum Tag { Prose, Comment, Thought }`; `Tag::parse(&str) -> Option<Tag>`; `Tag::as_str(&self) -> &'static str`; `impl Display for Tag`.
- Produces: `pub fn format_block(text: &str, tag: Tag) -> String`; `pub fn format_chunk(text: &str, tag: Tag, paragraph_end: bool) -> String`.
- Produces: `pub struct IncrementalFormatter`; `IncrementalFormatter::new(tag: Tag) -> Self`, `feed(&mut self, delta: &str) -> String`, `discard_pending_whitespace(&mut self)`, `finish(&mut self) -> String`, `content(&self) -> bool`. `finish(&mut self) -> String` is idempotent and returns `""` after the first call; `feed` after `finish` panics (misuse, not reachable from the daemon).

**Steps:**
- [ ] Write failing tests in `formatting.rs` ported from `test_formatting.py`: `format_block_prose_thought_comment`, `empty_body_is_empty`, `format_chunk_separators`, `incremental_matches_block_for_every_split` (every split point + char-by-char, inputs incl. `"a -- b"`, `"*x*"`, `"  hello   world  "`, `"héllo 🌍"`), `comment_dash_released_only_when_resolved`, `finish_twice_returns_empty`.
- [ ] Run `cargo test --manifest-path native/Cargo.toml -p voice-bridge-core formatting` — expect compile/test failure.
- [ ] Implement the exact Python algorithm (`strip` for block; `*`→`\*`; `--`→`- -`; `_OPEN`/`_CLOSE`; pending whitespace and pending dash state; `char::is_whitespace` instead of `isspace` only if test confirms equivalence for `\u00a0`, otherwise use `char::is_whitespace`).
- [ ] Run the same command — expect pass.
- [ ] Commit: `git add native && git commit -m "feat: cargo workspace and core formatting port"`.

### Task 2: Core tokens, timeline, output ledger, markers

**Files:**
- Create: `native/voice-bridge-core/src/{tokens,timeline,output,markers}.rs`; update `lib.rs`

**Interfaces:**
- `pub struct SttToken { pub text: String, pub t0_ms: Option<i64>, pub t1_ms: Option<i64> }`; `pub struct Token { pub text: String, pub segment: u64, pub tag: Tag, pub t0_sample: Option<i64>, pub t1_sample: Option<i64> }` (all `Serialize`, `Deserialize`).
- `pub fn split_delta(delta: &str) -> Vec<String>`; `pub struct TokenBuilder` with `new(segment: u64, tag: Tag, start_sample: i64)`, `feed(&mut self, delta: &str, stt_tokens: &[SttToken], audio_end_sample: i64) -> Vec<Token>` (same cursor/overlap/16-multiplier rules as `tokens.py`).
- `pub struct TimelineEvent { pub name: String, pub at_sample: i64, pub data: serde_json::Map<String, Value> }`; `Timeline::new()`, `event(&mut self, name: &str, at_sample: i64, data: Map)`, `token(&mut self, token: Token)`, `payload(&self) -> serde_json::Value` with `at_ms`/`t0_ms`/`t1_ms` `None` when sample is `None`.
- `pub struct SegmentOutput`; `new(tag: Tag)`, `feed(&mut self, raw_delta: &str) -> String`, `finish(&mut self) -> String`, `discard_pending_whitespace(&mut self)`, `remove(&mut self, count: usize) -> Result<(usize, String), OutputError>`, `replace(&mut self, count: usize, raw_delta: &str) -> Result<(usize, String), OutputError>`, getters `raw()/emitted()/content()/closed()`. Errors: `"cannot modify closed output"`, `"remove count out of range"`.
- `pub struct MarkerStore`; `new(path: &Path) -> std::io::Result<Self>` (scans `^- \[M(\d+)\] `), `next_number(&mut self) -> u32`, `log(&mut self, number: u32, tag: Tag, text: &str, timestamp: &str) -> io::Result<String>` (header `# voice-bridge markers\n\n`, line `- [M{n}] {timestamp} [{tag}] — {body}\n`, body = collapsed whitespace or `(no utterance)`). Timestamp formatting lives in the binary (Task 8) to keep core dependency-free.

**Steps:**
- [ ] Write failing tests porting `test_tokens.py` (`split_delta`, sample timing from rows, fallbacks, cumulative snapshots, repeated words, tentative rows) → names `split_delta_keeps_whitespace`, `token_times_use_stt_rows`, `token_times_fall_back_to_audio_bounds`, `repeated_words_match_successive_rows`, `tentative_rows_do_not_shift_committed_times`; `test_timeline.py` → `timeline_payload_converts_samples_to_ms`; `test_output.py` → `feed_finish_match_formatter`, `remove_retypes_only_needed_suffix`, `remove_through_escaped_thought`, `replace_trailing_text`, `remove_entire_output`, `remove_out_of_range_and_closed`, `comment_double_dash_remove`, `discard_pending_whitespace_trims_raw`, `remove_and_replace_respect_unicode_origin`; `test_markers.py` → `numbering_continues_from_file`, `log_appends_and_defaults_empty_text`, `ignores_unrelated_lines`.
- [ ] Run `cargo test --manifest-path native/Cargo.toml -p voice-bridge-core` — expect fail.
- [ ] Implement modules mirroring Python origin tracking (per-char `feed` through the formatter so origin indexes are exact).
- [ ] Run tests; commit: `git add native && git commit -m "feat: core tokens, timeline, output ledger and markers"`.

### Task 3: Neutral stream vocabulary and transformer pipeline

**Files:**
- Create: `native/voice-bridge-core/src/{stream,pipeline}.rs`; update `lib.rs`

**Interfaces:**
- `pub enum OutputOp { Append { segment: Option<u64>, text: String }, Replace { segment: u64, count: usize, text: String }, Marker { number: u32 }, Command { name: String, args: Value } }` (serde tag `op`, `rename_all = "kebab-case"`/snake as spec field names).
- `pub enum SessionCommand { Tag(String), Marker, EndParagraph, SessionToggle }`.
- `pub enum ErrorSource { Stt, Capture, Plugin, SttFinal }`; `pub struct ErrorEvent { pub message: String, pub source: ErrorSource }`.
- `pub struct Event { pub name: String, pub at_sample: i64, pub state: String, pub tag: Tag, pub data: Map<String, Value>, pub timeline: Value }`; constructors `Event::lifecycle(...)` / `Event::input(...)`.
- `pub enum Action { Append { text: String }, Remove { count: usize }, Replace { count: usize, text: String }, Trigger { command: String, args: Map<String, Value> }, Command { name: String, args: Map<String, Value> } }`.
- `pub trait Transformer: Send { fn feed(&mut self, token: Token) -> Result<TransformResult, String>; fn flush(&mut self) -> Result<TransformResult, String>; }`; `pub struct TransformResult { pub tokens: Vec<Token>, pub actions: Vec<Action> }`.
- `pub trait CoreSink: Send + Sync { fn output(&self, op: OutputOp); fn event(&self, event: Event); }`.
- `pub struct TextPipeline`; `new(plugins: Vec<Box<dyn Transformer>>, log: Arc<dyn Fn(&str)+Send+Sync>)`, `feed(&mut self, token: Token) -> (Vec<Token>, Vec<Action>)`, `flush(&mut self) -> (Vec<Token>, Vec<Action>)`; on `Err`, log `"text plugin {name} disabled: {err}"`, remove plugin, pass current tokens through. Transformer trait gets `fn name(&self) -> &str`.

**Steps:**
- [ ] Write failing tests porting `test_pipeline.py`: `pipeline_transforms_in_order`, `pipeline_flush_releases_held_token`, `pipeline_collects_actions_and_drops_tokens`, `pipeline_disables_failing_plugin_and_passes_tokens`; stream serde test `output_op_json_field_names` pins `{"op":"append","segment":0,"text":"x"}`, `{"op":"marker","number":1}`, `{"op":"command","name":"jumplist","args":{}}`.
- [ ] Run `cargo test -p voice-bridge-core stream` / `pipeline` — fail.
- [ ] Implement types + pipeline (ordered chain, flush feeds downstream, disable handling).
- [ ] Run tests; commit: `git add native && git commit -m "feat: neutral stream types and transformer pipeline"`.

### Task 4: Core capture, STT protocol, Unix socket server

**Files:**
- Create: `native/voice-bridge-core/src/{capture,stt,server}.rs`; update `lib.rs`

**Interfaces:**
- `capture`: `pub const SAMPLE_RATE: u32 = 16000`, `pub const BYTES_PER_SAMPLE: usize = 4`; `pub struct AudioFrame { pub start_sample: i64, pub samples: Vec<u8> }` with `num_samples()`, `end_sample()`; `pub trait Capture: Send { fn start(&mut self, on_frame: Box<dyn Fn(AudioFrame)+Send>, on_error: Box<dyn Fn(String)+Send>) -> io::Result<()>; fn stop(&mut self); }`; `pub struct PwRecordCapture { binary, target, chunk_ms }` with `command(&self) -> Vec<String>` (`--raw --format f32 --rate 16000 --channels 1 --latency 20ms [--target T] -`); `pub fn frame_samples(frame: &AudioFrame, start_sample: i64, end_sample: i64) -> Vec<u8>`; `pub fn frame_level(samples: &[u8]) -> f32` (RMS→dBFS→0..1, floor -60, ceiling -6).
- `stt`: `pub struct SttProcess`; `new(command: Vec<String>, log: Arc<dyn Fn(&str)+Send+Sync>)`; `start(&mut self, callbacks: SttCallbacks) -> io::Result<()>` where `SttCallbacks { on_update: Arc<dyn Fn(u64,String,String,Vec<SttToken>)+Send+Sync>, on_final: Arc<...>, on_error: Arc<dyn Fn(String)+Send+Sync>, on_ready: Option<Arc<dyn Fn()+Send+Sync>> }`; `begin(segment, stream: Value)`, `feed(segment, &[u8])` (base64), `end`, `cancel`, `close` (sends `shutdown`, waits ≤1 s, terminates, kills). NDJSON writer queue; stderr lines logged; malformed event error `"bad stt event: ..."`; EOF error `"stt worker exited"`.
- `server`: `pub fn send_command(socket_path: &Path, command: &str, timeout: Duration, fields: Map<String, Value>) -> Result<Value, String>`; `pub struct Server`; `Server::bind(socket_path: &Path, handler: Arc<dyn Fn(Value)->Value + Send + Sync>)` unlinks stale socket and chmods 0600, `serve_forever()` handles one JSON line per connection, serialized via a mutex around handler, broken pipes ignored.

**Steps:**
- [ ] Fail tests porting `test_capture.py` (`pw_record_command_is_16k_mono_f32_raw`, `frame_samples_slices_on_sample_boundaries`, `frame_level_rms_mapping`), `test_stt.py` (`stt_process_roundtrip_and_base64_audio`, `missing_tokens_yields_empty_list` using a temp helper script/binary), `test_server.py` (`roundtrip`, `unknown_command`, `requests_are_serialized`, `client_disconnect_is_ignored`, `stale_socket_file_replaced`, `socket_mode_is_0600`).
- [ ] Run `cargo test -p voice-bridge-core` — fail.
- [ ] Implement with threads; only neutral request fields (handler owns command dispatch).
- [ ] Run tests; commit: `git add native && git commit -m "feat: core capture, stt client and unix socket server"`.

### Task 5: Binary crate skeleton, Lua host and plugin loader

**Files:**
- Create: `native/voice-bridge/Cargo.toml`, `native/voice-bridge/src/main.rs`, `native/voice-bridge/src/plugin/{mod,host,loader,transform}.rs`

**Interfaces:**
- Lua module name `require("voice_bridge")` with: `config` read-only table (deep copy of parsed `config.toml` with defaults applied plus `plugin_dir`, `state_dir`), `json.encode(v) -> string`, `json.decode(s) -> v`, `log(msg)`, `paths.state_dir`, `sleep(seconds)`, `time() -> number`, `command_argv(command: string) -> [string]` (shell-style split, `~` expansion of argv[0]), `run(argv, opts) -> result`, `spawn(argv, opts) -> job_id`, `fail(message)`.
- `run`/`spawn` opts: `{ stdin = string|nil, timeout_ms = number|nil, env = table|nil }`; result `{ stdout, stderr, code = number|nil, timed_out = bool, error = string|nil }`. `spawn` runs the process on a thread and calls the owning plugin's `on_job(job, result)` on its worker with `job = { id, argv }`.
- Plugin table: optional transformer fields `feed`, `flush`; optional consumer fields `on_ops`, `on_event`, `on_command`, `on_job`; optional `validate(config)`. Loader: `pub struct LoadedPlugin { name, table, roles }`; resolution errors logged as `"plugin {name} failed: {err}"` and skipped; missing plugin logs and skips. Lua runtime created with vendored Lua 5.4, instruction hook enforcing a per-callback budget (e.g. 5 million VM instructions) and `lua.set_hook`.
- `transform`: `pub struct LuaTransformer` implementing core `Transformer`, converting token tables ↔ `Token`, validating action tables (`{op="append",text}`, `{op="remove",count}`, `{op="replace",count,text}`, `{op="trigger",command,args}`, `{op="command",name,args}`); invalid action tables log `"invalid plugin action: ..."` and are ignored. Callback errors log `"plugin {name} disabled: {err}"` and mark disabled (feed/flush pass tokens through).
- `host.fail` sets a fatal flag and invokes a binary-supplied callback/message channel.

**Steps:**
- [ ] Fail tests in `transform.rs`/`loader.rs` (Lua source strings; port `test_plugins.py` intent): `loader_prefers_plugin_dir_then_embedded`, `missing_plugin_logged_and_skipped`, `transformer_feed_rewrites_tokens`, `transformer_flush_releases_held_token`, `invalid_action_tables_logged_and_ignored` (all five action shapes valid, bad shapes rejected), `callback_error_disables_plugin_only`, `validate_error_aborts_startup`, `instruction_budget_stops_infinite_loop`, `command_argv_expands_tilde_and_quotes`.
- [ ] Run `cargo test --manifest-path native/Cargo.toml -p voice-bridge` — fail.
- [ ] Implement host + loader + transformer; add `pub fn embedded_source(name: &str) -> Option<&'static str>` in `plugin/loader.rs` matching `"helix"`, `"hooks"`, `"cues"` to `include_str!("../../../../plugins/<name>.lua")` (from `native/voice-bridge/src/plugin/loader.rs` to repo root `plugins/`: four `..` levels). Task 5 tests use temp plugin files in `plugin_dir`; Tasks 9/10 create the real `.lua` files. Until then the embedded arm exists but is untested for missing names (`missing_plugin_logged_and_skipped` uses a name with no file and no embed). No env-var hook.
- [ ] Run tests; commit: `git add native && git commit -m "feat: lua host, plugin loader and transformer role"`.

### Task 6: Consumer dispatcher (serial worker, batching, actions, drain)

**Files:**
- Create: `native/voice-bridge/src/plugin/dispatch.rs`; modify `plugin/mod.rs`

**Interfaces:**
- `pub struct Dispatcher` implementing core `CoreSink`: holds per-consumer `ConsumerWorker` (thread + `Mutex<VecDeque<Message>>` + `Condvar`), `Message::Ops(Vec<OutputOp>) | Event(Event) | Command { name, args } | JobDone { job, result } | Shutdown`.
- `pub trait ActionSink: Send + Sync { fn apply(&self, actions: Vec<Action>); fn fatal(&self, message: String); }` — daemon implementation applies under its lock; fatal triggers core fatal-plugin path.
- `Dispatcher::new(workers: Vec<LuaConsumer>, actions: Arc<dyn ActionSink>, log: Arc<dyn Fn(&str)+Send+Sync>)`; `output(&self, op)`: append to pending ops; worker drains all currently pending consecutive ops and calls `on_ops(ops)` once. Events delivered alone via `on_event`; `Command` calls `on_command(name, args)`; `false`/nil result is ignored (consumer owns any logging). `on_job(job, result)` returns actions.
- A plugin callback error in a consumer logs and disables that consumer (no more delivery). `drain(timeout)` waits bounded for pending ops/events/jobs; `close()` sends shutdown and joins.
- Action conversion from Lua tables to core `Action` reuses Task 5 validator.

**Steps:**
- [ ] Fail tests with Lua consumers: `dispatcher_batches_consecutive_ops_preserving_order` (ops [append a, append b, marker 1, append c] → `on_ops` called with batch before marker and batch after; recorded order `a,b,marker,c`), `event_delivered_alone`, `command_returns_handled` (true/false returned through; dispatcher logs nothing), `slow_consumer_does_not_block_enqueue` (enqueue returns while callback blocked), `consumer_callback_error_disables_only_that_consumer`, `job_result_delivered_to_on_job_and_actions_applied`, `drain_waits_for_pending_then_closes`.
- [ ] Run `cargo test -p voice-bridge ...` — fail.
- [ ] Implement; run; commit: `git add native && git commit -m "feat: per-plugin consumer dispatcher with op batching"`.

### Task 7: Core daemon: segments, barriers, events, actions, errors

**Files:**
- Create: `native/voice-bridge-core/src/daemon.rs`; update `lib.rs`

**Interfaces:**
- `pub struct CoreConfig { socket_path: PathBuf, capture_bin: String, capture_target: Option<String>, stt_worker_bin: String, model_path: PathBuf, stt_stream_mode: SttStreamMode, stt_att_right: i64, stt_feed_ms: i64, stt_left_ms: i64, stt_chunk_ms: i64, stt_right_ms: i64, stt_backend: String, stt_perf_log: bool, live_typing: bool, markers_path: PathBuf }`.
- `pub struct Daemon`; `new(config: CoreConfig, capture: Box<dyn Capture>, stt: SttProcess, stt_factory: Box<dyn Fn()->SttProcess+Send>, transformers: TextPipeline, sink: Arc<dyn CoreSink>, markers: MarkerStore, log: LogFn) -> Arc<Self>`; `prepare()`, `close()`, commands `session_toggle() -> Value`, `end_paragraph() -> Value`, `tag(name: &str) -> Value`, `marker() -> Value`, `status() -> Value` (all reply `{ok, state, tag, input_level}`; tag errors use `"unknown tag: {name:?}"`), `apply_actions(&self, actions: Vec<Action>)`, `fatal_plugin_failure(&self, message: String)` (sets state idle, stops capture/STT, logs `"error: {message}"`, emits `error{source="plugin"}`, keeps server alive; closes open segment wrapper as today's `_fail`). Other errors emit `error{source="stt"|"capture"|"stt-final"}` then fail identically. `status` serialized under lock.
- Emits via sink: `OutputOp::Append{segment,text}` from formatted output and idle append actions; `OutputOp::Replace{segment,count,text}` from remove/replace actions (`delete = count`, retype text; remove represented as `Replace{text:""}`); `OutputOp::Marker{number}` for markers; `OutputOp::Command{name,args}` from `Action::Command`; events for `session_start`, `session_stop`, `segment_final`, `tag`, `marker`, `end_paragraph`, `session_toggle` (start/stop action), `error` with timeline snapshot; final-revision divergence emits `error{source="stt-final"}` (does not stop session) and logs `"segment {id} final text revised the typed prefix; leaving already typed text and closing the wrapper"`.
- `Action::Trigger` applies `tag`/`marker`/`end-paragraph`/`session-toggle`; invalid tags logged `"plugin trigger tag ignored: unknown tag: ..."`; unknown kind/command logged. Known log lines kept: segment end, committed, marker queued, worker ready, session started, etc.
- `MAX_UNSENT_FRAMES = 375`; `LEVEL_FLOOR_DBFS = -60.0`, `LEVEL_CEILING_DBFS = -6.0`, `LEVEL_ATTACK = 0.5`, `LEVEL_RELEASE = 0.15`.

**Steps:**
- [ ] Fail tests: port `test_daemon.py` to Rust with fake capture/STT/sink, grouped in `daemon.rs` tests. Names: `initial_status`, `input_level_rises_and_resets_on_stop`, `session_start_opens_stream_and_capture`, `buffered_mode_geometry`, `audio_batched_to_feed_size`, `committed_typed_once_final_adds_suffix`, `live_typing_off_types_at_final`, `audio_after_barrier_waits`, `tag_switch_types_old_and_new_wrappers`, `end_paragraph_break_and_continues_prose`, `marker_writes_after_text_then_continues`, `empty_segment_marker_no_utterance`, `marker_then_tag_queues_both_boundaries`, `marker_while_idle_writes_immediately`, `tag_while_idle_sets_tag`, `commands_ignored_while_stopping`, `final_revision_closes_wrapper_without_repair`, `final_may_drop_committed_trailing_space`, `final_suffix_supplies_internal_space`, `stale_final_ignored`, `worker_error_fails_session_and_keeps_typed_text`, `capture_error_fails_session`, `typing_failure_reports_error` (via `fatal_plugin_failure`), `dead_worker_restarted_on_next_session`, `worker_start_failure_blocks_session`, `invalid_tag_is_error`, `text_plugin_rewrites_live`, `live_typing_false_runs_plugins_on_final`, `failing_plugin_bypassed`, `append_action_types_after_token`, `remove_action_backspaces`, `replace_action_deletes_then_inserts`, `remove_beyond_open_segment_ignored`, `trigger_action_runs_command`, `command_action_dispatches_op`, `append_action_while_idle`, `final_append_before_finish_separator`, `final_result_tokens_before_actions`, `unknown_action_trigger_logged`, `actions_on_idle_or_closed_logged`, `timeline_records_tokens_and_events`, `segment_final_at_boundary_no_stop_on_tag_switch`, `timeline_records_original_tokens_before_plugins`, `fatal_plugin_failure_stops_session_and_emits_error`, `final_remove_and_replace_apply`, `failed_text_plugin_stays_disabled_next_session`, `plugin_state_persists_across_sessions`.
- [ ] Run `cargo test -p voice-bridge-core daemon` — fail.
- [ ] Implement daemon (port `_pump`, `_complete_segment`, barriers, audio queue, action ledger using `SegmentOutput`; no editor/cue/hook code). Replace editor calls with sink ops: typing errors arrive through `fatal_plugin_failure`.
- [ ] Run tests; commit: `git add native && git commit -m "feat: neutral core daemon with segments, events and actions"`.

### Task 8: Binary config, validation, CLI and serve wiring

**Files:**
- Create: `native/voice-bridge/src/{config,cli}.rs`; modify `main.rs`; wire Lua host config view and real `serve`

**Interfaces:**
- `pub struct Config` mirroring all old `Config` fields minus `editor`, plus `plugins: Vec<String>` default `vec!["helix","hooks","cues"]`; `load_config(path: Option<&Path>, env: &Env) -> Result<Config, ConfigError>`; `Env` abstracts env vars for tests. Defaults identical to `config.py` (`DEFAULT_PLAYER_CMD`, `DEFAULT_MODEL_NAME`, `STREAM_MODES`, `HOOK_EVENTS`, `WORKER_RELATIVE_PATH`, `DEFAULT_OVERLAY_BINDS`). Validation errors keep messages: `unknown stt_stream_mode: ...`, `unknown stt_backend: ...`, `unknown hook event: ...`, `overlay_binds must be a list of { keys, label } tables`, `overlay_binds entries need non-empty string keys and label`.
- Plugin-specific keys remain parsed by binary and exposed read-only to Lua (`wtype_bin`, `key_delay_ms`, `player_cmd`, `cue_dir`, `hooks`, `hook_timeout_ms`, `plugin_dir`, `plugins`, overlay keys); core receives `CoreConfig` subset only.
- Startup order: load config → create Lua runtime → resolve/load each entry of `plugins` (missing logged and skipped) → run `validate(config)` for plugins that define it (error aborts startup with `plugin {name} validate failed: {msg}` and exit code 1) → build transformer chain and consumer dispatcher → construct core `Daemon` with sink/actions wired → bind socket → `serve_forever`. `status` reply shape unchanged.
- `now_timestamp() -> String`: local `YYYY-MM-DD HH:MM:SS` for `MarkerStore::log`; use `std::time::SystemTime` plus a `libc::localtime_r` FFI declaration (workspace already resolves `libc` via `stt-worker`; binary-only, no new crate). Unit test `now_timestamp_has_expected_shape` accepts a fixed epoch injected through the helper's pure formatting function.

- CLI: `voice-bridge [--config PATH] serve [--overlay] | overlay | session-toggle | end-paragraph | marker | status | tag {prose,comment,thought}`. Simple commands call `send_command` with timeout 15 s; print `"{state} {tag}".trim()` (blank reply prints nothing); on OSError print `voice-bridge: {e}` exit 1; on `ok=false` print error exit 1. `serve --overlay` launches current executable with same `--config` and `overlay`, stderr `"voice-bridge: overlay failed to start: {e}"` on spawn failure, terminate/wait 2 s/kill on exit. Socket unlinked on shutdown.

**Steps:**
- [ ] Fail tests porting `test_config.py`: `defaults_without_config_file`, `toml_overrides_and_tilde`, `niri_config_path_override`, `overlay_binds_override`, `invalid_overlay_binds_rejected` (cases), `socket_fallback_without_xdg_runtime_dir`, `plugin_defaults` (`["helix","hooks","cues"]`), `explicit_empty_plugins_disables_all`, `plugin_and_hook_overrides`, `editor_key_is_ignored` (asserts `editor = "x"` produces no error and no field, `plugins` governs); `test_cli.py`: `status_prints_state_and_tag`, `session_toggle_and_tag_roundtrip`, `connection_error_returns_one`, `serve_overlay_flag_launches_child_with_config`, `overlay_start_failure_does_not_stop_serve`, `stop_overlay_terminates_and_kills_after_timeout`, `startup_aborts_on_plugin_validate_error`.
- [ ] Run `cargo test -p voice-bridge` — fail.
- [ ] Implement config/CLI/serve wiring; plugins list must include `helix` for typing to work (default does).
- [ ] Run tests; commit: `git add native && git commit -m "feat: binary config, CLI and serve wiring"`.

### Task 9: Bundled `plugins/helix.lua`

**Files:**
- Create: `plugins/helix.lua`; modify `native/voice-bridge/src/plugin/loader.rs` (embed); tests under `native/voice-bridge/tests/helix_plugin.rs` using a fake `wtype` script on `PATH`/config `wtype_bin`

**Interfaces:**
- Reads `wtype_bin` (default `wtype`) and `key_delay_ms` (default 25) from `config`.
- Builds steps identical to `helix.py`/`wtype.py`: text → `[wtype, "--", text]`; newline → `Key("Return")`; key+mods → `[wtype, "-M", m..., "-k", name, "-m", m...]`; marker → text `"[M{n}] "` then `Escape`, `Ctrl-s`, text `"i"`; delete → `count` × `BackSpace`.
- `on_ops(ops)`: process in order; coalesce adjacent `append` text (including across ops within the batch and across queued batches while preserving barriers: `marker`, `replace`, `command`, and segment boundary ops flush pending text); `replace{count,text}` emits `count` BackSpaces then text; `marker{number}` emits marker steps; `command{name="jumplist"}` sends `Escape`, `Ctrl-s`, `i` and returns `true`; unknown command returns `false` and logs `unsupported plugin command: {name}`. Uses `host.run` per step with `sleep(key_delay_ms/1000)` between steps; on wtype error calls `host.fail("wtype failed: ...")` (fatal) and returns.
- Testing seam: fake `wtype` appends argv lines to a file so assertions check exact argv order and coalescing; a failing fake exits non-zero.

**Steps:**
- [ ] Fail tests porting `test_helix.py`/`test_wtype.py` intent: `helix_types_text_without_preparation`, `delete_sends_backspaces`, `marker_steps_order`, `jumplist_and_unknown_command` (the `unsupported plugin command: {name}` log line is asserted to come from the plugin), `helix_on_ops_coalesces_text_only_batches` (two appends + marker + append → one wtype text call before marker, one after; queued batch text merges while text pending), `helix_key_delay_between_steps`, `helix_wtype_failure_marks_fatal` (fake non-zero → host.fail observed, no further sends).
- [ ] Run `cargo test -p voice-bridge --test helix_plugin` — fail.
- [ ] Implement plugin; run; commit: `git add plugins/helix.lua native && git commit -m "feat: bundled helix lua plugin"`.

### Task 10: Bundled `plugins/hooks.lua` and `plugins/cues.lua`

**Files:**
- Create: `plugins/hooks.lua`, `plugins/cues.lua`; update embeddings; tests under `native/voice-bridge/tests/{hooks_plugin,cues_plugin}.rs`

**Interfaces:**
- `hooks.lua`: `validate(config)`: rejects unknown event in `config.hooks` with message `unknown hook event: {name!r}` (matching old startup validation). `on_event(event)`: for each command configured for `event.name`, call `host.command_argv(command)` (empty argv → log `"hook command failed: ...: empty hook command"`), then `host.spawn(argv, { stdin = host.json.encode(event), timeout_ms = config.hook_timeout_ms })`; returns nil. `on_job(job, result)`: on `result.error` non-empty → log `"hook command failed: {command}: {error}"`; `result.timed_out` → `"hook command timed out: {command}"`; `result.code ~= 0` → `"hook command failed ({code}): {command}"`; else parse stdout JSON: list of action tables validated exactly like `parse_actions` (`invalid hook action JSON: ...`, `hook actions must be a JSON list`, `each hook action must be an object`, `hook action field 'op' must be a string`, `unknown hook action op: ...`, field type errors) and return actions. Errors are caught inside plugin and logged; never disable hooks.lua on command failures.
- `cues.lua`: reads `player_cmd` (default `["pw-play"]`) and `cue_dir`; tone specs `prose 660/90`, `comment 520/90`, `thought 440/120`, `marker 880/60`, `error 220/220`; generates 44.1 kHz mono 16-bit WAV when missing (pure Lua/LuaJIT-free: write PCM bytes); `on_event`: `session_start` plays current tag if one of prose/comment/thought; `tag` event plays `data.name`; `marker` plays marker; `error` plays error; `on_ops`: marker op also plays marker if not already covered? Spec: existing tones on `session_start`, tag change and `marker`. Play marker on `on_event` marker (input event includes marker for both idle and recording) and error on `on_event` error; never fatal when player fails.

**Steps:**
- [ ] Fail tests (`hooks_plugin.rs`, `cues_plugin.rs`): `hooks_sends_payload_and_returns_actions` (script echoes JSON), `hooks_parse_actions_all_ops` + `hooks_parse_actions_rejects_bad_output` (cases from `test_hooks.py`), `hooks_failures_logged_and_ignored` (nonzero, bad JSON, timeout), `hooks_concurrent_jobs_apply_actions_out_of_order` (two scripts: first sleeps 200 ms, second returns immediately; actions arrive fast-then-slow), `hooks_validate_rejects_unknown_event` (covers old `test_config.py::test_unknown_hook_event_rejected`: startup abort with `unknown hook event: 'nope'`), `hooks_ignores_events_after_close` (dispatcher closed), `cues_writes_expected_wav_shape`, `cues_plays_on_tag_marker_session_start_error`, `cues_unknown_player_failure_swallowed`, `cues_ignores_ops`.
- [ ] Run `cargo test -p voice-bridge --test hooks_plugin --test cues_plugin` — fail.
- [ ] Implement plugins; run; commit: `git add plugins && git commit -m "feat: bundled hooks and cues lua plugins"`.

### Task 11: Integration parity, Python removal, flake and README

**Files:**
- Modify: `tests/integration/test_helix_markers.py` (drive Rust binary via built path/env var, keep assertions), `flake.nix`, `README.md`, `.gitignore`
- Delete: `src/voice_bridge/`, `pyproject.toml`, `uv.lock`, `tests/test_*.py`; keep `tests/conftest.py` and `tests/integration/` if the preserved integration test uses them (check its fixtures before deleting); remove unused conftest only if nothing references it.

**Interfaces:**
- Integration harness starts `voice-bridge serve` or directly feeds the Rust daemon? Keep PTY typing tests: the helper launches the built binary via `VOICE_BRIDGE_BIN` (default `native/target/release/voice-bridge`) and uses the same step semantics (text/key/marker) through `wtype`; marker/newline tests unchanged in outcomes.
- `flake.nix`: expose package `voice-bridge` built with `cargo build --release --manifest-path native/Cargo.toml`; devShell keeps rustc/cargo/cmake/clang/vulkan headers, wtype, pipewire, Wayland dev inputs for overlay; remove Python/uv/GTK Python bindings.
- README rewritten: Rust build, Lua plugin roles/API, bundled plugin docs, config table without `editor`, `plugins` default `["helix","hooks","cues"]`, overlay SCTK/no GTK, no Handy/uv references.
- Full old unit suite parity checked by mapping table (below) before deleting Python tests.

**Steps:**
- [ ] Run the Rust tests from Tasks 1–10 once (`cargo test --manifest-path native/Cargo.toml`) and record results; then run old `uv run pytest` for reference (expect green) and compare each module mapping.
- [ ] Adapt `tests/integration/test_helix_markers.py` to the Rust binary; run `cargo build --release --manifest-path native/Cargo.toml && pytest tests/integration -m integration` (skips without `hx`).
- [ ] Delete Python tree/files listed above, update `flake.nix`, README, `.gitignore`; run `nix flake check`? Not in sandbox; run `cargo build --release --manifest-path native/Cargo.toml` and `cargo test --manifest-path native/Cargo.toml`.
- [ ] Commit: `git add -A && git commit -m "chore: remove python tree, document rust build and lua plugins"`.

### Task 12: Overlay port: niri parser, model, client, SCTK renderer

**Files:**
- Create: `native/voice-bridge/src/overlay/{mod,model,niri,client,render}.rs`; modify `cli.rs`/`main.rs` for `overlay`

**Interfaces:**
- `niri`: `pub fn parse_niri_binds(text: &str) -> Vec<(String, String)>`; `pub fn read_niri_binds(path: &Path) -> Vec<(String, String)>`; ports `_strip_comments` (nested `/* */`, strings), `_read_with_includes` (relative paths, `optional=true`), `_top_level_blocks`, `_spawn_statements`, `_label` (`session-toggle`→`talk`, `tag`→tag, `end-paragraph`→`paragraph`, `marker`→`marker`), `_unwrap_command`/`_shell_command` (`sh -c`/`spawn-sh`), later bind for same key wins.
- `model`: `pub struct OverlaySnapshot { connected: bool, state: String, tag: String, input_level: f32 }`; `QueryReply` serde for `{state,tag,input_level}`; `pub fn snapshot_from_reply(reply: &Value) -> OverlaySnapshot` (malformed → offline; clamp level 0..1, bad → 0); `pub struct ViewState { headline, meter, style }`; `pub fn smooth_meter(current: f32, target: f32, dt: f32) -> f32` (τ 0.08, snap 0.001); `pub fn resolve_overlay_binds(config: &Config) -> Vec<(String,String)>` (explicit `overlay_binds` incl. empty overrides; else niri lookup; else defaults).
- `client`: `pub fn fetch_snapshot(socket_path: &Path, timeout: Duration) -> OverlaySnapshot` using `send_command("status", {})`, offline on connect error.
- `render`: SCTK `wl_layer_shell` layer surface on background layer, size 300×210, empty input region, no keyboard focus, shm buffer; tiny-skia rounded panel/background/border + progress meter; fontdue with embedded OFL font (e.g. a small monospace OFL face) rendering headline, tag, keybinds; poll loop ≈80 ms; `VOICE_BRIDGE_OVERLAY_DEBUG` stderr diagnostics; startup failure prints `voice-bridge: {reason}` and exits 1 (CLI style, no GTK `OverlayUnavailable`).
- `serve --overlay` child process logic already from Task 8; `overlay` subcommand runs renderer.

**Steps:**
- [ ] Fail unit tests (no Wayland needed) porting `test_niri.py`/`test_overlay.py`: `niri_parse_binds_in_order`, `niri_later_bind_wins`, `niri_ignores_non_voice_bridge_and_other_commands`, `niri_reads_includes_and_skips_optional_missing`, `niri_relative_include_and_cycle_guard`, `niri_missing_config_empty`, `overlay_reply_recording_and_idle`, `overlay_malformed_reply_offline`, `overlay_bad_levels_clamped_or_zeroed`, `overlay_smooth_meter_approaches_without_overshoot`, `overlay_smooth_meter_decays_and_snaps`, `overlay_binds_from_niri_vs_explicit_vs_default`, `overlay_fetch_without_daemon_offline`.
- [ ] Run `cargo test -p voice-bridge overlay` — fail.
- [ ] Implement model/niri/client + unit tests; then renderer and `overlay` command; build `cargo build --manifest-path native/Cargo.toml`.
- [ ] Run tests + manual Niri check from README smoke checklist (serve --overlay opens panel, shows state/tag/meter/binds, passes input through); commit: `git add native plugins && git commit -m "feat: sctk software overlay with niri keybind parsing"`.

---

## Detailed Test Assertions (non-obvious cases)

Use these where the test name alone does not pin the expected value; the rest follow the old pytest file named in the task.

**Task 1 formatting:**
- `format_block(" a *b* ", Tag::Thought) == "*a \\*b\\**"`; `format_block("a -- b", Tag::Comment) == "<!-- a - - b -->"`; `format_block("   ", Tag::Prose) == ""`; `format_chunk("hi", Tag::Prose, true) == "hi\n\n"`; `format_chunk("   ", Tag::Prose, false) == ""`.
- `incremental_matches_block_for_every_split`: for each `(tag, text)` in `[(Prose,"hello world"),(Thought,"a *b* c"),(Comment,"x -- y --- z"),(Prose,"  héllo\t wörld  "),(Thought,"α * β")]`, every 0..=len byte-boundary UTF-8 split `let mut f=IncrementalFormatter::new(tag); let s=format!("{}{}", f.feed(&text[..i]), f.feed(&text[i..])) + &f.finish(); assert_eq!(s, format_block(text, tag))`; and char-by-char feeding.
- Comment dash release: `feed("-") == ""`, `feed("x") == " <!-- -x"` after open; `feed("--")` releases `"- -"` exactly when second dash arrives; trailing pending dash flushes as `"-"` before `finish`.

**Task 2 output/markers:**
- `remove_retypes_only_needed_suffix`: thought segment `"hello *x*"` remove 2 → `(delete, retype)` such that `format!("{}", old_emitted_without_deleted + retype)` equals `new_emitted`, and `delete == old_emitted.len() - common_prefix(old, new)`.
- `comment_double_dash_remove`: removing across a held/emitted `- -` leaves raw prefix consistent with a fresh `IncrementalFormatter`; `finish` after remove returns the wrapper suffix only.
- `discard_pending_whitespace_trims_raw_for_later_remove/replace`: raw becomes `rstrip`ed so a subsequent remove does not resurrect held spaces.
- Marker line exact: `- [M1] 2026-12-30 12:34:56 [thought] — hello world\n`; empty/whitespace text → `(no utterance)`; header written once `# voice-bridge markers\n\n`; scan ignores lines not matching `^- \[M(\d+)\] ` and sets next = max+1.
- Timeline JSON: token sample 8000 → `t0_ms: 500.0`; `None` sample → `t0_ms: null`; events keep `data` fields.

**Task 4 capture/STT/server:**
- `command()` equals `["pw-record","--raw","--format","f32","--rate","16000","--channels","1","--latency","20ms", (optional "--target", t), "-"]`.
- `frame_samples` slices only whole 4-byte samples, clamps to frame bounds; empty slice when outside.
- `frame_level`: all-zero → 0.0; RMS -60 dBFS → 0.0; RMS -6 dBFS → 1.0; values clamped; odd trailing bytes ignored.
- Failing STT: non-JSON line → `on_error` called once with message containing `bad stt event`; exit without shutdown → `stt worker exited`; `error` event message defaults to `stt worker error` when field absent.
- Server: two concurrent requests do not interleave; a client that disconnects before reading does not crash handler; stale socket file replaced; permissions `0o600`; request without newline until EOF replies once.

**Task 7 daemon:**
- `committed_typed_once_final_adds_suffix`: sequence update committed `"hello "` (types `hello `), final `"hello world"` → types `"world"`, then separator `" "` for non-paragraph; sink receives `Append{segment:Some(id),text:"hello "}`, then `Append{segment:Some(id),text:"world"}`, then `Append{segment:Some(id),text:" "}`.
- `tag_switch_types_old_and_new_wrappers`: start prose, update `"hello "`, tag thought at sample 16000, final `"hello world"` with next_tag thought → append `"hello world "` (incl. wrapper close), then new segment opens with tag thought and begin stream at sample 16000; no `session_stop`.
- `end_paragraph_types_break_and_continues_prose`: boundary `next_tag="prose", paragraph_end=true`; final appends `"\n\n"` after closed block; recording continues.
- `marker_writes_after_text_then_continues`: pending marker boundary flushes text, then `Marker` op `{number}`, then log line; tag unchanged; a marker immediately after a tag boundary is queued in `pending_boundaries` and processed after the tag boundary.
- `marker_while_idle_writes_immediately`: state idle, `Marker` op + marker log `(no utterance)` using current tag, reply includes `marker: n`.
- `final_revision_closes_wrapper_without_repair`: committed `"hello"`, final `"hello world"` is normal suffix; revision case is final not starting with `raw_fed.trim()` → emits `error{source="stt-final"}`, appends nothing new except wrapper close `finish()`, logs the exact revision line, session still ends normally.
- `final_may_drop_committed_trailing_space`: raw_fed `"hello "` (stable `hello`), final `"hello"` → discard pending whitespace, delta empty; finish closes wrapper; no repair.
- `final_suffix_supplies_internal_space_after_committed_space`: raw_fed `"hello "` stable `hello`, final `"hello world"` → delta `" world"`, typed `"world"` after leading held space? Assert output equals `format_block("hello world", tag)` split by appended ops.
- `fatal_plugin_failure_stops_session_and_emits_error`: recording with open segment → `fatal_plugin_failure("wtype failed")`; capture stopped, state idle, tag prose, wrapper closed via append, one event `error` with `{message:"wtype failed", source:"plugin"}`, server/commands still answer status.
- `worker_start_failure_blocks_session`: `session_toggle` catches the start failure through `_fail`-equivalent: reply `{ok:false, error:"<message>"}`, state idle, log `"error: <message>"`, emit `error{source:"stt"}`; the server keeps serving; the next `session_toggle` logs `"restarting stt worker after: <prev>"` and calls the factory again.
- Actions: `final_result_tokens_before_its_actions`: transformer flush returns tokens + actions; tokens' output is appended before actions execute; `final_append_action_applies_before_finish_and_separator` order `[token output, action output, wrapper close, separator]`; remove/replace beyond open segment or on closed/idle logs `plugin {kind} action ignored: ...` and no ops; actions while idle append raw text immediately (`OutputOp::Append{segment: None, text}`).
- `command_action_dispatches_op`: `Action::Command{name:"jumplist"}` → sink receives `OutputOp::Command`; core does not call consumers directly and does not decide handled.
- Audio barrier: audio after boundary sample is queued and sent to new segment only after old final + `begin`; `MAX_UNSENT_FRAMES` exceeded → error `"more than 30 s of audio is waiting for segment finals; stopping"`.
- `timeline_records_original_tokens_before_plugins`: timeline tokens are the TokenBuilder outputs before transformers; event payloads include the triggering event itself.

**Task 8 config/CLI:**
- Defaults as README table; `plugins` absent → `["helix","hooks","cues"]`; `plugins = []` → empty; `editor = "x"` in TOML ignored (no error, no field) and `plugins` list governs. Path keys expand `~`; `capture_target = ""`/none → `None`; `overlay_binds` requires non-empty trimmed `keys` and `label`, else the exact two error strings; `stt_stream_mode` in `cache_aware|buffered`; `stt_backend` in `auto|cpu|vulkan`; ints parsed; bools parsed.
- `test_hook_commands_are_gone`: CLI has no `hook`/`install-hook` subcommand; unknown subcommand exits non-zero with usage on stderr.
- CLI simple command output: status `recording thought\n`; tag updates; daemon unreachable prints `voice-bridge: <os error>` to stderr exit 1; `overlay` subcommand with no Wayland prints `voice-bridge: ...` exit 1.
- `serve_overlay_flag_launches_child_with_config`: child argv is `[current_exe, "--config", <path if given>, "overlay"]`; spawn failure logs `voice-bridge: overlay failed to start: ...` and serve continues; stop terminates then kills after 2 s; exited child left alone.
- `startup_aborts_on_plugin_validate_error`: plugin with `validate` error → process exits non-zero before socket bind, stderr contains plugin name and message.

**Task 9 helix.lua:**
- `helix_types_text_without_preparation`: ops append `"hi\nthere"` → fake wtype argv sequence `["--","hi"]`, `["-k","Return"]`, `["--","there"]`; no Escape/insert reset.
- Marker: `["--","[M1] "]`, `["-k","Escape"]`, `["-M","ctrl","-k","s","-m","ctrl"]`, `["--","i"]`.
- Delete 2: two `["-k","BackSpace"]`; delete 0 → no calls.
- `helix_key_delay_between_steps`: with `key_delay_ms=40`, fake wtype logs timestamps ≥ ~35 ms between successive calls, none after the last.
- `helix_on_ops_coalesces_text_only_batches`: ops `[append "a ", append "b", marker 1, append "c", replace 1 ""]` → text argv `["--","a b"]`, then marker sequence including `[M1] `, then `["--","c"]`, then one BackSpace; a second batch arriving while text is still pending merges before any marker is processed (if marker already pending, do not merge across it).
- `helix_wtype_failure_marks_fatal`: fake exits 1 on second call → host `fail` invoked with message containing `wtype`, subsequent ops not sent.

**Task 10 hooks/cues:**
- Hook action parse cases: each valid op maps to the exact `Action` variant; bad JSON → message starting `invalid hook action JSON:`; non-list → `hook actions must be a JSON list`; item non-object → `each hook action must be an object`; bool count → error; negative count → error; missing/incorrect string → error; unknown op → error. Failure path logs only, returns no actions.
- `hooks_concurrent_jobs_apply_actions_out_of_order`: slow script (append `"slow"` after 300 ms) and fast script (append `"fast"`) on same event; dispatcher records `"fast"` actions applied before `"slow"`.
- Timeout: script sleeping beyond `timeout_ms` → log `hook command timed out: {command}`, no actions, plugin still enabled for next event.
- Unknown event validation message mirrors `unknown hook event: 'nope'` and aborts startup.
- Cues: WAV header 44 bytes, mono, 16-bit, 44100 Hz, frame count `44100 * ms / 1000`, amplitude ~6553; file written only if absent; `player_cmd` + path invoked with `check=false`-like ignore failure; unknown cue name not passed from events; event mapping `session_start`→current tag, `tag`→`data.name`, `marker`→`marker`, `error`→`error`; no duplicate marker tone when marker event and marker op both arrive.

**Task 12 overlay:**
- `parse_niri_binds` order matches file order; duplicate key later wins; binds outside `binds {}` or commands not `voice-bridge`/`spawn` labels ignored; `spawn-sh` shell strings unwrapped for the same labels; `tag` only prose/comment/thought; default fallback list in order `Mod+Alt+V talk`, `Mod+Alt+1 prose`, `Mod+Alt+2 comment`, `Mod+Alt+3 thought`, `Mod+Alt+Return paragraph`, `Mod+Alt+M marker`.
- `read_niri_binds`: includes resolved relative to including file; missing non-optional file skipped without error; optional missing skipped; cycles do nothing; comments stripped respecting strings and nested block comments; missing top file → empty vec.
- Overlay reply: `{"ok":true,"state":"recording","tag":"thought","input_level":0.5}` → connected recording/thought/0.5; missing/invalid `ok` or non-object → offline (connected=false); level `"x"`/NaN → 0, <0 → 0, >1 → 1; idle reply shows idle and meter 0.
- Smooth meter: target above current approaches without overshoot; decays toward zero; distance ≤ 0.001 snaps to target.
- `fetch_snapshot` with no socket → offline snapshot; timeout 1 s.

---

## Old Test Module → Rust Test Mapping

| Old pytest module | Owning task | Rust location / tests |
|---|---|---|
| `test_formatting.py` | 1 | `core/src/formatting.rs` |
| `test_tokens.py`, `test_timeline.py`, `test_output.py`, `test_markers.py` | 2 | `core/src/{tokens,timeline,output,markers}.rs` |
| `test_pipeline.py` | 3 | `core/src/pipeline.rs`, `stream.rs` |
| `test_capture.py`, `test_stt.py`, `test_server.py` | 4 | `core/src/{capture,stt,server}.rs` |
| `test_plugins.py` | 5 | Lua loader/transform tests in `binary/src/plugin/{loader,transform}.rs` (loader cases; Python import/dataclass cases N/A) |
| `test_plugins.py` consumer/dispatch intent | 6 | `binary/src/plugin/dispatch.rs` |
| `test_daemon.py` | 7 | `core/src/daemon.rs` tests |
| `test_config.py`, `test_cli.py` | 8 | `binary/src/{config,cli}.rs`; startup validation in serve tests |
| `test_helix.py`, `test_wtype.py` | 9 | `binary/tests/helix_plugin.rs` with fake wtype |
| `test_hooks.py`, `test_cues.py` | 10 | `binary/tests/{hooks_plugin,cues_plugin}.rs` |
| `test_niri.py`, `test_overlay.py` | 12 | `binary/src/overlay/{niri,model,client}.rs` |
| `integration/test_helix_markers.py` | 11 | kept, adapted to Rust binary |

## Verification Summary

- After each task: `cargo test --manifest-path native/Cargo.toml -p voice-bridge-core` or `-p voice-bridge` (or the named `--test` target) and commit.
- Final: `cargo test --manifest-path native/Cargo.toml`; `cargo build --release --manifest-path native/Cargo.toml`; `pytest tests/integration -m integration` when `hx` is on PATH; manual Niri overlay check.
