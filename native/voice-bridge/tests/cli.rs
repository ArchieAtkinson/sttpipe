use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use voice_bridge_toolkit::server::Server;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "voice-bridge-cli-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn toml_string(path: &Path) -> String {
    format!("{:?}", path.to_string_lossy())
}

#[derive(Default)]
struct FakeState {
    state: String,
    tag: Option<String>,
    calls: Vec<String>,
}

struct TestServer {
    server: Arc<Server>,
    thread: Option<JoinHandle<()>>,
    socket: PathBuf,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.server.shutdown();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.socket);
    }
}

fn start_fake_server(socket: &Path) -> (TestServer, Arc<Mutex<FakeState>>) {
    let state = Arc::new(Mutex::new(FakeState {
        state: "idle".to_string(),
        tag: Some("prose".to_string()),
        calls: Vec::new(),
    }));
    let handler_state = Arc::clone(&state);
    let handler: Arc<dyn Fn(Value) -> Value + Send + Sync> = Arc::new(move |request| {
        let Some(object) = request.as_object() else {
            return json!({"ok": false, "error": "unknown command: null"});
        };
        let command = object
            .get("cmd")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let mut guard = handler_state.lock().unwrap();
        let mut extra = Map::new();
        match command {
            "status" => {}
            "session-toggle" => {
                guard.calls.push("toggle".to_string());
                guard.state = if guard.state == "idle" {
                    "recording".to_string()
                } else {
                    "idle".to_string()
                };
            }
            "command" => {
                let name = object
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                guard.calls.push(format!("command:{name}"));
            }
            "tag" => {
                let name = object
                    .get("tag")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                guard.calls.push(format!("tag:{name}"));
                guard.tag = Some(name);
            }
            other => {
                return json!({"ok": false, "error": format!("unknown command: {other}")});
            }
        }
        let mut reply = Map::new();
        reply.insert("ok".to_string(), Value::Bool(true));
        reply.insert("state".to_string(), json!(guard.state));
        reply.insert("tag".to_string(), json!(guard.tag));
        reply.insert("input_level".to_string(), json!(0.0));
        reply.insert("display".to_string(), json!({}));
        for (key, value) in extra {
            reply.insert(key, value);
        }
        Value::Object(reply)
    });
    let server = Arc::new(Server::bind(socket, handler).unwrap());
    let serve_server = Arc::clone(&server);
    let thread = thread::spawn(move || serve_server.serve_forever());
    (
        TestServer {
            server,
            thread: Some(thread),
            socket: socket.to_path_buf(),
        },
        state,
    )
}

fn run_cli(config: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_voice-bridge"))
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .expect("failed to run voice-bridge")
}

#[test]
fn status_prints_state_and_tag() {
    let dir = temp_dir("status");
    let socket = dir.join("vb.sock");
    let (_server, _state) = start_fake_server(&socket);
    let config = dir.join("config.toml");
    fs::write(&config, format!("socket_path = {}\n", toml_string(&socket))).unwrap();
    let output = run_cli(&config, &["status"]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "idle prose");
}

#[test]
fn status_with_null_tag_prints_state_only() {
    let dir = temp_dir("status-null-tag");
    let socket = dir.join("vb.sock");
    let (_server, state) = start_fake_server(&socket);
    state.lock().unwrap().tag = None;
    let config = dir.join("config.toml");
    fs::write(&config, format!("socket_path = {}\n", toml_string(&socket))).unwrap();
    let output = run_cli(&config, &["status"]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "idle");
}

