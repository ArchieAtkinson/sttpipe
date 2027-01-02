# Keybind Declarations and Leader Palette Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let Lua plugins declare keybinds and add a `sttpipe leader` surface that lists them and runs the chosen one, without disturbing the existing compositor-bound workflow.

**Architecture:** Plugins gain a `keybinds` v2 declaration (a tree of nodes), parsed at load and aggregated by the loader. The daemon exposes the aggregated tree on a new `keybinds` socket query. A new `sttpipe leader` subcommand is its own short-lived process: it queries `keybinds`, draws a palette via new pure `sttpipe-overlay` code, opens a layer surface with `KeyboardInteractivity::Exclusive`, reads one key, and dispatches the mapped `command`/`trigger` over the socket.

**Tech Stack:** Rust; `mlua` (Lua 5.4 plugin host), `serde_json`, `smithay-client-toolkit` 0.19 (add `xkbcommon` feature), `wayland-client` 0.31, `tiny_skia`.

**Spec:** `docs/superpowers/specs/2027-01-02-keybinds-leader-design.md`

## Global Constraints

- API v2 is additive only: adding the `keybinds` declaration and the `keybinds` feature flag must keep every existing v2 plugin loading. No existing callback, action, event, display field or declaration changes meaning.
- A malformed `keybinds` declaration fails that plugin's load with `plugin <name> failed: <error>` and the plugin is skipped (matching `commands`/`events`).
- `sttpipe-overlay` stays pure: no Wayland, no Lua, no socket. All leader Wayland/socket code lives in the `sttpipe` binary.
- The leader surface uses layer `Layer::Overlay`, namespace `"sttpipe-leader"`, `KeyboardInteractivity::Exclusive`.
- Key names are single canonical lowercase tokens: printable characters as the lowercase character (`a`, `1`), and the named keys `enter`, `space`, `tab`. `escape` is reserved and never bindable.
- The `keybinds` query reply shape is exactly `{"ok":true,"plugins":[{"plugin":"<name>","binds":[<node>...]}, ...]}` where a leaf node is `{"key":..,"label":?,"command":..,"args":?}` or `{...,"trigger":..}`, and a group node is `{"key":..,"label":?,"children":[...]}`. Plugins that declare no keybinds are omitted.
- The leader dispatch uses the existing CLI socket requests only; it never mutates session state directly.

## Review Focus

- Two plugins declaring the same top-level key: both must be shown in the palette, and dispatch must be deterministic (first plugin in load order wins) with a log line — never a silent shadow. (Task 4)
- A plugin declaring `key = "escape"`: it must be skipped at parse (cancel stays reserved), never bound. (Task 4)
- A modifier-only, dead-key or non-character keypress while the leader is up: ignored, the surface stays open until the timeout, no panic and no accidental dispatch. (Task 4)
- A palette taller or wider than the output: clamped to the output, never panicking or drawing out of bounds. (Task 3)
- Starting `sttpipe leader` with the daemon socket down, or with zero declared keybinds: clean message and non-zero exit, no hang. (Task 4 and Task 5)

---

### Task 1: Plugin `keybinds` declaration

**Files:**
- Create: `native/sttpipe-plugin/src/loader/keybinds.rs`
- Modify: `native/sttpipe-plugin/src/loader/mod.rs` (module decl; `EvaluatedPlugin` and `LoadedPlugin` fields; wiring in `evaluate_plugin` and `load_plugin`/`load_plugins`)
- Modify: `native/sttpipe-plugin/src/loader/roles.rs` (`LoadedPlugin` struct at :11-19)
- Modify: `native/sttpipe-plugin/src/host/lua.rs:24-34` (feature flag)
- Test: tests inside `loader/keybinds.rs` and `loader/mod.rs`

**Interfaces:**
- Produces:
  - `pub enum KeybindAction { Command { name: String, args: Option<serde_json::Value> }, Trigger { name: String, args: Option<serde_json::Value> } }`
  - `pub struct KeybindNode { pub key: String, pub label: Option<String>, pub action: Option<KeybindAction>, pub children: Option<Vec<KeybindNode>> }`
  - `pub fn parse_keybinds(table: &mlua::Table) -> Result<Option<Vec<KeybindNode>>, String>`
  - `impl KeybindNode { pub fn to_json(&self) -> serde_json::Value }` producing the wire node shape from Global Constraints (omit `label`/`args` when `None`).
