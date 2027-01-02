//! Input backends deliver text and key presses to a target. `wtype` is the
//! default and universal fallback; terminal multiplexers and plugin backends
//! can be registered alongside it. A target carries the backend name (and any
//! backend-specific fields such as a session or pane id).

use super::{run_process_cancellable, RunOptions};
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, RwLock};

/// A destination for text and key input.
pub trait InputBackend: Send + Sync {
    /// Stable backend name (`wtype`, `zellij`, or a plugin name).
    fn name(&self) -> &str;
    /// Sends text to `target`. `target` is the resolved target object.
    fn text(&self, target: &JsonValue, text: &str) -> Result<(), String>;
    /// Sends one key (with optional modifiers) to `target`.
    fn key(&self, target: &JsonValue, name: &str, mods: &[String]) -> Result<(), String>;
    /// Whether the target's focused pane satisfies its `match` guard, when the
    /// backend can tell. `None` (the default) means "no opinion": the route
    /// resolver keeps the route. `Some(false)` lets a route decline selection so
    /// resolution falls through to the next route or the default backend.
    fn pane_matches(&self, _target: &JsonValue) -> Option<bool> {
        None
    }
}

/// Registry of input backends plus the backend used when a target names none.
pub struct InputService {
    default: String,
    backends: RwLock<BTreeMap<String, Arc<dyn InputBackend>>>,
}

impl InputService {
    pub fn new(default: impl Into<String>) -> Self {
        Self {
            default: default.into(),
            backends: RwLock::new(BTreeMap::new()),
        }
    }

    pub fn default_backend(&self) -> &str {
        &self.default
    }

    /// Registers a backend. Returns `false` when the name is already taken.
    pub fn register(&self, backend: Arc<dyn InputBackend>) -> bool {
        let mut backends = self.backends.write().unwrap_or_else(|e| e.into_inner());
        if backends.contains_key(backend.name()) {
            return false;
        }
        backends.insert(backend.name().to_string(), backend);
        true
    }

    pub fn names(&self) -> Vec<String> {
        self.backends
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    fn backend_for(&self, target: Option<&JsonValue>) -> Result<Arc<dyn InputBackend>, String> {
        let name = target
            .and_then(|target| target.get("backend"))
            .and_then(JsonValue::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.default);
        self.backends
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown input backend: {name}"))
    }

    pub fn send_text(&self, target: Option<&JsonValue>, text: &str) -> Result<(), String> {
        let backend = self.backend_for(target)?;
        let owned = target.cloned().unwrap_or(JsonValue::Null);
        backend.text(&owned, text)
    }

    pub fn send_key(
        &self,
        target: Option<&JsonValue>,
        name: &str,
        mods: &[String],
    ) -> Result<(), String> {
        let backend = self.backend_for(target)?;
        let owned = target.cloned().unwrap_or(JsonValue::Null);
        backend.key(&owned, name, mods)
    }

    /// Asks the target's backend whether its focused pane satisfies the target's
    /// `match` guard. `None` means the backend has no opinion.
    pub fn pane_matches(&self, target: &JsonValue) -> Option<bool> {
        self.backend_for(Some(target)).ok()?.pane_matches(target)
    }
}

/// The `wtype`-compatible backend: text and keys are sent with the existing
/// `wtype_bin` argv, so this preserves the current typing behaviour exactly.
pub struct WtypeBackend {
    argv: Vec<String>,
}

impl WtypeBackend {
    pub fn new(argv: Vec<String>) -> Self {
        Self { argv }
    }

    fn run(&self, extra: Vec<String>) -> Result<(), String> {
        let mut argv = self.argv.clone();
        argv.extend(extra);
        run_input(argv)
    }
}

impl InputBackend for WtypeBackend {
    fn name(&self) -> &str {
        "wtype"
    }

    fn text(&self, _target: &JsonValue, text: &str) -> Result<(), String> {
        self.run(vec!["--".to_string(), sanitize_text(text)])
    }

