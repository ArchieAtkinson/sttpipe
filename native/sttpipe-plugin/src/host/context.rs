//! Context providers report the currently focused window/pane so routing and
//! editor plugins can decide where output goes. `none` is the default and
//! reproduces the pre-existing "whatever is focused" behaviour; `command` runs
//! a configured query and maps its JSON onto a small context object.

use super::{run_process_cancellable, RunOptions};
use serde_json::{json, Value as JsonValue};
use std::io::BufRead;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// A source of focus/context information. Implementations must be cheap to
/// call and must never block for long on the output path.
pub trait ContextProvider: Send + Sync {
    /// Stable preset name (`none`, `command`, `niri`, or a plugin name).
    fn name(&self) -> &str;
    /// Current context snapshot; a coarse `kind` field is always present.
    fn snapshot(&self) -> JsonValue;
}

pub type ContextProviderRef = Arc<dyn ContextProvider>;

/// No-focus provider: always reports a generic context.
pub struct NoneProvider;

impl ContextProvider for NoneProvider {
    fn name(&self) -> &str {
        "none"
    }

    fn snapshot(&self) -> JsonValue {
        json!({ "kind": "generic" })
    }
}

/// Runs a configured query command and normalises its JSON output. A failure,
/// missing binary, or unparseable output degrades to a generic context.
pub struct CommandProvider {
    argv: Vec<String>,
}

impl CommandProvider {
    pub fn new(argv: Vec<String>) -> Self {
        Self { argv }
    }
}

impl ContextProvider for CommandProvider {
    fn name(&self) -> &str {
        "command"
    }

    fn snapshot(&self) -> JsonValue {
        if self.argv.is_empty() {
            return json!({ "kind": "generic" });
        }
        let result = run_process_cancellable(&self.argv, &RunOptions::default(), None);
        match serde_json::from_str::<JsonValue>(&result.stdout) {
            Ok(value) => normalize_context(&value),
            Err(_) => json!({ "kind": "generic" }),
        }
    }
}

/// Keeps only the recognised context fields and derives a coarse `kind`.
fn normalize_context(value: &JsonValue) -> JsonValue {
    let app_id = value.get("app_id").cloned().unwrap_or(JsonValue::Null);
    let has_app = app_id.as_str().is_some_and(|text| !text.is_empty());
    json!({
        "app_id": app_id,
        "title": value.get("title").cloned().unwrap_or(JsonValue::Null),
        "pid": value.get("pid").cloned().unwrap_or(JsonValue::Null),
        "kind": if has_app { "app" } else { "generic" },
    })
}

/// Niri preset: `snapshot()` queries `niri msg --json focused-window` fresh
/// each call; a background `event-stream` watcher keeps the last good value
/// warm for the case where a query fails. Any failure leaves the last good
/// context in place.
pub struct NiriProvider {
    program: String,
    cache: Arc<Mutex<JsonValue>>,
}

impl NiriProvider {
    pub fn new(program: String) -> Self {
        let cache = Arc::new(Mutex::new(json!({ "kind": "generic" })));
        let provider = Self { program, cache };
        if let Some(snapshot) = provider.query_focused() {
            *provider.cache.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
        }
        provider.spawn_event_watcher();
        provider
    }

    fn focused_argv(&self) -> Vec<String> {
        vec![
            self.program.clone(),
            "msg".to_string(),
            "--json".to_string(),
            "focused-window".to_string(),
        ]
    }

    /// Queries the focused window. `None` means the query itself failed (niri
    /// absent, timed out, or unparseable output) and the caller must keep its
    /// last good snapshot rather than clobber it with a generic context.
    fn query_focused(&self) -> Option<JsonValue> {
        let options = RunOptions {
            stdin: None,
            timeout_ms: Some(1000),
            env: None,
        };
        let result = run_process_cancellable(&self.focused_argv(), &options, None);
        if result.error.is_some()
            || result.timed_out
            || (result.code.is_some() && result.code != Some(0))
        {
            return None;
        }
        match serde_json::from_str::<JsonValue>(&result.stdout) {
            Ok(JsonValue::Null) => Some(json!({ "kind": "generic" })),
            Ok(value @ JsonValue::Object(_)) => Some(niri_context(&value)),
            _ => None,
        }
    }

    fn spawn_event_watcher(&self) {
        let program = self.program.clone();
        let cache = Arc::clone(&self.cache);
        thread::spawn(move || {
            let provider = NiriProvider { program, cache };
            loop {
                provider.watch_once();
                thread::sleep(Duration::from_millis(500));
            }
        });
    }

    fn watch_once(&self) {
        let argv = vec![
            self.program.clone(),
            "msg".to_string(),
            "--json".to_string(),
            "event-stream".to_string(),
        ];
        let Ok(mut child) = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let Some(stdout) = child.stdout.take() else {
            return;
        };
        for line in std::io::BufReader::new(stdout).lines() {
            match line {
                Ok(line) => {
                    // niri sends many event types; only window/workspace changes
                    // move focus, so only then re-query the focused window.
                    if line.contains("Window") || line.contains("Workspace") {
                        if let Some(snapshot) = self.query_focused() {
                            *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        let _ = child.wait();
    }
}

impl ContextProvider for NiriProvider {
    fn name(&self) -> &str {
        "niri"
    }

    /// Queries the focused window fresh on every call so routing sees the live
    /// focus, matching `CommandProvider`. If the query fails, the last good
    /// value is returned rather than a generic context. (The event watcher keeps
    /// the cache warm purely as that fallback.)
    fn snapshot(&self) -> JsonValue {
        if let Some(snapshot) = self.query_focused() {
            *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = snapshot.clone();
            return snapshot;
        }
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn niri_context(value: &JsonValue) -> JsonValue {
    let app_id = value.get("app_id").cloned().unwrap_or(JsonValue::Null);
    let has_app = app_id.as_str().is_some_and(|text| !text.is_empty());
    json!({
        "app_id": app_id,
        "title": value.get("title").cloned().unwrap_or(JsonValue::Null),
        "pid": value.get("pid").cloned().unwrap_or(JsonValue::Null),
        "kind": if has_app { "app" } else { "generic" },
    })
}