#[test]
fn legacy_end_paragraph_and_marker_aliases_are_removed() {
    let dir = temp_dir("legacy-verbs");
    let socket = dir.join("vb.sock");
    let (_server, state) = start_fake_server(&socket);
    let config = dir.join("config.toml");
    fs::write(&config, format!("socket_path = {}\n", toml_string(&socket))).unwrap();
    for legacy in ["end-paragraph", "marker"] {
        let output = run_cli(&config, &[legacy]);
        assert_eq!(output.status.code(), Some(2), "{legacy}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("unknown command"), "{legacy}: {stderr:?}");
    }
    assert!(state.lock().unwrap().calls.is_empty());
}

#[test]
fn command_verb_routes_end_paragraph_and_marker_as_plugin_commands() {
    let dir = temp_dir("command-verbs");
    let socket = dir.join("vb.sock");
    let (_server, state) = start_fake_server(&socket);
    let config = dir.join("config.toml");
    fs::write(&config, format!("socket_path = {}\n", toml_string(&socket))).unwrap();
    for name in ["end-paragraph", "marker"] {
        let output = run_cli(&config, &["command", name]);
        assert!(
            output.status.success(),
            "{name} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    assert_eq!(
        state.lock().unwrap().calls,
        vec![
            "command:end-paragraph".to_string(),
            "command:marker".to_string()
        ]
    );
}

#[test]
fn session_toggle_and_tag_roundtrip() {
    let dir = temp_dir("roundtrip");
    let socket = dir.join("vb.sock");
    let (_server, state) = start_fake_server(&socket);
    let config = dir.join("config.toml");
    fs::write(&config, format!("socket_path = {}\n", toml_string(&socket))).unwrap();
    assert!(run_cli(&config, &["session-toggle"]).status.success());
    assert!(run_cli(&config, &["tag", "thought"]).status.success());
    let output = run_cli(&config, &["status"]);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.trim().lines().last(),
        Some("recording thought"),
        "stdout: {stdout:?}"
    );
    assert_eq!(
        state.lock().unwrap().calls,
        vec![
            "toggle".to_string(),
            "tag:thought".to_string()
        ]
    );
}

#[test]
fn connection_error_returns_one() {
    let dir = temp_dir("conn-error");
    let config = dir.join("config.toml");
    fs::write(
        &config,
        format!(
            "socket_path = {}\n",
            toml_string(&dir.join("nope.sock"))
        ),
    )
    .unwrap();
    let output = run_cli(&config, &["status"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("voice-bridge:"), "stderr: {stderr:?}");
}

#[test]
fn startup_aborts_on_plugin_validate_error() {
    let dir = temp_dir("validate");
    let plugin_dir = dir.join("plugins");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::write(
        plugin_dir.join("bad.lua"),
        "return { validate = function(config) error(\"bad config\") end }\n",
    )
    .unwrap();
    let socket = dir.join("vb.sock");
    let config = dir.join("config.toml");
    fs::write(
        &config,
        format!(
            "socket_path = {}\nplugin_dir = {}\nplugins = [\"bad\"]\n",
            toml_string(&socket),
            toml_string(&plugin_dir)
        ),
    )
    .unwrap();
    let output = run_cli(&config, &["serve"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("plugin bad validate failed:"),
        "stderr: {stderr:?}"
    );
    assert!(stderr.contains("bad config"), "stderr: {stderr:?}");
    assert!(!socket.exists());
}

#[test]
fn overlay_subcommand_fails_without_wayland() {
    let dir = temp_dir("overlay");
    let config = dir.join("config.toml");
    fs::write(&config, "plugins = []\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_voice-bridge"))
        .arg("--config")
        .arg(&config)
        .arg("overlay")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", &dir)
        .output()
        .expect("failed to run voice-bridge");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("voice-bridge: "),
        "stderr: {stderr:?}"
    );
    assert!(
        !stderr.contains("overlay unavailable"),
        "stderr: {stderr:?}"
    );
}

#[test]
fn hook_commands_are_gone() {
    for command in ["hook", "install-hook"] {
        let output = Command::new(env!("CARGO_BIN_EXE_voice-bridge"))
            .arg(command)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("usage:"), "stderr: {stderr:?}");
    }
}

#[test]
fn serve_sets_default_tag_before_accepting_requests() {
    let dir = temp_dir("serve-startup-tag");
    let socket = dir.join("vb.sock");
    let config = dir.join("config.toml");
    let home = dir.join("home");
    let state = dir.join("state");
    let cache = dir.join("cache");
    for path in [&home, &state, &cache] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(
        &config,
        format!("socket_path = {}\n", toml_string(&socket)),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_voice-bridge"))
        .arg("--config")
        .arg(&config)
        .arg("serve")
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &dir)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_CACHE_HOME", &cache)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("serve exited early with {status}");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("socket was not created");
        }
        thread::sleep(Duration::from_millis(10));
    }

    let output = Command::new(env!("CARGO_BIN_EXE_voice-bridge"))
        .arg("--config")
        .arg(&config)
        .arg("status")
        .env("HOME", &home)
        .env("XDG_RUNTIME_DIR", &dir)
        .env("XDG_STATE_HOME", &state)
        .env("XDG_CACHE_HOME", &cache)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .output()
        .unwrap();
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let serve_output = child.wait_with_output().unwrap();
    assert!(
        serve_output.status.success(),
        "serve exit: {:?}, stderr: {}",
        serve_output.status,
        String::from_utf8_lossy(&serve_output.stderr)
    );
    assert!(
        output.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "idle prose");
}

#[test]
fn serve_overlay_starts_child_and_unlinks_socket_on_shutdown() {
    let dir = temp_dir("serve-overlay");
    let socket = dir.join("vb.sock");
    let config = dir.join("config.toml");
    fs::write(
        &config,
        format!(
            "socket_path = {}\nplugins = []\n",
            toml_string(&socket)
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_voice-bridge"))
        .arg("--config")
        .arg(&config)
        .args(["serve", "--overlay"])
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", &dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("serve exited early with {status}");
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("socket was not created");
        }
        thread::sleep(Duration::from_millis(10));
    }
    // Give the overlay child a moment to run and write its stderr line.
    thread::sleep(Duration::from_millis(150));
    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "serve exit: {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("voice-bridge: "),
        "stderr: {stderr:?}"
    );
    assert!(
        !stderr.contains("overlay unavailable"),
        "stderr: {stderr:?}"
    );
    assert!(!socket.exists(), "socket should be unlinked on shutdown");
}