    fn key(&self, _target: &JsonValue, name: &str, mods: &[String]) -> Result<(), String> {
        let mut extra = Vec::new();
        for modifier in mods {
            extra.push("-M".to_string());
            extra.push(modifier.clone());
        }
        extra.push("-k".to_string());
        extra.push(name.to_string());
        for modifier in mods {
            extra.push("-m".to_string());
            extra.push(modifier.clone());
        }
        self.run(extra)
    }
}

/// A backend defined entirely by configured command templates. `text` appends
/// the text to `text_argv`; `key` appends the modifier flags then the key name
/// to `key_argv`.
pub struct CommandBackend {
    text_argv: Vec<String>,
    key_argv: Vec<String>,
}

impl CommandBackend {
    pub fn new(text_argv: Vec<String>, key_argv: Vec<String>) -> Self {
        Self {
            text_argv,
            key_argv,
        }
    }
}

impl InputBackend for CommandBackend {
    fn name(&self) -> &str {
        "command"
    }

    fn text(&self, _target: &JsonValue, text: &str) -> Result<(), String> {
        let mut argv = self.text_argv.clone();
        argv.push(text.to_string());
        run_input(argv)
    }

    fn key(&self, _target: &JsonValue, name: &str, mods: &[String]) -> Result<(), String> {
        let mut argv = self.key_argv.clone();
        for modifier in mods {
            argv.push(modifier.clone());
        }
        argv.push(name.to_string());
        run_input(argv)
    }
}

/// The pane title the compositor reports, taken from a Zellij window title of
/// the form `"<session> | <pane title>"`. `None` when the title is empty.
fn window_pane_part(target: &JsonValue) -> Option<&str> {
    let title = target
        .get("context")
        .and_then(|context| context.get("title"))
        .and_then(JsonValue::as_str)?;
    let part = title
        .split_once(" | ")
        .map(|(_, rest)| rest)
        .unwrap_or(title)
        .trim();
    (!part.is_empty()).then_some(part)
}

/// When the target carries a `match`, the focused pane must look like the
/// intended application: its `title` or `pane_command` must contain one of the
/// `|`-separated alternatives. This is the "Helix is selected" guarantee: a
/// route can paste only when the focused pane is actually the editor.
fn check_pane_match(target: &JsonValue, pane: &JsonValue) -> Result<(), String> {
    let Some(matcher) = target.get("match").and_then(JsonValue::as_str) else {
        return Ok(());
    };
    let alternatives: Vec<&str> = matcher.split('|').filter(|part| !part.is_empty()).collect();
    if alternatives.is_empty() {
        return Ok(());
    }
    let haystack = [pane.get("title"), pane.get("pane_command")];
    if alternatives.iter().any(|alternative| {
        haystack
            .iter()
            .flatten()
            .filter_map(|value| value.as_str())
            .any(|value| value.contains(alternative))
    }) {
        Ok(())
    } else {
        Err(format!("focused zellij pane does not match {matcher:?}"))
    }
}

/// Removes bracketed-paste delimiters from dictated text so an embedded
/// `\x1b[201~` cannot terminate the paste early and let the remaining bytes
/// through as ordinary terminal input.
fn sanitize_text(text: &str) -> String {
    text.replace("\u{1b}[200~", "").replace("\u{1b}[201~", "")
}

/// Removes ANSI CSI escape sequences (`ESC [ … final-byte`) so colourised CLI
/// output parses as plain text. Zellij colourises `list-sessions` even when
/// stdout is a pipe, so session names must be stripped before comparison.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Runs one backend command, mapping failure onto a human-readable error.
fn run_input(argv: Vec<String>) -> Result<(), String> {
    if argv.is_empty() {
        return Err("input command is empty".to_string());
    }
    let result = run_process_cancellable(&argv, &RunOptions::default(), None);
    if result.error.is_none() && !result.timed_out && result.code == Some(0) {
        return Ok(());
    }
    if let Some(error) = result.error {
        return Err(error);
    }
    if result.timed_out {
        return Err("timed out".to_string());
    }
    if result.stderr.is_empty() {
        Err(format!("exit status {:?}", result.code))
    } else {
        Err(format!("exit status {:?}: {}", result.code, result.stderr))
    }
}

/// Zellij backend: text is delivered as a bracketed paste to a specific pane
/// (`action paste`), keys as `action send-keys`. The session comes from the
/// target, then the backend default, then the sole session.
pub struct ZellijBackend {
    program: String,
    session: Option<String>,
    /// `(context key, session)` — the context key is the focused window's
    /// identity, so moving focus to a different window/session re-resolves
    /// rather than reusing the previous session.
    cache: Mutex<Option<(String, String)>>,
}

impl ZellijBackend {
    pub fn new(program: String, session: Option<String>) -> Self {
        Self {
            program,
            session,
            cache: Mutex::new(None),
        }
    }

