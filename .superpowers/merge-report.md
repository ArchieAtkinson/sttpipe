# Merge report: main into feat/modular-plugins

Commit: merge resolution for main's overlay/niri/no-prep typing + plugin system.

## Conflicts resolved
- `src/voice_bridge/config.py`: kept main's `niri_config_path`/`overlay_binds` and branch's `plugin_dir`/`plugins`/`editor`/`hook_timeout_ms`/`hooks`/`HOOK_EVENTS`; defaults and load_config path/string/int/bool parsing cover union of keys.
- `src/voice_bridge/daemon.py`: kept main's `frame_level`, `_input_level` lifecycle (init/reset on start/stop/fail/status), overlay-compatible reply status, and branch's editor plugin, output ledger, token pipeline/actions, timeline, hooks. Removed duplicate typing helpers (now in `helix.py`), no `INSERT_PREPARE`.
- `src/voice_bridge/helix.py`: removed `INSERT_PREPARE`; `type_steps == text_steps`; `marker_steps(n) = [Text(f"[M{n}] "), *MARKER_TAIL]`; `HelixEditor.insert` accepts `prepare` but sends text only.
- `tests/test_helix.py`: updated to no-prep expectations.
- `tests/integration/test_helix_markers.py`: kept main's `hx` spawn/skip/setup changes, helpers imported from `voice_bridge.helix`, branch's BackSpace tests adapted with `pre="i"` (no prep), no `INSERT_PREPARE`.
- `tests/test_daemon.py`: kept main's typed() helper (no prep, marker tail first), main's input-level/no-prep tests, and branch plugin/hook/timeline/action tests; removed INSERT_PREPARE from buffer_text; updated one status assertion to include `input_level`.
- `tests/test_config.py`: removed conflict markers; kept tests from both sides.
- `README.md`: merged overlay/niri docs and plugin/hook docs; config table has union of keys; removed stale Esc Esc i insert-preparation claims.

## Adaptations
- `cli.py`/`server.py` auto-merged cleanly; `serve --overlay` and plugin loading coexist, server status includes level fields (covered by main's tests).
- Added `frame_level` to daemon from main while keeping helpers in helix.

## Verification
- `uv run pytest -q` -> `232 passed in 41.78s`
- `uv run pytest -m integration -q` -> `8 passed, 224 deselected in 36.01s` (hx available)
- `cargo build --release --manifest-path native/stt-worker/Cargo.toml` -> success (3 pre-existing warnings, Finished release)
- `git diff --check` clean