- Consumes: the loader pattern `parse_string_list` (`loader/roles.rs:90-129`) and `lua.from_value` (`mlua::LuaSerdeExt`) for `args`.

- [ ] **Step 1: Write failing tests in `loader/keybinds.rs`**

```rust
#[test]
fn keybinds_declaration_parses_into_a_tree() { /* command leaf, grouped children, trigger leaf, args */ }
#[test]
fn malformed_keybind_node_fails() { /* missing key, two of command/trigger/children, both key and children */ }
#[test]
fn duplicate_key_within_a_level_fails() { /* two nodes with key "m" in the same list */ }
#[test]
fn keybind_node_serializes_to_the_wire_shape() { /* to_json of each leaf/group */ }
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p sttpipe-plugin --manifest-path native/Cargo.toml keybinds`
Expected: FAIL — `parse_keybinds` not defined.

- [ ] **Step 3: Implement `parse_keybinds`, `KeybindNode`, `KeybindAction` in `loader/keybinds.rs`**

Mirror `parse_string_list` for the contiguous-level check; require exactly one of `command`/`trigger`/`children`; convert `args` with `lua.from_value(value)`; reject a duplicate `key` within a level. `to_json` builds the object by hand so the wire shape is exact.

- [ ] **Step 4: Wire into the loader**

Add `keybinds: Option<Vec<KeybindNode>>` to `EvaluatedPlugin` (`loader/mod.rs:32-39`) and `LoadedPlugin` (`loader/roles.rs:11-19`); parse it in `evaluate_plugin` (`loader/mod.rs:54-56`); thread it through `load_plugin`/`load_plugins` (`loader/mod.rs:98-106`, `189-197`, `235-243`). A parse error becomes `LoadError::Plugin(String)`, so the existing skip/log path applies.

- [ ] **Step 5: Add the feature flag**

In `host/lua.rs:24-34`, set `sttpipe.features.keybinds = true`.

- [ ] **Step 6: Extend the v2 contract fixture and feature test**

Add a `keybinds` table to the fixture used by `loader/mod.rs v2_contract_fixture_loads`, and add `host_module_exposes_keybinds_feature` to `host/lua_tests.rs`.

- [ ] **Step 7: Run tests to verify they pass**

Run: `cargo test -p sttpipe-plugin --manifest-path native/Cargo.toml`
Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add native/sttpipe-plugin/src/loader native/sttpipe-plugin/src/host/lua.rs
git commit -m "feat(plugin): add keybinds declaration to API v2"
```

---

### Task 2: `keybinds` socket query

**Files:**
- Create: `native/sttpipe/src/cli/keybinds.rs`
- Modify: `native/sttpipe/src/cli/serve.rs` (build the reply from `loaded` before `build_plugins`; wrap the handler closure at :225-227)
- Modify: `native/sttpipe/src/cli/mod.rs` (declare `mod keybinds;`)
- Test: tests inside `native/sttpipe/src/cli/keybinds.rs` and `native/sttpipe/src/cli/tests/serve.rs`

**Interfaces:**
- Consumes: `KeybindNode::to_json` (Task 1).
- Produces: `pub(crate) fn keybinds_reply(plugins: &[(String, Vec<KeybindNode>)]) -> serde_json::Value` returning `{"ok":true,"plugins":[...]}`, omitting plugins with an empty bind list.

- [ ] **Step 1: Write the failing test** in `cli/keybinds.rs`

```rust
#[test]
fn keybinds_reply_lists_declaring_plugins_and_omits_empty_ones() { /* two plugins, one empty -> one entry; node shape checked */ }
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cargo test -p sttpipe --manifest-path native/Cargo.toml keybinds_reply`
Expected: FAIL — not defined.

- [ ] **Step 3: Implement `keybinds_reply`**

- [ ] **Step 4: Wire the handler in `serve.rs`**

Collect `Vec<(String, Vec<KeybindNode>)>` from `loaded` before `build_plugins` consumes it; build the reply once; change the handler closure to answer `request["cmd"] == "keybinds"` with the prebuilt reply and otherwise call `dispatch_request(&daemon, request)`. Add a `serve.rs` test that a `{"cmd":"keybinds"}` request returns `ok:true` with the declared plugin.

- [ ] **Step 5: Run tests to verify they pass**

Run: `cargo test -p sttpipe --manifest-path native/Cargo.toml keybinds`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add native/sttpipe/src/cli/keybinds.rs native/sttpipe/src/cli/serve.rs native/sttpipe/src/cli/mod.rs
git commit -m "feat(toolkit): serve plugin keybinds on a keybinds query"
```