    fn base_argv(&self, session: &str) -> Vec<String> {
        vec![
            self.program.clone(),
            "--session".to_string(),
            session.to_string(),
        ]
    }

    fn live_sessions(&self) -> Result<Vec<String>, String> {
        let argv = vec![self.program.clone(), "list-sessions".to_string()];
        let result = run_process_cancellable(&argv, &RunOptions::default(), None);
        Ok(result
            .stdout
            .lines()
            .map(strip_ansi)
            .filter(|line| !line.contains("EXITED"))
            .filter_map(|line| line.split_whitespace().next().map(str::to_string))
            .filter(|name| !name.is_empty())
            .collect())
    }

    /// The focused window's identity, used to invalidate the session cache
    /// when focus moves to a different window.
    fn context_key(target: &JsonValue) -> String {
        let get = |field: &str| {
            target
                .get("context")
                .and_then(|context| context.get(field))
                .map(|value| value.to_string())
                .unwrap_or_default()
        };
        format!("{}|{}|{}", get("app_id"), get("title"), get("pid"))
    }

    /// Zellij sets the outer window title to `"<session> | <pane title>"`; only
    /// the leading segment before the first `" | "` is trusted as the session
    /// name (a token match deeper in the title would select the wrong session).
    fn session_from_title(&self, target: &JsonValue, live: &[String]) -> Option<String> {
        let title = target
            .get("context")
            .and_then(|context| context.get("title"))
            .and_then(JsonValue::as_str)?;
        let leading = title.split(" | ").next().map(str::trim)?;
        if !leading.is_empty() && live.iter().any(|session| session == leading) {
            return Some(leading.to_string());
        }
        None
    }

    /// Last resort when the title doesn't identify a session: the live session
    /// whose focused pane matches the route's `match`. When several match, the
    /// window title's pane part breaks the tie.
    fn scan_sessions(&self, target: &JsonValue, live: &[String]) -> Option<String> {
        let matcher = target.get("match").and_then(JsonValue::as_str)?;
        let alternatives: Vec<&str> = matcher.split('|').filter(|part| !part.is_empty()).collect();
        if alternatives.is_empty() {
            return None;
        }
        let window_title = target
            .get("context")
            .and_then(|context| context.get("title"))
            .and_then(JsonValue::as_str);
        let mut candidates: Vec<(String, String)> = Vec::new();
        for session in live {
            let Some(pane) = self.focused_pane(session, target) else {
                continue;
            };
            let title = pane.get("title").and_then(JsonValue::as_str).unwrap_or("");
            let command = pane
                .get("pane_command")
                .and_then(JsonValue::as_str)
                .unwrap_or("");
            if alternatives
                .iter()
                .any(|alternative| title.contains(alternative) || command.contains(alternative))
            {
                candidates.push((session.clone(), title.to_string()));
            }
        }
        if candidates.len() == 1 {
            return Some(candidates.remove(0).0);
        }
        if candidates.len() > 1 {
            if let Some(window_title) = window_title {
                let pane_part = window_title
                    .split_once(" | ")
                    .map(|(_, rest)| rest)
                    .unwrap_or(window_title)
                    .trim();
                let refined: Vec<&(String, String)> = candidates
                    .iter()
                    .filter(|(_, title)| {
                        let title = title.trim();
                        !title.is_empty()
                            && (title == pane_part
                                || pane_part.contains(title)
                                || title.contains(pane_part))
                    })
                    .collect();
                if refined.len() == 1 {
                    return Some(refined[0].0.clone());
                }
            }
        }
        None
    }

