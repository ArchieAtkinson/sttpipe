# Input providers and Helix paste integration — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace synthetic-keystroke typing for Helix with a focus-routed bracketed paste through Zellij, behind pluggable context providers and input backends so editors, compositors, and terminals can be swapped without core changes.

**Architecture:** Two new daemon services (`context`, `input`) sit beside the existing `typing` service. Context providers report the focused window/pane; input backends send text/keys. A route resolver maps the current context to a target descriptor. The `helix` plugin becomes a thin policy consumer that claims Helix targets; `dictation` keeps the generic `wtype` path. All three extension axes (editor plugin, context provider, input backend) are config- or Lua-registerable.

**Tech Stack:** Rust (edition per `native/Cargo.toml`), Lua 5.4 via `mlua`, `serde_json`, `toml`. Subprocess calls to `niri`, `zellij`, `wtype`. Tests via `cargo test`.

**Spec:** `/home/archie/.opencode/plan/2027-01-02-input-providers-design.md`

## Global Constraints

- Reuse existing patterns: provider setters in `native/sttpipe-plugin/src/host/mod.rs` (`set_speech_provider` at `:230`), provider storage in `host/shared.rs` (`:337-353`), service wiring in `native/sttpipe/src/cli/serve.rs:44-97`, capability list in `host/mod.rs:30-47`.
- Config keys are optional; defaults (`focus.provider = "none"`, `input.backend = "wtype"`) reproduce today's behaviour.
- `vb.typing.text`/`vb.key` must keep working unchanged (Lua plugin API v2).
- No new runtime dependencies; Niri is queried through `niri msg` subprocesses.
- Typing path must not block; consumer callbacks run on serial workers.
- Linux/Wayland first; macOS `wtype_bin = "sttpipe-type"` path unchanged.
- Consult `v1-plugin-api-freeze.md` before changing `CAPABILITIES` or `api_version`.

## Review Focus

These are the inputs the spec implies but no task's happy path exercises. Each line names its owning task.

1. Several Zellij sessions exist, or none — the daemon must not paste into the wrong session; it must error clearly or require config. (Task 6)
2. Niri is absent or its socket is unreachable — the context provider must degrade to `generic`, not stall or fail typing. (Task 3)
3. Text containing newlines — it must arrive as one bracketed paste, not be split into `Return` keystrokes as `add_text_steps` does today. (Task 6)
4. Text containing the bracketed-paste end marker `\x1b[201~` or other control bytes — it must not break out of the paste. (Task 6)
5. A context that matches no `[[route]]` — it must fall through to the default backend without error. (Task 8)

---

### Task 1: Config surface

**Files:**
- Modify: `native/sttpipe-toolkit/src/config/mod.rs` (struct `Config` `:33-61`, `config_view` `:74-123`)
- Modify: `native/sttpipe-toolkit/src/config/load.rs` (`default_config` `:117-167`, parsing after `:246`)
- Test: `native/sttpipe-toolkit/src/config/load_tests.rs`

**Interfaces:**
- Produces: `pub struct FocusConfig { pub provider: String, pub query: Option<Vec<String>> }`; `pub struct InputConfig { pub backend: String, pub text: Option<Vec<String>>, pub key: Option<Vec<String>> }`; `pub struct RouteConfig { pub when: serde_json::Map<String, JsonValue>, pub backend: String, pub session: Option<String>, pub pane: Option<String> }`.
- Produces: fields `Config { pub focus: FocusConfig, pub input: InputConfig, pub routes: Vec<RouteConfig> }`; `config_view` gains top-level keys `"focus"`, `"input"`, `"routes"`.
- Defaults: `focus.provider = "none"`, `input.backend = "wtype"`, `routes = []`.