---

### Task 3: Leader palette model, layout and draw (pure)

**Files:**
- Create: `native/sttpipe-overlay/src/leader.rs` (model + layout), `native/sttpipe-overlay/src/draw/leader.rs` (render)
- Modify: `native/sttpipe-overlay/src/lib.rs`, `native/sttpipe-overlay/src/draw/mod.rs`
- Test: tests in `leader.rs` (mirroring `layout_tests.rs`) and `draw/leader.rs` (mirroring `draw/overlay_tests.rs` pixel checks)

**Interfaces:**
- Produces:
  - `pub struct LeaderRow { pub key: String, pub label: String, pub submenu: bool }`
  - `pub struct LeaderSection { pub title: String, pub rows: Vec<LeaderRow> }`
  - `pub struct LeaderLayout { pub surface_size: (u32,u32), pub surface_pos: (i32,i32) }`
  - `pub fn layout_leader(sections: &[LeaderSection], output_size: (i32,i32)) -> LeaderLayout`
  - `pub fn render_leader(pixmap: &mut tiny_skia::Pixmap, fonts: &OverlayFonts, sections: &[LeaderSection], layout: &LeaderLayout, scale: f32)`
- Consumes: `draw_panel_frame`, `draw_text`, `text_baseline`, `metrics::{SIDE_PADDING, ROW_HEIGHT, ...}` from `src/draw/*` and `src/metrics.rs`.

- [ ] **Step 1: Write failing layout tests in `leader.rs`**

```rust
#[test]
fn layout_leader_sizes_to_content_and_is_top_centred() { /* width/height grow with rows; anchor x = output_w/2 */ }
#[test]
fn layout_leader_clamps_a_tall_palette_to_the_output() { /* many rows -> surface within output_size */ }
#[test]
fn layout_leader_handles_no_sections() { /* minimal non-zero panel, no panic */ }
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p sttpipe-overlay --manifest-path native/Cargo.toml layout_leader`
Expected: FAIL.

- [ ] **Step 3: Implement `layout_leader`** reusing `OVERLAY_TOP_MARGIN`, centring, and clamping like `default_anchor`/`clamp_anchor` (`layout.rs:105-139`). Width = widest (key column + label) + `SIDE_PADDING`*2; height = section titles + rows at `ROW_HEIGHT` + padding.

- [ ] **Step 4: Write failing draw test in `draw/leader.rs`**

```rust
#[test]
fn render_leader_draws_the_panel_and_row_text() { /* panel background pixel + a text pixel inside a row differ from background */ }
```

- [ ] **Step 5: Implement `render_leader`** using `draw_panel_frame` for the panel and `draw_text` at `text_baseline` per row; dim `submenu` rows using `MUTED_TEXT_COLOR` and append a marker.

- [ ] **Step 6: Run tests to verify they pass**

