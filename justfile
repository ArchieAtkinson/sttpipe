# voice-bridge task runner.

manifest := "native/Cargo.toml"
bin := "native/target/release/voice-bridge"
worker := "native/target/release/voice-bridge-stt-worker"
pytest := if path_exists(".venv/bin/pytest") == "true" { ".venv/bin/pytest" } else { "pytest" }

# List available recipes.
default:
    @just --list

# Build the release voice-bridge binary and STT worker.
all: build worker

# Build the release voice-bridge binary.
build:
    cargo build --release -p voice-bridge --manifest-path {{manifest}}

# Build the release STT worker (CPU backend).
worker:
    cargo build --release -p voice-bridge-stt-worker --manifest-path {{manifest}}

# Build the release STT worker with the Vulkan backend.
worker-vulkan:
    cargo build --release -p voice-bridge-stt-worker --manifest-path {{manifest}} --features vulkan

# Run the Rust unit and plugin tests.
test:
    cargo test --manifest-path {{manifest}}

# Run tests for one workspace package (e.g. just test-pkg voice-bridge-core).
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

# Tag the current dictation mode: just tag prose|comment|thought.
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

# Clean Cargo build artifacts.
clean:
    cargo clean --manifest-path {{manifest}}