    /// The pane the attached client is actually focused on, from
    /// `zellij action list-clients`. Zellij's per-pane `is_focused` is `true`
    /// for the focused pane of *each* tab and layer, so it cannot name the
    /// client's pane; `list-clients` can.
    fn client_pane_id(&self, session: &str) -> Option<u64> {
        let argv = vec![
            self.program.clone(),
            "--session".to_string(),
            session.to_string(),
            "action".to_string(),
            "list-clients".to_string(),
        ];
        let result = run_process_cancellable(&argv, &RunOptions::default(), None);
        for line in result.stdout.lines() {
            // "CLIENT_ID ZELLIJ_PANE_ID RUNNING_COMMAND"
            let Some(field) = line.split_whitespace().nth(1) else {
                continue;
            };
            if let Some(id) = strip_ansi(field)
                .strip_prefix("terminal_")
                .and_then(|id| id.parse::<u64>().ok())
            {
                return Some(id);
            }
        }
        None
    }

    /// The focused, non-plugin pane of a session. Zellij's per-pane
    /// `is_focused` is `true` for the focused pane of *every* tab and layer, so
    /// it cannot name the client's pane; prefer the compositor's window title
    /// (`"<session> | <pane title>"`), then the client's pane (`list-clients`),
    /// and fall back to the first focused, selectable pane.
    fn focused_pane(&self, session: &str, target: &JsonValue) -> Option<JsonValue> {
        let mut argv = self.base_argv(session);
        for arg in ["action", "list-panes", "--json", "--all"] {
            argv.push(arg.to_string());
        }
        let result = run_process_cancellable(&argv, &RunOptions::default(), None);
        let panes: JsonValue = serde_json::from_str(&result.stdout).ok()?;
        let panes = panes.as_array()?;
        let candidates = || {
            panes
                .iter()
                .filter(|pane| pane.get("is_plugin").and_then(JsonValue::as_bool) == Some(false))
        };
        if let Some(pane_part) = window_pane_part(target) {
            if let Some(pane) = candidates().find(|pane| {
                let title = pane
                    .get("title")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .trim();
                !title.is_empty()
                    && (title == pane_part
                        || pane_part.contains(title)
                        || title.contains(pane_part))
            }) {
                return Some(pane.clone());
            }
        }
        if let Some(id) = self.client_pane_id(session) {
            if let Some(pane) =
                candidates().find(|pane| pane.get("id").and_then(JsonValue::as_u64) == Some(id))
            {
                return Some(pane.clone());
            }
        }
        candidates()
            .find(|pane| {
                pane.get("is_focused").and_then(JsonValue::as_bool) == Some(true)
                    && pane.get("is_selectable").and_then(JsonValue::as_bool) == Some(true)
            })
            .cloned()
    }