Run: `cargo test -p sttpipe-overlay --manifest-path native/Cargo.toml`
Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add native/sttpipe-overlay/src
git commit -m "feat(overlay): add leader palette layout and renderer"
```

---

### Task 4: Leader reply parsing, keymap and key matching (pure)

**Files:**
- Create: `native/sttpipe/src/leader/mod.rs`, `native/sttpipe/src/leader/model.rs`, `native/sttpipe/src/leader/keys.rs`
- Modify: `native/sttpipe/src/main.rs` (`mod leader;`)
- Test: tests in `native/sttpipe/src/leader/model.rs` and `keys.rs`

**Interfaces:**
- Consumes: `LeaderSection`/`LeaderRow` (Task 3); the Task 2 reply shape.
- Produces:
  - `pub enum LeaderAction { Command { name: String, args: serde_json::Map<String, serde_json::Value> }, Trigger { name: String, args: serde_json::Map<String, serde_json::Value> } }`
  - `pub struct LeaderKeymap { pub sections: Vec<LeaderSection>, pub actions: std::collections::BTreeMap<String, LeaderAction> }`
  - `pub fn parse_keymap(reply: &serde_json::Value) -> LeaderKeymap` — top-level leaf nodes become dispatchable rows and `actions` entries; a node with `children` becomes a `submenu: true` row with no action; `escape` keys are skipped; a key already in `actions` keeps the first (load order) and logs.
  - `pub fn canonical_key_name(keysym_name: &str) -> Option<String>` — lowercase; map `return`→`enter`; accept `[a-z0-9]` single chars and `space`/`tab`/`enter`; return `None` for `escape` and anything else.
  - `pub fn action_request(action: &LeaderAction) -> (String, serde_json::Map<String, serde_json::Value>)` — `Command` → `("command", {name, args})`; `Trigger` maps like `cli/mod.rs`: `session-toggle` → `("session-toggle", {})`, `tag` → `("tag", {tag: args.name})`, `output_mode` → `("command", {name:"output_mode", args})`, `draft.*` → `("command", {name, args})`.

- [ ] **Step 1: Write failing tests**

```rust
#[test]
fn parse_keymap_builds_sections_and_actions() { /* leaf command + leaf trigger */ }
#[test]
fn parse_keymap_marks_group_nodes_as_submenus_without_actions() { }
#[test]
fn parse_keymap_keeps_first_on_duplicate_key_across_plugins() { /* both rows present; action = first plugin's */ }
#[test]
fn parse_keymap_skips_reserved_escape() { }
#[test]
fn canonical_key_name_normalizes_return_space_tab() { /* "Return"->"enter", "space", "Tab"->"tab" */ }
#[test]
fn canonical_key_name_rejects_escape_and_modifiers() { /* "Escape"->None, "Shift_L"->None */ }
#[test]
fn action_request_maps_trigger_names() { /* tag, session-toggle, output_mode, draft.accept */ }
```

- [ ] **Step 2: Run to verify they fail**

Run: `cargo test -p sttpipe --manifest-path native/Cargo.toml leader::`
Expected: FAIL.

- [ ] **Step 3: Implement `model.rs`, `keys.rs`.** For the duplicate-key log use `eprintln!` with the `sttpipe leader:` prefix, matching `debug_log` style.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p sttpipe --manifest-path native/Cargo.toml leader::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add native/sttpipe/src/leader native/sttpipe/src/main.rs
git commit -m "feat(leader): parse keybind reply and match chords"
```

---

### Task 5: `sttpipe leader` subcommand and Wayland surface

**Files:**
- Modify: `native/sttpipe/src/cli/args.rs` (`Command::Leader`), `native/sttpipe/src/cli/mod.rs` (`USAGE` + dispatch), `native/sttpipe/Cargo.toml` (add `"xkbcommon"` to `smithay-client-toolkit` features)
- Create: `native/sttpipe/src/leader/wayland.rs`, add `pub fn run(config: &Config) -> Result<(), String>` to `leader/mod.rs`
- Test: `native/sttpipe/src/cli/tests/args.rs`

**Interfaces:**
- Consumes: `parse_keymap`, `canonical_key_name`, `action_request` (Task 4); `layout_leader`/`render_leader` (Task 3); `sttpipe_protocol::client::send_command`; `config.socket_path`.
- Produces: `Command::Leader`; `pub fn run(config: &Config) -> Result<(), String>`.

- [ ] **Step 1: Write the failing args test**

```rust
#[test]
fn leader_subcommand_parses() { assert_eq!(parse_args(&["leader".into()]).unwrap().command, Command::Leader); }
```

- [ ] **Step 2: Run to verify it fails**

