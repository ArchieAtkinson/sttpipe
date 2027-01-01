# Development

```sh
cargo test --manifest-path native/Cargo.toml            # Rust unit and plugin tests
cargo build --release -p sttpipe --manifest-path native/Cargo.toml
.venv/bin/pytest tests/integration -m integration       # real-Helix PTY test; skips without hx
```

Set `STTPIPE_BIN` to test another build. Install the test-only Python dependencies with `python3 -m venv .venv && .venv/bin/pip install pytest pexpect`; there is no Python project file. `just test`, `just test-integration`, `just check`, `just ci` and `just release-check` wrap common commands.

The worker lives in `native/sttpipe-worker/`. Its protocol is newline-delimited JSON: commands `begin`, `audio` (base64 f32le), `end`, `cancel`, `shutdown`; events `ready`, `update(committed, tentative)`, `final`, `error`.

## Releases

Pushing a tag `vX.Y.Z` matching `[workspace.package] version` in `native/Cargo.toml` publishes a GitHub Release with the static musl tarball and `SHA256SUMS`.

To cut a release, bump `[workspace.package] version` in `native/Cargo.toml`, refresh `native/Cargo.lock`, commit, then tag `vX.Y.Z` and push the commit and tag. The release `verify` job fails if the tag, workspace version and lockfile disagree. CI runs `just ci`, the static musl build inside `nix develop`, and `nix flake check --no-build`; `just release-check vX.Y.Z` verifies a tag locally.