    fn clear_cache(&self) {
        *self.cache.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn resolve_session(&self, target: &JsonValue) -> Result<String, String> {
        if let Some(session) = target
            .get("session")
            .and_then(JsonValue::as_str)
            .filter(|session| !session.is_empty() && *session != "auto")
        {
            return Ok(session.to_string());
        }
        if let Some(session) = &self.session {
            if session != "auto" {
                return Ok(session.clone());
            }
        }
        let key = Self::context_key(target);
        if let Some((cached_key, cached)) =
            self.cache.lock().unwrap_or_else(|e| e.into_inner()).clone()
        {
            if cached_key == key {
                return Ok(cached);
            }
        }
        let live = self.live_sessions()?;
        let chosen = self
            .session_from_title(target, &live)
            .or_else(|| {
                if live.len() == 1 {
                    Some(live[0].clone())
                } else {
                    None
                }
            })
            .or_else(|| self.scan_sessions(target, &live));
        match chosen {
            Some(session) => {
                *self.cache.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((key, session.clone()));
                Ok(session)
            }
            None if live.is_empty() => Err("no zellij session found".to_string()),
            None => {
                let title = target
                    .get("context")
                    .and_then(|context| context.get("title"))
                    .and_then(JsonValue::as_str)
                    .unwrap_or("");
                Err(format!(
                    "could not determine zellij session (window title {title:?}; {} live: {}); set `session` on the route",
                    live.len(),
                    live.join(", ")
                ))
            }
        }
    }

    fn resolve_pane(&self, session: &str, target: &JsonValue) -> Result<String, String> {
        if let Some(pane) = target
            .get("pane")
            .and_then(JsonValue::as_str)
            .filter(|pane| !pane.is_empty())
        {
            return Ok(pane.to_string());
        }
        let pane = self
            .focused_pane(session, target)
            .ok_or_else(|| "no focused zellij pane".to_string())?;
        check_pane_match(target, &pane)?;
        let id = pane
            .get("id")
            .and_then(JsonValue::as_u64)
            .ok_or_else(|| "zellij pane has no id".to_string())?;
        Ok(format!("terminal_{id}"))
    }
}

impl InputBackend for ZellijBackend {
    fn name(&self) -> &str {
        "zellij"
    }

    fn text(&self, target: &JsonValue, text: &str) -> Result<(), String> {
        let result = (|| {
            let session = self.resolve_session(target)?;
            let pane = self.resolve_pane(&session, target)?;
            let mut argv = self.base_argv(&session);
            for arg in ["action", "paste", "--pane-id"] {
                argv.push(arg.to_string());
            }
            argv.push(pane);
            argv.push("--".to_string());
            argv.push(sanitize_text(text));
            run_input(argv)
        })();
        if result.is_err() {
            self.clear_cache();
        }
        result
    }

    fn key(&self, target: &JsonValue, name: &str, mods: &[String]) -> Result<(), String> {
        let result = (|| {
            let session = self.resolve_session(target)?;
            let pane = self.resolve_pane(&session, target)?;
            let mut argv = self.base_argv(&session);
            for arg in ["action", "send-keys", "--pane-id"] {
                argv.push(arg.to_string());
            }
            argv.push(pane);
            argv.push(zellij_key(name, mods));
            run_input(argv)
        })();
        if result.is_err() {
            self.clear_cache();
        }
        result
    }

    fn pane_matches(&self, target: &JsonValue) -> Option<bool> {
        target.get("match").and_then(JsonValue::as_str)?;
        let session = self.resolve_session(target).ok()?;
        let pane = self.focused_pane(&session, target)?;
        Some(check_pane_match(target, &pane).is_ok())
    }
}

/// Maps a wtype-style key name and modifiers onto a Zellij key token.
fn zellij_key(name: &str, mods: &[String]) -> String {
    let base = match name {
        "Escape" | "Esc" => "Esc",
        "Return" | "Enter" => "Enter",
        "BackSpace" | "Backspace" => "Backspace",
        other => other,
    };
    if mods.is_empty() {
        return base.to_string();
    }
    let mut parts: Vec<String> = mods
        .iter()
        .map(|modifier| modifier.to_lowercase())
        .collect();
    parts.push(base.to_string());
    parts.join(" ")
}