- [ ] **Step 1: Write failing tests** in `load_tests.rs`: `defaults_are_generic_and_wtype` (asserts `config.focus.provider == "none"`, `config.input.backend == "wtype"`, `config.routes.is_empty()`), and `parses_focus_input_routes` (a TOML body with `[focus] provider="niri"`, `[input] backend="zellij"`, `[[route]] when.title="hx" backend="zellij" session="dev"` → asserts each parsed field and that `config_view` exposes `focus`, `input`, `routes`).
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-toolkit config::load_tests` — expect FAIL (fields do not exist).
- [ ] **Step 3: Implement** the three structs, the `Config` fields with defaults in `default_config`, TOML parsing (`[focus]`, `[input]`, `[[route]]`), and the `config_view` additions. Reject unknown `provider`/`backend` values with `ConfigError`.
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git add native/sttpipe-toolkit/src/config && git commit -m "feat(config): add focus, input and route settings"`.

---

### Task 2: Context service (trait, `none` and `command` providers, Lua surface)

**Files:**
- Create: `native/sttpipe-plugin/src/host/context.rs`
- Modify: `native/sttpipe-plugin/src/host/mod.rs` (`CAPABILITIES` `:30-47`; add setter near `:230`; `mod`/`pub use`)
- Modify: `native/sttpipe-plugin/src/host/shared.rs` (store + accessor, mirroring `speech` `:337-353`)
- Modify: `native/sttpipe-plugin/src/host/lua.rs` (add `vb.context` table, pattern of `speech` `:282-319`)
- Modify: `native/sttpipe/src/cli/serve.rs` (build provider, `set_context_provider`, wiring in `build_plugins` `:57-75`)
- Test: `native/sttpipe-plugin/src/host/lua_tests.rs`

**Interfaces:**
- Consumes: `Config.focus` from Task 1.
- Produces: `pub trait ContextProvider: Send + Sync { fn name(&self) -> &str; fn snapshot(&self) -> JsonValue; }`; `pub type ContextProviderRef = Arc<dyn ContextProvider>;`; `NoneProvider` and `CommandProvider { query: Vec<String> }`.
- Produces: `LuaHost::set_context_provider(&self, provider: ContextProviderRef)`.
- Produces (Lua): `vb.context.snapshot()` → table with at least `kind` (`"generic"` for `none`); `vb.context.provider` → provider name.

- [ ] **Step 1: Write failing test** in `lua_tests.rs`: `context_snapshot_default_is_generic` — build a host with a `NoneProvider`, eval `return require("sttpipe").context.snapshot().kind`, assert `"generic"`.
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin context_snapshot_default_is_generic` — expect FAIL.
- [ ] **Step 3: Implement** the trait and both providers (`CommandProvider` runs `query` via the existing process runner in `host/process.rs` and parses stdout as JSON, mapping common fields to `{app_id,title,pid,kind}`), the setter/storage, the wiring, and the `vb.context` Lua table. Add `"context"` to `CAPABILITIES`.
- [ ] **Step 4: Run** the same command — expect PASS. Also run `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin` to confirm no regression.
- [ ] **Step 5: Commit** `git commit -am "feat(plugin): add context service with none and command providers"`.

---

### Task 3: Niri context preset

**Files:**
- Modify: `native/sttpipe-plugin/src/host/context.rs` (add `NiriProvider`)
- Test: `native/sttpipe-plugin/src/host/lua_tests.rs` (fake `niri` script harness reused from the fake-wtype helper in `native/sttpipe/tests/helix_plugin.rs:74-…`)

**Interfaces:**
- Consumes: `ContextProvider` (Task 2).
- Produces: `NiriProvider::new(program: String)`; `snapshot()` returns the last context parsed from `niri msg --json focused-window` (`{id,app_id,title,pid}` → `kind = "terminal"` when `app_id` is set, else `"generic"`); a background thread runs `niri msg --json event-stream`, updating the cached snapshot on `WindowFocusChanged`.

- [ ] **Step 1: Write failing tests**: `niri_provider_parses_focused_window` (fake `niri` prints a fixed JSON window → `snapshot().app_id` and `kind` match) and `niri_absent_degrades_to_generic` (fake `niri` exits non-zero → `snapshot().kind == "generic"`, no panic, no hang). (Review Focus 2)
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin niri_` — expect FAIL.
- [ ] **Step 3: Implement** `NiriProvider` with a snapshot cache and a watcher thread that reconnects on stream exit; failures leave the cache at `generic`.
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(plugin): add niri context provider preset"`.

---

### Task 4: Input service and wtype backend (absorbs `typing`)

