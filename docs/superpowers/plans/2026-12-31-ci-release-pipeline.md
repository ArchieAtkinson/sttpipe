# CI and Release Pipeline Implementation Plan

**Goal:** Add GitHub Actions CI and a tag-driven Linux x86_64 release pipeline that publishes binaries and validates the Nix flake.

**Architecture:** CI runs fmt, clippy, and workspace tests on PRs/main, plus a non-building flake evaluation. A `v*` tag runs a version check, builds release binaries and tarballs on Ubuntu 22.04, builds the flake, and publishes a GitHub Release with checksums.

**Tech Stack:** GitHub Actions, Rust/Cargo, just, Nix flake, bash packaging scripts.

## Global Constraints

- CI test scope: `cargo fmt`, `cargo clippy`, `cargo test --workspace`; no Python/Helix integration tests in CI.
- Release artifacts: Linux x86_64 only (`x86_64-unknown-linux-gnu`).
- License: MIT OR Apache-2.0.
- Version source of truth: `[workspace.package] version` in `native/Cargo.toml`; tag `vX.Y.Z` must match.
- Flake supports Linux systems only (`x86_64-linux`, `aarch64-linux`).

## Task 1: Licensing and single-source version

**Files:** `LICENSE-MIT`, `LICENSE-APACHE`, `native/Cargo.toml`, member `Cargo.toml` files, `flake.nix`.

- Add canonical MIT and Apache-2.0 license texts.
- Add `[workspace.package] version = "0.1.0"` and `license = "MIT OR Apache-2.0"`; members inherit both.
- Trim flake `systems` to Linux; read version from `native/Cargo.toml` via `pkgs.lib.importTOML`.

**Verify:** cargo metadata shows four packages at 0.1.0 with the license; flake evaluation succeeds.

## Task 2: Release check, build/package script, just recipes

**Files:** `scripts/check-release-version.sh`, `scripts/build-release.sh`, `justfile`, `.gitignore`.

- `check-release-version.sh TAG`: require `v` + semver, compare with unique workspace version from cargo metadata; print version.
- `build-release.sh VERSION TARGET OUTDIR`: build release daemon + CPU worker, stash CPU worker, build Vulkan worker, package both tarballs and `SHA256SUMS`.
- `justfile`: `fmt-check`, `clippy`, `test` with `--locked`, `ci`, `release-check`, `dist`.
- Ignore `dist/`.

**Verify:** check script passes for `v0.1.0` and fails for `v0.2.0`; `just dist 0.1.0` produces valid tarballs and checksums.

## Task 3: CI workflow

**Files:** `.github/workflows/ci.yml`.

- Jobs `fmt`, `check` (clippy + tests), `flake` (`nix flake check --no-build`).
- Triggers: pull_request, push to main, workflow_dispatch; read-only permissions; concurrency cancellation.

**Verify:** `just ci` locally; actionlint if available; green on pushed branch.

## Task 4: Release workflow

**Files:** `.github/workflows/release.yml`.

- Tag trigger `v*`; jobs `verify`, `build` (ubuntu-22.04), `nix`, `publish`.
- Publish uses `gh release create` with generated notes, handles existing releases with `gh release upload --clobber`.
- Built-in `GITHUB_TOKEN` only.

**Verify:** fork/temporary tag produces release with assets and checksums; mismatched tag fails `verify`.

## Task 5: README

Document assets, installation, checksums, flake, license, release procedure, and `just ci`.

**Verify:** read-through against workflows and scripts.