Run: `cargo test -p sttpipe --manifest-path native/Cargo.toml leader_subcommand_parses`
Expected: FAIL.

- [ ] **Step 3: Add `Command::Leader`, its parse arm, the `USAGE` line, and the `cli/mod.rs` dispatch** (`Command::Leader => leader::run(&config)`). Add the `"xkbcommon"` feature to the smithay-client-toolkit dependency in `native/sttpipe/Cargo.toml`.

- [ ] **Step 4: Implement `run`**

Query `send_command(socket_path, "keybinds", timeout, Map::new())`; on error print `sttpipe leader: <error>` and return `Err` (non-zero exit). Parse with `parse_keymap`. If `sections` is empty, print and return `Ok(())`. Add `leader_timeout_ms` to the config, mirroring the existing `hook_timeout_ms` option, default `2000`, and pass it to the loop.

- [ ] **Step 5: Implement `wayland.rs`**

Follow `native/sttpipe/src/overlay/wayland/mod.rs`: `registry_queue_init`, bind compositor/shm/layer-shell/seat (bind `wl_keyboard` via `seat.get_keyboard`), create a layer surface (`Layer::Overlay`, `"sttpipe-leader"`, `Anchor::TOP | Anchor::LEFT`, size/pos from `layout_leader`, `set_keyboard_interactivity(KeyboardInteractivity::Exclusive)`, input region = full surface), render `render_leader` into a `SlotPool` buffer. In the event loop: on a keyboard key event, translate with `canonical_key_name`; on a match call `send_command` with `action_request` and `app.closed = true`; ignore unmatched keys; exit on Escape; use the dispatch/poll pattern from the overlay loop (`mod.rs:624-759`) with `leader_timeout_ms` as the poll timeout to implement the idle cancel.

- [ ] **Step 6: Run the checks**

Run: `just check` then `cargo test -p sttpipe --manifest-path native/Cargo.toml`
Expected: PASS. (Full Wayland behaviour needs a live compositor; not covered by unit tests.)

- [ ] **Step 7: Commit**

```bash
git add native/sttpipe/src/cli native/sttpipe/Cargo.toml native/sttpipe/src/leader native/Cargo.lock
git commit -m "feat(leader): add the sttpipe leader surface and dispatch"
```

---

### Task 6: Documentation

**Files:**
- Modify: `README.md` (CLI block and a "Leader key" subsection), `docs/api.md` (`keybinds` declaration, feature flag, node table), `docs/protocol.md` (`keybinds` request row and example), `docs/configuration.md` (`leader_timeout_ms`), `docs/architecture.md` (one line on the leader)

- [ ] **Step 1: Update the docs** to describe: the `keybinds` declaration and its node table; the `keybinds` feature flag and socket query; the `sttpipe leader` subcommand and an example compositor bind (`Mod+Space { spawn "/path/to/sttpipe" "leader"; }`); the palette behaviour (single level in v1, Escape/timeout cancels, `leader_timeout_ms`).

- [ ] **Step 2: Run the CI checks**

Run: `just ci`
Expected: PASS (`fmt-check`, `clippy -D warnings`, `test`).

- [ ] **Step 3: Commit**

```bash
git add README.md docs
git commit -m "docs: document keybind declarations and the leader palette"
```

---

## Self-Review

- **Spec coverage:** declaration (Task 1), host aggregation/exposure (Task 2), leader surface + interaction (Tasks 4-5), palette rendering (Task 3), dispatch (Tasks 4-5), config `[leader]` timeout (Task 5), docs (Task 6). The spec's non-goals (no global grab, no KDL generation, one navigation level, no macOS) are respected.
- **Type consistency:** `KeybindNode`/`to_json` (T1) → `keybinds_reply` (T2) → `parse_keymap`/`LeaderAction` (T4); `LeaderSection`/`LeaderRow` (T3) are consumed by T4 and T5; `action_request` (T4) is used by T5.
- **Review Focus:** duplicate key (T4 test), reserved `escape` (T4 test), modifier/dead keys (T4 `canonical_key_name` test), tall palette (T3 clamp test), daemon-down / empty (T4 empty reply, T5 err path).
