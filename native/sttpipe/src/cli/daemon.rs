use serde_json::{Map, Value};
use std::sync::{Arc, Mutex, Weak};
use sttpipe_toolkit::dictation::Daemon;
use sttpipe_toolkit::plugin::dispatch::ActionSink;
use sttpipe_toolkit::stream::Action;

struct DaemonRef {
    daemon: Mutex<Option<Weak<Daemon>>>,
}

impl DaemonRef {
    fn new() -> Self {
        Self {
            daemon: Mutex::new(None),
        }
    }

    fn attach(&self, daemon: &Arc<Daemon>) {
        *self
            .daemon
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::downgrade(daemon));
    }

    fn upgrade(&self) -> Option<Arc<Daemon>> {
        self.daemon
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
    }
}

pub(crate) struct DaemonActions {
    daemon: DaemonRef,
}

impl DaemonActions {
    pub(crate) fn new() -> Self {
        Self {
            daemon: DaemonRef::new(),
        }
    }

    pub(crate) fn attach(&self, daemon: &Arc<Daemon>) {
        self.daemon.attach(daemon);
    }

    fn upgrade(&self) -> Option<Arc<Daemon>> {
        self.daemon.upgrade()
    }
}

impl ActionSink for DaemonActions {
    fn apply(&self, actions: Vec<Action>) {
        if let Some(daemon) = self.upgrade() {
            daemon.apply_actions(actions);
        }
    }

    fn apply_for_session(&self, session: u64, actions: Vec<Action>) {
        if let Some(daemon) = self.upgrade() {
            daemon.apply_actions_for_session(session, actions);
        }
    }

    fn fatal(&self, message: String) {
        if let Some(daemon) = self.upgrade() {
            // A transformer callback runs while the daemon lock is held, so
            // locking the daemon here would deadlock. Apply the fatal failure
            // on a fresh thread after the callback unwinds.
            let _ = std::thread::Builder::new()
                .name("plugin-fatal".to_string())
                .spawn(move || daemon.fatal_plugin_failure(message));
        }
    }
}

pub(crate) struct DaemonQueries {
    daemon: DaemonRef,
}

impl DaemonQueries {
    pub(crate) fn new() -> Self {
        Self {
            daemon: DaemonRef::new(),
        }
    }

    pub(crate) fn attach(&self, daemon: &Arc<Daemon>) {
        self.daemon.attach(daemon);
    }

    fn upgrade(&self) -> Option<Arc<Daemon>> {
        self.daemon.upgrade()
    }

    pub(crate) fn status(&self) -> Value {
        self.upgrade()
            .map(|daemon| daemon.plugin_status())
            .unwrap_or(Value::Null)
    }

    pub(crate) fn timeline(&self) -> Value {
        self.upgrade()
            .map(|daemon| daemon.plugin_timeline())
            .unwrap_or(Value::Null)
    }

    pub(crate) fn session(&self) -> u64 {
        self.upgrade()
            .map(|daemon| daemon.plugin_session_generation())
            .unwrap_or(0)
    }

    pub(crate) fn speech(&self) -> Value {
        self.upgrade()
            .map(|daemon| daemon.plugin_speech())
            .unwrap_or(Value::Null)
    }
}

pub(crate) fn dispatch_request(daemon: &Daemon, request: Value) -> Value {
    let Some(object) = request.as_object() else {
        return error_reply("unknown command: null".to_string());
    };
    let Some(command) = object.get("cmd").and_then(Value::as_str) else {
        let display = match object.get("cmd") {
            Some(Value::String(value)) => value.clone(),
            Some(Value::Null) | None => "null".to_string(),
            Some(other) => other.to_string(),
        };
        return error_reply(format!("unknown command: {display}"));
    };
    match command {
        "tag" => match object.get("tag") {
            Some(Value::String(value)) => daemon.tag(value),
            Some(Value::Null) | None => error_reply("tag requires a name".to_string()),
            Some(_) => error_reply("tag must be a string".to_string()),
        },
        "session-toggle" => daemon.session_toggle(),
        "status" => daemon.status(),
        "timeline" => daemon.timeline(),
        "display" => daemon.display(),
        "command" => {
            let name = match object.get("name") {
                Some(Value::String(value)) if !value.is_empty() => value.clone(),
                Some(Value::String(_)) => {
                    return error_reply("command name must not be empty".to_string())
                }
                _ => return error_reply("command requires a name".to_string()),
            };
            let args = match object.get("args") {
                Some(Value::Object(args)) => args.clone(),
                None | Some(Value::Null) => Map::new(),
                _ => return error_reply("command args must be an object".to_string()),
            };
            daemon.command(&name, args)
        }
        other => error_reply(format!("unknown command: {other}")),
    }
}

fn error_reply(message: String) -> Value {
    serde_json::json!({"ok": false, "error": message})
}
