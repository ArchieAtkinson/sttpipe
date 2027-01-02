//! Context providers report the currently focused window/pane so routing and
//! editor plugins can decide where output goes. `none` is the default and
//! reproduces the pre-existing "whatever is focused" behaviour; `command` runs
//! a configured query and maps its JSON onto a small context object.

use super::{run_process_cancellable, RunOptions};
use serde_json::{json, Value as JsonValue};
use std::sync::Arc;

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
