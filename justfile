# sttpipe task runner.

manifest := "native/Cargo.toml"
bin := "native/target/release/sttpipe"
worker := "native/target/release/sttpipe-worker"
pytest := if path_exists(".venv/bin/pytest") == "true" { ".venv/bin/pytest" } else { "pytest" }

# List available recipes.
default:
    @just --list

# Build the release sttpipe binary and STT worker.
all: build worker

# Build the release sttpipe binary.
build:
    cargo build --release -p sttpipe --manifest-path {{manifest}}

# Build the release STT worker (CPU backend).
worker:
    cargo build --release -p sttpipe-worker --manifest-path {{manifest}}

# Build the release STT worker with the Vulkan backend.
worker-vulkan:
    cargo build --release -p sttpipe-worker --manifest-path {{manifest}} --features vulkan

# Regenerate the README demo GIFs (requires ffmpeg).
demos:
    cargo run --quiet -p sttpipe-demo --manifest-path {{manifest}} -- native/sttpipe-demo/scenarios/streaming-tags.json docs/demos/streaming-tags.gif
    cargo run --quiet -p sttpipe-demo --manifest-path {{manifest}} -- native/sttpipe-demo/scenarios/marker.json docs/demos/marker.gif
    cargo run --quiet -p sttpipe-demo --manifest-path {{manifest}} -- native/sttpipe-demo/scenarios/draft-review.json docs/demos/draft-review.gif
    cargo run --quiet -p sttpipe-demo --manifest-path {{manifest}} -- --leader docs/demos/leader.gif

# Check formatting.
fmt-check:
    cargo fmt --manifest-path {{manifest}} --all -- --check

# Lint the workspace.
clippy:
    cargo clippy --workspace --manifest-path {{manifest}} --all-targets --locked -- -D warnings

# Run the Rust unit and plugin tests.
test:
    cargo test --workspace --manifest-path {{manifest}} --locked

# Build fully static x86_64 musl release binaries (sttpipe + CPU-only worker).
build-static-musl:
    scripts/build-static-musl.sh

# Run the same checks as CI.
ci: fmt-check clippy test

# Run tests for one workspace package (e.g. just test-pkg sttpipe-core).
test-pkg pkg:
    cargo test -p {{pkg}} --manifest-path {{manifest}}

# Run the real-Helix PTY integration tests (needs hx and pytest/pexpect).
test-integration: build
    {{pytest}} tests/integration -m integration

# Run the daemon; extra args go to `serve` (e.g. just serve -- --overlay).
serve *args: all
    {{bin}} serve {{args}}

# Run the daemon with the floating overlay.
serve-overlay: all
    {{bin}} serve --overlay

# Run the standalone overlay.
overlay: build
    {{bin}} overlay

# Send a daemon command (uses the built binary).
cmd *args: build
    {{bin}} {{args}}

# Tag the current dictation mode: just tag prose|comment|thought|bullet|numbered|quote|heading.
tag name: build
    {{bin}} tag {{name}}

# Show daemon state.
status: build
    {{bin}} status

# Start or stop a dictation session.
session-toggle: build
    {{bin}} session-toggle

# End the current paragraph and continue in prose (plugin command).
end-paragraph: build
    {{bin}} command end-paragraph

# Insert a marker and save the jumplist position (plugin command).
marker: build
    {{bin}} command marker

# Type-check the workspace without building release artifacts.
check:
    cargo check --workspace --all-targets --manifest-path {{manifest}}

# Check that a release tag matches the workspace version.
release-check tag:
    scripts/check-release-version.sh {{tag}}

# Build and package the Linux x86_64 static musl release artifacts into dist/.
dist version:
    scripts/build-release.sh {{version}} dist

# Build and package the macOS release artifacts for one target into dist/.
dist-macos version target:
    scripts/build-macos-release.sh {{version}} {{target}} dist

# Clean Cargo build artifacts.
clean:
    cargo clean --manifest-path {{manifest}}