**Files:**
- Create: `native/sttpipe-plugin/src/host/input.rs`
- Modify: `native/sttpipe-plugin/src/host/lua.rs` (`typing` table `:321-374`; add `vb.input`)
- Modify: `native/sttpipe-plugin/src/host/mod.rs` (`CAPABILITIES`; setter), `host/shared.rs` (store `InputService`)
- Modify: `native/sttpipe/src/cli/serve.rs` (build service, wire into each host, `:57-75`)
- Test: `native/sttpipe-plugin/src/host/lua_tests.rs`; regression: `native/sttpipe/tests/helix_plugin.rs`

**Interfaces:**
- Consumes: `Config.input` (Task 1), `Config.wtype_bin`.
- Produces: `pub trait InputBackend: Send + Sync { fn name(&self) -> &str; fn text(&self, target: &JsonValue, text: &str) -> Result<(), String>; fn key(&self, target: &JsonValue, name: &str, mods: &[String]) -> Result<(), String>; }`
- Produces: `pub struct InputService { default: String, backends: BTreeMap<String, Arc<dyn InputBackend>> }` with `send_text(&self, target: Option<&JsonValue>, text: &str) -> JsonValue` and `send_key(...) -> JsonValue` returning `{ok,error}`; `WtypeBackend { argv: Vec<String> }` holding the current `wtype` argv logic (`lua.rs:321-373`).
- Produces (Lua): `vb.input.text(target, text)`, `vb.input.key(target, name, mods?)`; `vb.typing.text/key` become aliases delegating to the `wtype` backend.

- [ ] **Step 1: Write failing tests**: `input_service_wtype_records_argv` (fake wtype records argv; `vb.input.text(nil, "hi")` produces `wtype -- hi`) and `input_wtype_missing_reports_error` (fake wtype exits 1 → `{ok=false, error=…}`, not a Lua error). (Review Focus 5)
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin input_` — expect FAIL.
- [ ] **Step 3: Implement** `input.rs`, move the wtype argv construction into `WtypeBackend`, wire the service, expose `vb.input`, and make `vb.typing` delegate. Add `"input"` to `CAPABILITIES`.
- [ ] **Step 4: Run** the same command, then `cargo test --manifest-path native/Cargo.toml -p sttpipe --test helix_plugin` — expect PASS (unchanged behaviour).
- [ ] **Step 5: Commit** `git commit -am "feat(plugin): add input service with wtype backend"`.

---

### Task 5: Command input backend

**Files:**
- Modify: `native/sttpipe-plugin/src/host/input.rs`
- Test: `native/sttpipe-plugin/src/host/lua_tests.rs`

**Interfaces:**
- Consumes: `InputBackend` (Task 4), `Config.input.text`/`key` (Task 1).
- Produces: `CommandBackend { text_argv: Vec<String>, key_argv: Vec<String> }`; `text` appends the text after `text_argv`; `key` appends the key name and modifier flags after `key_argv` in a documented order (`mods… name`).

- [ ] **Step 1: Write failing test** `command_backend_appends_args` — a fake script records argv; configure `text = ["my-send","--"]`, call `vb.input.text(nil,"x")`, assert argv `["my-send","--","x"]`.
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin command_backend` — expect FAIL.
- [ ] **Step 3: Implement** `CommandBackend` and select it when `input.backend == "command"`.
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(plugin): add command input backend"`.

---

### Task 6: Zellij input backend

**Files:**
- Modify: `native/sttpipe-plugin/src/host/input.rs`
- Test: `native/sttpipe-plugin/src/host/lua_tests.rs` (fake `zellij` script that records argv and answers `list-panes`)

