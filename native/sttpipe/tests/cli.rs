use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use sttpipe_toolkit::server::Server;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("stp-{}-{}-{}", std::process::id(), n, tag));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs a child with stdout/stderr redirected to files and a bounded wait, so
/// a wedged process fails the test with diagnostics instead of hanging CI.
struct BoundedChild {
    child: Option<Child>,
    stdout_path: PathBuf,
    stderr_path: PathBuf,
}

impl Drop for BoundedChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        let _ = fs::remove_file(&self.stdout_path);
        let _ = fs::remove_file(&self.stderr_path);
    }
}

impl BoundedChild {
    fn spawn(mut command: Command, label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("stp-io-{}-{}", std::process::id(), n));
        let stdout_path = base.with_extension("out");
        let stderr_path = base.with_extension("err");
        let stdout = fs::File::create(&stdout_path).unwrap();
        let stderr = fs::File::create(&stderr_path).unwrap();
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr));
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("failed to spawn {label}: {error}"));
        Self {
            child: Some(child),
            stdout_path,
            stderr_path,
        }
    }

    fn id(&self) -> u32 {
        self.child.as_ref().unwrap().id()
    }

    fn try_wait(&mut self) -> Option<std::process::ExitStatus> {
        self.child.as_mut().unwrap().try_wait().unwrap()
    }

    fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&fs::read(&self.stderr_path).unwrap_or_default()).into_owned()
    }

    fn finish(mut self, timeout: Duration, label: &str) -> Output {
        let deadline = Instant::now() + timeout;
        let status = loop {
            match self.child.as_mut().unwrap().try_wait().unwrap() {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let mut child = self.child.take().unwrap();
                    let _ = child.kill();
                    let _ = child.wait();
                    let stderr = self.stderr_text();
                    panic!("{label} timed out after {timeout:?}; stderr: {stderr}");
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        };
        self.child.take();
        let stdout = fs::read(&self.stdout_path).unwrap_or_default();
        let stderr = fs::read(&self.stderr_path).unwrap_or_default();
        Output {
            status,
            stdout,
            stderr,
        }
    }

    fn terminate(mut self, timeout: Duration, label: &str) -> Output {
        unsafe {
            libc::kill(self.id() as i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + timeout;
        let status = loop {
            match self.child.as_mut().unwrap().try_wait().unwrap() {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let mut child = self.child.take().unwrap();
                    let _ = child.kill();
                    let _ = child.wait();
                    let stderr = self.stderr_text();
                    panic!(
                        "{label} did not exit within {timeout:?} after SIGTERM; stderr: {stderr}"
                    );
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        };
        let stdout = fs::read(&self.stdout_path).unwrap_or_default();
        let stderr = fs::read(&self.stderr_path).unwrap_or_default();
        self.child.take();
        Output {
            status,
            stdout,
            stderr,
        }
    }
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
        let extra = Map::new();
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
    let mut command = Command::new(env!("CARGO_BIN_EXE_sttpipe"));
    command.arg("--config").arg(config).args(args);
    let label = format!("sttpipe {}", args.join(" "));
    BoundedChild::spawn(command, &label).finish(Duration::from_secs(20), &label)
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
        vec!["toggle".to_string(), "tag:thought".to_string()]
    );
}

#[test]
fn connection_error_returns_one() {
    let dir = temp_dir("conn-error");
    let config = dir.join("config.toml");
    fs::write(
        &config,
        format!("socket_path = {}\n", toml_string(&dir.join("nope.sock"))),
    )
    .unwrap();
    let output = run_cli(&config, &["status"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("sttpipe:"), "stderr: {stderr:?}");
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

#[cfg(target_os = "linux")]
#[test]
fn overlay_subcommand_fails_without_wayland() {
    let dir = temp_dir("overlay");
    let config = dir.join("config.toml");
    fs::write(&config, "plugins = []\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_sttpipe"))
        .arg("--config")
        .arg(&config)
        .arg("overlay")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", &dir)
        .output()
        .expect("failed to run sttpipe");
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("sttpipe: "), "stderr: {stderr:?}");
    assert!(
        !stderr.contains("overlay unavailable"),
        "stderr: {stderr:?}"
    );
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
    fs::write(&config, format!("socket_path = {}\n", toml_string(&socket))).unwrap();
    let envs = [
        ("HOME", home.as_path()),
        ("XDG_RUNTIME_DIR", dir.as_path()),
        ("XDG_STATE_HOME", state.as_path()),
        ("XDG_CACHE_HOME", cache.as_path()),
    ];
    let mut command = Command::new(env!("CARGO_BIN_EXE_sttpipe"));
    command.arg("--config").arg(&config).arg("serve");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.env("XDG_CONFIG_HOME", home.join(".config"));
    let mut child = BoundedChild::spawn(command, "sttpipe serve");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        if let Some(status) = child.try_wait() {
            panic!("serve exited early with {status}: {}", child.stderr_text());
        }
        if Instant::now() >= deadline {
            panic!("socket was not created; stderr: {}", child.stderr_text());
        }
        thread::sleep(Duration::from_millis(10));
    }

    let mut status_command = Command::new(env!("CARGO_BIN_EXE_sttpipe"));
    status_command.arg("--config").arg(&config).arg("status");
    for (key, value) in envs {
        status_command.env(key, value);
    }
    status_command.env("XDG_CONFIG_HOME", home.join(".config"));
    let output = BoundedChild::spawn(status_command, "sttpipe status")
        .finish(Duration::from_secs(20), "sttpipe status");
    let serve_output = child.terminate(Duration::from_secs(10), "sttpipe serve");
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

#[cfg(target_os = "linux")]
#[test]
fn serve_overlay_starts_child_and_unlinks_socket_on_shutdown() {
    let dir = temp_dir("serve-overlay");
    let socket = dir.join("vb.sock");
    let config = dir.join("config.toml");
    fs::write(
        &config,
        format!("socket_path = {}\nplugins = []\n", toml_string(&socket)),
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_sttpipe"));
    command
        .arg("--config")
        .arg(&config)
        .args(["serve", "--overlay"])
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET")
        .env("XDG_RUNTIME_DIR", &dir);
    let mut child = BoundedChild::spawn(command, "sttpipe serve --overlay");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !socket.exists() {
        if let Some(status) = child.try_wait() {
            panic!("serve exited early with {status}: {}", child.stderr_text());
        }
        if Instant::now() >= deadline {
            panic!("socket was not created; stderr: {}", child.stderr_text());
        }
        thread::sleep(Duration::from_millis(10));
    }
    // Give the overlay child a moment to run and write its stderr line.
    thread::sleep(Duration::from_millis(150));
    let output = child.terminate(Duration::from_secs(10), "sttpipe serve --overlay");
    assert!(
        output.status.success(),
        "serve exit: {:?}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("sttpipe: "), "stderr: {stderr:?}");
    assert!(
        !stderr.contains("overlay unavailable"),
        "stderr: {stderr:?}"
    );
    assert!(!socket.exists(), "socket should be unlinked on shutdown");
}