**Interfaces:**
- Consumes: `InputBackend` (Task 4).
- Produces: `ZellijBackend { program: String, session: Option<String> }`; resolves the target pane from `list-panes --json --all` (the `is_focused && !is_plugin && is_selectable` terminal pane, else the route's pinned `pane`); `text` runs `… action paste --pane-id <pane> <text>`; `key` runs `… action send-keys --pane-id <pane> <key tokens>`; `--session <S>` is included when `session` is set.

- [ ] **Step 1: Write failing tests**: `zellij_text_uses_paste_to_focused_pane` (asserts argv contains `action paste --pane-id terminal_2 -- <text>`); `zellij_multiline_text_is_one_paste` (text `"a\nb"` → one `paste` call, no `send-keys Return`; Review Focus 3); `zellij_paste_marker_is_passed_through` (text containing `\x1b[201~` reaches the `paste` arg unchanged; Review Focus 4); `zellij_requires_session_when_ambiguous` (two sessions and no configured `session` → `{ok=false, error=…}`; Review Focus 1); `zellij_single_session_is_auto_selected`.
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin zellij_` — expect FAIL.
- [ ] **Step 3: Implement** `ZellijBackend`, including `zellij list-sessions -s` session resolution (auto when exactly one, error when several and unpinned) and pane resolution.
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(plugin): add zellij input backend"`.

---

### Task 7: Lua-registered providers and backends

**Files:**
- Modify: `native/sttpipe-plugin/src/host/lua.rs` (add `vb.context.register`, `vb.input.register`)
- Modify: `native/sttpipe-plugin/src/host/context.rs`, `host/input.rs` (registration stores)
- Test: `native/sttpipe-plugin/src/host/lua_tests.rs`

**Interfaces:**
- Consumes: `ContextProvider`, `InputBackend`, `InputService`.
- Produces: `vb.context.register(name, { snapshot = function() return tbl end })` registers a `LuaContextProvider`; `vb.input.register(name, { text = function(target, text) end, key = function(target, name, mods) end })` registers a `LuaInputBackend`. Both return `true`; a duplicate name logs and returns `false`. Registration is available to consumer-role plugins.

- [ ] **Step 1: Write failing tests**: `lua_context_provider_registers_and_snapshots` (register a provider returning `{kind="x"}`, assert `vb.context.snapshot().kind == "x"`) and `lua_input_backend_registers_and_sends` (register a backend that records calls in `kv`, call `vb.input.text`, assert the record).
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin register` — expect FAIL.
- [ ] **Step 3: Implement** both registration functions and the Lua-backed wrappers, keeping the same `{ok,error}` result shape.
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(plugin): allow plugins to register context providers and input backends"`.

---

### Task 8: Route resolver

**Files:**
- Modify: `native/sttpipe-plugin/src/host/context.rs` (or new `host/routes.rs`)
- Modify: `native/sttpipe-plugin/src/host/lua.rs` (add `vb.target`)
- Modify: `native/sttpipe/src/cli/serve.rs` (wire routes + default backend)
- Test: `native/sttpipe-plugin/src/host/lua_tests.rs`

**Interfaces:**
- Consumes: `Config.routes`, `Config.input.backend` (Task 1), `ContextProvider` (Task 2/3), `InputService` (Task 4).
- Produces: `pub fn resolve(routes: &[RouteConfig], default_backend: &str, context: &JsonValue) -> JsonValue` returning `{ backend, session?, pane?, kind }`; a route matches when every `when` entry's string value matches the corresponding context field as a regex. No match → `{ backend: <default>, kind: "generic" }`.
- Produces (Lua): `vb.target()` → the resolved descriptor for the current context snapshot.

- [ ] **Step 1: Write failing tests**: `route_matches_title_to_backend` (context `{title:"hx main.rs"}` + route `when.title="hx"` → `backend="zellij"`, `kind` from route) and `unmatched_context_falls_back_to_default` (no route matches → `backend` is the configured default; Review Focus 5).
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe-plugin route_` — expect FAIL.
- [ ] **Step 3: Implement** `resolve`, the `vb.target` table, and wiring.
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(plugin): add route resolver and vb.target"`.

---

### Task 9: Rework `helix.lua` as a thin policy consumer

**Files:**
- Modify: `plugins/helix.lua`
- Test: `native/sttpipe/tests/helix_plugin.rs`

**Interfaces:**
- Consumes: `vb.target`, `vb.input`, `vb.context`.
- Produces: unchanged plugin contract `{ commands = { "jumplist", "type_marker" }, requires = { "context", "input" }, on_ops, on_command }`. `on_ops` yields (returns) when `vb.target().kind ~= "helix"`; otherwise coalesces `append`, sends `text` via `vb.input.text(target, …)`, sends the marker/jumplist key steps via `vb.input.key(target, …)`, and handles `remove`/`replace` with `BackSpace` keys. Text is no longer split on `\n` (paste preserves newlines).

- [ ] **Step 1: Write failing tests** (env: `focus.provider = "command"` with a fake that reports a Helix title, `input.backend = "zellij"`): `helix_pastes_committed_text` (append op → one `zellij … paste` invocation carrying the full text incl. newline); `helix_yields_for_generic_target` (generic context → no zellij invocation); `helix_marker_sends_keys` (type_marker command → `send-keys` with `Esc`, `ctrl s`, text `i`).
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe --test helix_plugin` — expect FAIL.
- [ ] **Step 3: Implement** the reworked `helix.lua`; delete `add_text_steps`' newline-to-`Return` splitting.
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(plugins): route helix output through context and input services"`.

---

### Task 10: Make the generic `wtype` consumer yield to Helix

**Files:**
- Create or modify: the generic typing consumer (move today's generic typing out of `helix.lua`; if none exists, add `plugins/typing.lua` as a consumer)
- Modify: `native/sttpipe-toolkit/src/config/mod.rs` (`DEFAULT_PLUGINS` `:24-25`) if a plugin is added
- Test: `native/sttpipe/tests/` (mirroring `helix_plugin.rs`)

**Interfaces:**
- Consumes: `vb.target`, `vb.input`.
- Produces: a consumer that, on each op, sends via `vb.input.text(target, …)`/`key` for targets whose `kind ~= "helix"`, and does nothing when `vb.target().kind == "helix"` (Helix owns it). This is the sole owner of the `wtype` path.

- [ ] **Step 1: Write failing tests**: `generic_consumer_types_via_wtype` (generic context → wtype invocation) and `generic_consumer_yields_to_helix` (Helix context → no wtype invocation).
- [ ] **Step 2: Run** `cargo test --manifest-path native/Cargo.toml -p sttpipe` — expect the two new tests FAIL.
- [ ] **Step 3: Implement** the generic consumer and register it in the default plugin set (before `helix`).
- [ ] **Step 4: Run** the same command — expect PASS.
- [ ] **Step 5: Commit** `git commit -am "feat(plugins): generic wtype consumer yields to helix targets"`.

---

### Task 11: Documentation and capability reference

**Files:**
- Modify: `docs/api.md` (services table `:31`, `requires` capability list `:74`, bundled plugins `:86-99`, `api_version`/features `:11-13`)
- Modify: `docs/configuration.md` (config keys)
- Modify: `README.md` (plugins table; note the focus-aware Helix paste)
- Modify: `docs/troubleshooting.md` (new failure modes: multiple Zellij sessions, Niri absent)

**Interfaces:** none (documentation only).

- [ ] **Step 1: Update** `docs/api.md` to document `vb.context`, `vb.input`, `vb.target`, `vb.context.register`, `vb.input.register`, the `context`/`input` capabilities, and the route/target descriptor shape; bump `api_version` only if `v1-plugin-api-freeze.md` requires it.
- [ ] **Step 2: Update** `docs/configuration.md` with `[focus]`, `[input]`, and `[[route]]`, and `README.md`/`docs/troubleshooting.md` with the new behaviour and failure modes.
- [ ] **Step 3: Verify** docs render: `just` targets that lint docs if present, otherwise a manual read; confirm every new key and service name appears.
- [ ] **Step 4: Commit** `git commit -am "docs: document context, input and routing"`.

---

## Self-review notes

- Spec coverage: three axes → Tasks 2/3 (context), 4/5/6 (input), 9/10 (editor policy); extension points → Tasks 5/6/7 (config/command/Lua); backward compatibility → Task 4 (typing alias) and Task 11 (versioning); routing/takeover → Tasks 8/9/10.
- Type consistency: `ContextProvider`, `InputBackend`, `InputService`, `FocusConfig`, `InputConfig`, `RouteConfig`, `resolve`, `vb.context`/`vb.input`/`vb.target` are used identically across tasks.
- Review Focus items 1-5 are each pinned to a test in Tasks 6, 3, 6, 6, 8 respectively.
