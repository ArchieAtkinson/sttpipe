use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

pub const DEFAULT_PLAYER_CMD: &[&str] = &["pw-play"];
pub const DEFAULT_MODEL_NAME: &str = "nemotron-speech-streaming-en-0.6b-Q8_0.gguf";
pub const STREAM_MODES: &[&str] = &["cache_aware", "buffered"];
pub const HOOK_EVENTS: &[&str] = &[
    "session_start",
    "session_stop",
    "segment_final",
    "tag",
    "marker",
    "command",
    "end_paragraph",
    "session_toggle",
    "error",
    "silence",
    "silence_start",
    "silence_tick",
    "silence_end",
];
pub const WORKER_RELATIVE_PATH: &str =
    "native/target/release/voice-bridge-stt-worker";
pub const DEFAULT_OVERLAY_BINDS: &[(&str, &str)] = &[
    ("Mod+Alt+V", "talk"),
    ("Mod+Alt+1", "prose"),
    ("Mod+Alt+2", "comment"),
    ("Mod+Alt+3", "thought"),
    ("Mod+Alt+Return", "paragraph"),
    ("Mod+Alt+M", "marker"),
];
pub const DEFAULT_PLUGINS: &[&str] = &["markdown", "helix", "hooks", "cues"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayBind {
    pub keys: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandsConfig {
    pub guard: Option<String>,
    pub phrases: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    pub socket_path: PathBuf,
    pub wtype_bin: String,
    pub key_delay_ms: i64,
    pub player_cmd: Vec<String>,
    pub cue_dir: PathBuf,
    pub markers_path: PathBuf,
    pub capture_bin: String,
    pub capture_target: Option<String>,
    pub stt_worker_bin: String,
    pub model_path: PathBuf,
    pub stt_stream_mode: String,
    pub stt_att_right: i64,
    pub stt_feed_ms: i64,
    pub stt_backend: String,
    pub stt_perf_log: bool,
    pub stt_left_ms: i64,
    pub stt_chunk_ms: i64,
    pub stt_right_ms: i64,
    pub stream_output: bool,
    pub niri_config_path: PathBuf,
    pub overlay_binds: Option<Vec<OverlayBind>>,
    pub plugin_dir: PathBuf,
    pub plugins: Vec<String>,
    pub hook_timeout_ms: i64,
    pub hooks: BTreeMap<String, Vec<String>>,
    pub commands: CommandsConfig,
    pub silence_threshold: f64,
    pub silence_tick_ms: i64,
    pub plugin_config: serde_json::Map<String, JsonValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// Environment variables used by config loading, abstracted for tests.
#[derive(Debug, Clone, Default)]
pub struct Env {
    vars: BTreeMap<String, String>,
}

impl Env {
    pub fn from_process() -> Self {
        Self {
            vars: std::env::vars().collect(),
        }
    }

    pub fn new(vars: impl IntoIterator<Item = (String, String)>) -> Self {
        Self {
            vars: vars.into_iter().collect(),
        }
    }

    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self::new(
            pairs
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_string())),
        )
    }

    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(key.into(), value.into());
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars.get(key).map(String::as_str)
    }

    pub fn home(&self) -> PathBuf {
        match self.get("HOME") {
            Some(home) => PathBuf::from(home),
            None => PathBuf::from(std::env::var("HOME").unwrap_or_default()),
        }
    }
}

fn xdg_dir(env: &Env, key: &str, fallback: PathBuf) -> PathBuf {
    match env.get(key).filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => fallback,
    }
}

fn expand_tilde(value: &str, home: &Path) -> PathBuf {
    if value == "~" {
        home.to_path_buf()
    } else if let Some(rest) = value.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(value)
    }
}

pub fn state_dir(env: &Env) -> PathBuf {
    let home = env.home();
    let state_home = xdg_dir(env, "XDG_STATE_HOME", home.join(".local").join("state"));
    state_home.join("voice-bridge")
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn executable_in_path(binary: &str) -> bool {
    if binary.contains('/') {
        return is_executable_file(Path::new(binary));
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(binary)))
}

fn executable_path(path: &Path) -> Option<String> {
    if !is_executable_file(path) {
        return None;
    }
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Some(canonical.to_string_lossy().into_owned());
    }
    Some(path.to_string_lossy().into_owned())
}

fn resolve_worker_bin_with(
    binary: &str,
    exe_dir: Option<&Path>,
    manifest_dir: &Path,
) -> String {
    if executable_in_path(binary) {
        return binary.to_string();
    }
    if !binary.contains('/') {
        if let Some(dir) = exe_dir {
            if let Some(path) = executable_path(&dir.join(binary)) {
                return path;
            }
        }
    }
    let candidate = manifest_dir.join("../..").join(WORKER_RELATIVE_PATH);
    if let Some(path) = executable_path(&candidate) {
        return path;
    }
    binary.to_string()
}

pub fn resolve_worker_bin(binary: &str) -> String {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    resolve_worker_bin_with(
        binary,
        exe_dir.as_deref(),
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )
}

fn parse_overlay_binds(value: &toml::Value) -> Result<Vec<OverlayBind>, ConfigError> {
    let Some(entries) = value.as_array() else {
        return Err(ConfigError(
            "overlay_binds must be a list of { keys, label } tables".to_string(),
        ));
    };
    let mut binds = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(table) = entry.as_table() else {
            return Err(ConfigError(
                "overlay_binds entries must be { keys, label } tables".to_string(),
            ));
        };
        let keys = table.get("keys").and_then(toml::Value::as_str);
        let label = table.get("label").and_then(toml::Value::as_str);
        let (Some(keys), Some(label)) = (keys, label) else {
            return Err(ConfigError(
                "overlay_binds entries need non-empty string keys and label".to_string(),
            ));
        };
        let keys = keys.trim();
        let label = label.trim();
        if keys.is_empty() || label.is_empty() {
            return Err(ConfigError(
                "overlay_binds entries need non-empty string keys and label".to_string(),
            ));
        }
        binds.push(OverlayBind {
            keys: keys.to_string(),
            label: label.to_string(),
        });
    }
    Ok(binds)
}

fn string_field<'a>(
    table: &'a toml::Table,
    key: &str,
) -> Result<Option<&'a str>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value.as_str())),
        Some(_) => Err(ConfigError(format!("{key} must be a string"))),
    }
}

fn int_field(table: &toml::Table, key: &str) -> Result<Option<i64>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Integer(value)) => Ok(Some(*value)),
        Some(_) => Err(ConfigError(format!("{key} must be an integer"))),
    }
}

fn bool_field(table: &toml::Table, key: &str) -> Result<Option<bool>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Boolean(value)) => Ok(Some(*value)),
        Some(_) => Err(ConfigError(format!("{key} must be a boolean"))),
    }
}

fn string_list(table: &toml::Table, key: &str) -> Result<Option<Vec<String>>, ConfigError> {
    match table.get(key) {
        None => Ok(None),
        Some(toml::Value::Array(items)) => {
            let mut values = Vec::with_capacity(items.len());
            for item in items {
                let toml::Value::String(value) = item else {
                    return Err(ConfigError(format!("{key} entries must be strings")));
                };
                values.push(value.clone());
            }
            Ok(Some(values))
        }
        Some(_) => Err(ConfigError(format!(
            "{key} must be a list of strings"
        ))),
    }
}

fn default_config(env: &Env) -> Config {
    let home = env.home();
    let runtime_dir = env.get("XDG_RUNTIME_DIR").filter(|value| !value.is_empty());
    let socket_path = match runtime_dir {
        Some(dir) => PathBuf::from(dir).join("voice-bridge.sock"),
        None => {
            let uid = unsafe { libc::getuid() };
            std::env::temp_dir().join(format!("voice-bridge-{uid}.sock"))
        }
    };
    let state_home = xdg_dir(env, "XDG_STATE_HOME", home.join(".local").join("state"));
    let cache_home = xdg_dir(env, "XDG_CACHE_HOME", home.join(".cache"));
    let data_home = xdg_dir(env, "XDG_DATA_HOME", home.join(".local").join("share"));
    let config_home = xdg_dir(env, "XDG_CONFIG_HOME", home.join(".config"));
    let niri_config_path = match env.get("NIRI_CONFIG").filter(|value| !value.is_empty()) {
        Some(value) => expand_tilde(value, &home),
        None => config_home.join("niri").join("config.kdl"),
    };
    Config {
        socket_path,
        wtype_bin: "wtype".to_string(),
        key_delay_ms: 25,
        player_cmd: DEFAULT_PLAYER_CMD.iter().map(|s| s.to_string()).collect(),
        cue_dir: cache_home.join("voice-bridge").join("cues"),
        markers_path: state_home.join("voice-bridge").join("markers.md"),
        capture_bin: "pw-record".to_string(),
        capture_target: None,
        stt_worker_bin: resolve_worker_bin("voice-bridge-stt-worker"),
        model_path: data_home
            .join("com.pais.handy")
            .join("models")
            .join(DEFAULT_MODEL_NAME),
        stt_stream_mode: "cache_aware".to_string(),
        stt_att_right: 6,
        stt_feed_ms: 160,
        stt_backend: "auto".to_string(),
        stt_perf_log: false,
        stt_left_ms: 5600,
        stt_chunk_ms: 1040,
        stt_right_ms: 1040,
        stream_output: true,
        niri_config_path,
        overlay_binds: None,
        plugin_dir: config_home.join("voice-bridge").join("plugins"),
        plugins: DEFAULT_PLUGINS.iter().map(|s| s.to_string()).collect(),
        hook_timeout_ms: 2000,
        hooks: BTreeMap::new(),
        commands: CommandsConfig::default(),
        silence_threshold: 0.05,
        silence_tick_ms: 250,
        plugin_config: serde_json::Map::new(),
    }
}

pub fn load_config(path: Option<&Path>, env: &Env) -> Result<Config, ConfigError> {
    let home = env.home();
    let mut config = default_config(env);
    let path = match path {
        Some(path) => path.to_path_buf(),
        None => {
            let config_home = xdg_dir(env, "XDG_CONFIG_HOME", home.join(".config"));
            config_home.join("voice-bridge").join("config.toml")
        }
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(config),
        Err(error) => {
            return Err(ConfigError(format!(
                "failed to read {}: {error}",
                path.display()
            )))
        }
    };
    let value: toml::Value = toml::from_str(&text).map_err(|error| ConfigError(error.to_string()))?;
    let Some(data) = value.as_table() else {
        return Err(ConfigError("config root must be a table".to_string()));
    };

    for key in [
        "socket_path",
        "cue_dir",
        "markers_path",
        "model_path",
        "niri_config_path",
        "plugin_dir",
    ] {
        if let Some(value) = string_field(data, key)? {
            let path = expand_tilde(value, &home);
            match key {
                "socket_path" => config.socket_path = path,
                "cue_dir" => config.cue_dir = path,
                "markers_path" => config.markers_path = path,
                "model_path" => config.model_path = path,
                "niri_config_path" => config.niri_config_path = path,
                "plugin_dir" => config.plugin_dir = path,
                _ => unreachable!(),
            }
        }
    }
    if let Some(value) = string_field(data, "wtype_bin")? {
        config.wtype_bin = value.to_string();
    }
    if let Some(value) = string_field(data, "capture_bin")? {
        config.capture_bin = value.to_string();
    }
    if let Some(value) = string_field(data, "stt_worker_bin")? {
        config.stt_worker_bin = value.to_string();
    }
    if let Some(value) = string_field(data, "stt_stream_mode")? {
        if !STREAM_MODES.contains(&value) {
            return Err(ConfigError(format!(
                "unknown stt_stream_mode: {value:?}"
            )));
        }
        config.stt_stream_mode = value.to_string();
    }
    if let Some(value) = string_field(data, "stt_backend")? {
        if !["auto", "cpu", "vulkan"].contains(&value) {
            return Err(ConfigError(format!("unknown stt_backend: {value:?}")));
        }
        config.stt_backend = value.to_string();
    }
    if let Some(value) = string_field(data, "capture_target")? {
        config.capture_target = if value.is_empty() {
            None
        } else {
            Some(value.to_string())
        };
    }
    if let Some(items) = string_list(data, "player_cmd")? {
        config.player_cmd = items;
    }
    if let Some(items) = string_list(data, "plugins")? {
        config.plugins = items;
    }
    if let Some(value) = data.get("hooks") {
        let toml::Value::Table(hooks) = value else {
            return Err(ConfigError(
                "hooks must be a table of lists of strings".to_string(),
            ));
        };
        let mut parsed = BTreeMap::new();
        for (name, commands) in hooks {
            let commands = match commands {
                toml::Value::Array(items) => {
                    let mut values = Vec::with_capacity(items.len());
                    for item in items {
                        let toml::Value::String(value) = item else {
                            return Err(ConfigError(format!(
                                "hooks.{name} must be a list of strings"
                            )));
                        };
                        values.push(value.clone());
                    }
                    values
                }
                _ => {
                    return Err(ConfigError(format!(
                        "hooks.{name} must be a list of strings"
                    )))
                }
            };
            parsed.insert(name.clone(), commands);
        }
        config.hooks = parsed;
    }
    if let Some(value) = data.get("commands") {
        let toml::Value::Table(table) = value else {
            return Err(ConfigError(
                "commands must be a table of lists of strings".to_string(),
            ));
        };
        let mut parsed = CommandsConfig::default();
        for (key, value) in table {
            match key.as_str() {
                "guard" => match value {
                    toml::Value::String(guard) => parsed.guard = Some(guard.clone()),
                    _ => {
                        return Err(ConfigError(
                            "commands.guard must be a string".to_string(),
                        ))
                    }
                },
                "phrases" => {
                    let toml::Value::Table(phrases) = value else {
                        return Err(ConfigError(
                            "commands.phrases must be a table of lists of strings".to_string(),
                        ));
                    };
                    for (name, phrases_value) in phrases {
                        let toml::Value::Array(items) = phrases_value else {
                            return Err(ConfigError(format!(
                                "commands.phrases.{name} must be a list of strings"
                            )));
                        };
                        let mut values = Vec::with_capacity(items.len());
                        for item in items {
                            let toml::Value::String(text) = item else {
                                return Err(ConfigError(format!(
                                    "commands.phrases.{name} must be a list of strings"
                                )));
                            };
                            values.push(text.clone());
                        }
                        parsed.phrases.insert(name.clone(), values);
                    }
                }
                other => {
                    return Err(ConfigError(format!(
                        "unknown commands key: {other}"
                    )))
                }
            }
        }
        config.commands = parsed;
    }
    if let Some(value) = data.get("silence") {
        let toml::Value::Table(table) = value else {
            return Err(ConfigError(
                "silence must be a table with threshold and tick_ms".to_string(),
            ));
        };
        for (key, value) in table {
            match key.as_str() {
                "threshold" => {
                    let threshold = match value {
                        toml::Value::Float(value) => *value,
                        toml::Value::Integer(value) => *value as f64,
                        _ => {
                            return Err(ConfigError(
                                "silence.threshold must be a number".to_string(),
                            ))
                        }
                    };
                    if !threshold.is_finite() || threshold <= 0.0 || threshold > 1.0 {
                        return Err(ConfigError(
                            "silence.threshold must be between 0 and 1".to_string(),
                        ));
                    }
                    config.silence_threshold = threshold;
                }
                "tick_ms" => match value {
                    toml::Value::Integer(value) if *value > 0 => {
                        config.silence_tick_ms = *value
                    }
                    _ => {
                        return Err(ConfigError(
                            "silence.tick_ms must be a positive integer".to_string(),
                        ))
                    }
                },
                other => {
                    return Err(ConfigError(format!(
                        "unknown silence key: {other}"
                    )))
                }
            }
        }
    }
    if let Some(value) = data.get("plugin_config") {
        let toml::Value::Table(table) = value else {
            return Err(ConfigError(
                "plugin_config must be a table of plugin sections".to_string(),
            ));
        };
        let mut parsed = serde_json::Map::new();
        for (name, value) in table {
            if !matches!(value, toml::Value::Table(_)) {
                return Err(ConfigError(format!(
                    "plugin_config.{name} must be a table"
                )));
            }
            let json = serde_json::to_value(value)
                .map_err(|error| ConfigError(format!("plugin_config.{name}: {error}")))?;
            parsed.insert(name.clone(), json);
        }
        config.plugin_config = parsed;
    }
    for key in [
        "key_delay_ms",
        "hook_timeout_ms",
        "stt_att_right",
        "stt_feed_ms",
        "stt_left_ms",
        "stt_chunk_ms",
        "stt_right_ms",
    ] {
        if let Some(value) = int_field(data, key)? {
            match key {
                "key_delay_ms" => config.key_delay_ms = value,
                "hook_timeout_ms" => config.hook_timeout_ms = value,
                "stt_att_right" => config.stt_att_right = value,
                "stt_feed_ms" => config.stt_feed_ms = value,
                "stt_left_ms" => config.stt_left_ms = value,
                "stt_chunk_ms" => config.stt_chunk_ms = value,
                "stt_right_ms" => config.stt_right_ms = value,
                _ => unreachable!(),
            }
        }
    }
    if let Some(value) = bool_field(data, "stream_output")? {
        config.stream_output = value;
    }
    if let Some(value) = bool_field(data, "stt_perf_log")? {
        config.stt_perf_log = value;
    }
    if let Some(value) = data.get("overlay_binds") {
        config.overlay_binds = Some(parse_overlay_binds(value)?);
    }
    Ok(config)
}

impl Config {
    pub fn config_view(&self, env: &Env) -> JsonValue {
        let overlay_binds = match &self.overlay_binds {
            None => JsonValue::Null,
            Some(binds) => JsonValue::Array(
                binds
                    .iter()
                    .map(|bind| {
                        serde_json::json!({
                            "keys": bind.keys,
                            "label": bind.label,
                        })
                    })
                    .collect(),
            ),
        };
        let hooks: serde_json::Map<String, JsonValue> = self
            .hooks
            .iter()
            .map(|(name, commands)| (name.clone(), serde_json::json!(commands)))
            .collect();
        let mut commands = serde_json::Map::new();
        if let Some(guard) = &self.commands.guard {
            commands.insert("guard".to_string(), serde_json::json!(guard));
        }
        if !self.commands.phrases.is_empty() {
            let phrases: serde_json::Map<String, JsonValue> = self
                .commands
                .phrases
                .iter()
                .map(|(name, phrases)| (name.clone(), serde_json::json!(phrases)))
                .collect();
            commands.insert("phrases".to_string(), JsonValue::Object(phrases));
        }
        serde_json::json!({
            "state_dir": state_dir(env).to_string_lossy().into_owned(),
            "socket_path": self.socket_path.to_string_lossy().into_owned(),
            "wtype_bin": self.wtype_bin,
            "key_delay_ms": self.key_delay_ms,
            "player_cmd": self.player_cmd,
            "cue_dir": self.cue_dir.to_string_lossy().into_owned(),
            "markers_path": self.markers_path.to_string_lossy().into_owned(),
            "capture_bin": self.capture_bin,
            "capture_target": self.capture_target,
            "stt_worker_bin": self.stt_worker_bin,
            "model_path": self.model_path.to_string_lossy().into_owned(),
            "stt_stream_mode": self.stt_stream_mode,
            "stt_att_right": self.stt_att_right,
            "stt_feed_ms": self.stt_feed_ms,
            "stt_backend": self.stt_backend,
            "stt_perf_log": self.stt_perf_log,
            "stt_left_ms": self.stt_left_ms,
            "stt_chunk_ms": self.stt_chunk_ms,
            "stt_right_ms": self.stt_right_ms,
            "stream_output": self.stream_output,
            "niri_config_path": self.niri_config_path.to_string_lossy().into_owned(),
            "overlay_binds": overlay_binds,
            "plugin_dir": self.plugin_dir.to_string_lossy().into_owned(),
            "plugins": self.plugins,
            "hook_timeout_ms": self.hook_timeout_ms,
            "hooks": hooks,
            "commands": commands,
            "silence": {
                "threshold": self.silence_threshold,
                "tick_ms": self.silence_tick_ms,
            },
            "plugin_config": self.plugin_config,
        })
    }

    pub fn core_config(&self) -> crate::dictation::CoreConfig {
        use crate::dictation::{CoreConfig, SttStreamMode};
        CoreConfig {
            socket_path: self.socket_path.clone(),
            capture_bin: self.capture_bin.clone(),
            capture_target: self.capture_target.clone(),
            stt_worker_bin: self.stt_worker_bin.clone(),
            model_path: self.model_path.clone(),
            stt_stream_mode: if self.stt_stream_mode == "buffered" {
                SttStreamMode::Buffered
            } else {
                SttStreamMode::CacheAware
            },
            stt_att_right: self.stt_att_right,
            stt_feed_ms: self.stt_feed_ms,
            stt_left_ms: self.stt_left_ms,
            stt_chunk_ms: self.stt_chunk_ms,
            stt_right_ms: self.stt_right_ms,
            stt_backend: self.stt_backend.clone(),
            stt_perf_log: self.stt_perf_log,
            stream_output: self.stream_output,
            silence_threshold: self.silence_threshold as f32,
            silence_tick_ms: self.silence_tick_ms.max(1) as u64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-config-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fixture(root: &Path) -> Env {
        Env::from_pairs(&[
            ("HOME", &root.join("home").to_string_lossy()),
            ("XDG_RUNTIME_DIR", &root.join("run").to_string_lossy()),
            ("XDG_STATE_HOME", &root.join("state").to_string_lossy()),
            ("XDG_CACHE_HOME", &root.join("cache").to_string_lossy()),
        ])
    }

    fn write_config(root: &Path, body: &str) -> PathBuf {
        let path = root.join("config.toml");
        fs::write(&path, body).unwrap();
        path
    }

    #[test]
    fn worker_resolves_next_to_executable() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("worker-sibling");
        let bin_dir = root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let name = "voice-bridge-stt-worker-test-sibling";
        let worker = bin_dir.join(name);
        fs::write(&worker, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
        let resolved = resolve_worker_bin_with(name, Some(&bin_dir), &root.join("manifest"));
        assert_eq!(
            resolved,
            fs::canonicalize(&worker).unwrap().to_string_lossy()
        );
    }

    #[test]
    fn defaults_without_config_file() {
        let root = temp_dir("defaults");
        let env = fixture(&root);
        let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
        assert_eq!(config.socket_path, root.join("run").join("voice-bridge.sock"));
        assert_eq!(config.wtype_bin, "wtype");
        assert_eq!(config.key_delay_ms, 25);
        assert_eq!(config.player_cmd, vec!["pw-play".to_string()]);
        assert_eq!(
            config.cue_dir,
            root.join("cache").join("voice-bridge").join("cues")
        );
        assert_eq!(
            config.markers_path,
            root.join("state").join("voice-bridge").join("markers.md")
        );
        assert_eq!(config.capture_bin, "pw-record");
        assert_eq!(config.capture_target, None);
        assert_eq!(
            WORKER_RELATIVE_PATH,
            "native/target/release/voice-bridge-stt-worker"
        );
        assert!(config
            .stt_worker_bin
            .ends_with("voice-bridge-stt-worker"));
        assert_eq!(
            config.model_path,
            root.join("home")
                .join(".local")
                .join("share")
                .join("com.pais.handy")
                .join("models")
                .join(DEFAULT_MODEL_NAME)
        );
        assert_eq!(config.stt_stream_mode, "cache_aware");
        assert_eq!(config.stt_att_right, 6);
        assert_eq!(config.stt_feed_ms, 160);
        assert_eq!(config.stt_backend, "auto");
        assert!(!config.stt_perf_log);
        assert_eq!(
            (config.stt_left_ms, config.stt_chunk_ms, config.stt_right_ms),
            (5600, 1040, 1040)
        );
        assert!(config.stream_output);
        assert_eq!(
            config.niri_config_path,
            root.join("home").join(".config").join("niri").join("config.kdl")
        );
        assert_eq!(config.overlay_binds, None);
        assert_eq!(config.hook_timeout_ms, 2000);
        assert!(config.hooks.is_empty());
    }

    #[test]
    fn toml_overrides_and_tilde() {
        let root = temp_dir("overrides");
        let env = fixture(&root);
        let path = write_config(
            &root,
            "markers_path = \"~/markers.md\"\n\
             model_path = \"~/model.gguf\"\n\
             capture_target = \"alsa_input.usb-mic\"\n\
             player_cmd = [\"paplay\"]\n\
             stream_output = true\n\
             stt_stream_mode = \"buffered\"\n\
             stt_att_right = 13\n\
             stt_feed_ms = 80\n\
             stt_backend = \"vulkan\"\n\
             stt_perf_log = true\n\
             stt_chunk_ms = 320\n\
             stt_right_ms = 320\n\
             stt_left_ms = 5600\n\
             ignored = 1\n",
        );
        let config = load_config(Some(&path), &env).unwrap();
        assert_eq!(config.markers_path, root.join("home").join("markers.md"));
        assert_eq!(config.model_path, root.join("home").join("model.gguf"));
        assert_eq!(config.capture_target.as_deref(), Some("alsa_input.usb-mic"));
        assert_eq!(config.player_cmd, vec!["paplay".to_string()]);
        assert!(config.stream_output);
        assert_eq!(config.stt_stream_mode, "buffered");
        assert_eq!(config.stt_att_right, 13);
        assert_eq!(config.stt_feed_ms, 80);
        assert_eq!(config.stt_backend, "vulkan");
        assert!(config.stt_perf_log);
        assert_eq!(
            (config.stt_left_ms, config.stt_chunk_ms, config.stt_right_ms),
            (5600, 320, 320)
        );
        assert!(config
            .stt_worker_bin
            .ends_with("voice-bridge-stt-worker"));
    }

    #[test]
    fn niri_config_path_override() {
        let root = temp_dir("niri");
        let mut env = fixture(&root);
        let from_env = root.join("env-niri.kdl");
        env.set("NIRI_CONFIG", from_env.to_string_lossy());
        assert_eq!(
            load_config(Some(&root.join("missing.toml")), &env)
                .unwrap()
                .niri_config_path,
            from_env
        );

        let path = write_config(&root, "niri_config_path = \"~/custom-niri.kdl\"\n");
        assert_eq!(
            load_config(Some(&path), &env).unwrap().niri_config_path,
            root.join("home").join("custom-niri.kdl")
        );
    }

    #[test]
    fn overlay_binds_override() {
        let root = temp_dir("overlay-binds");
        let env = fixture(&root);
        let path = write_config(
            &root,
            "overlay_binds = [\n\
               { keys = \"Ctrl+Space\", label = \"dictate\" },\n\
               { keys = \"Ctrl+P\", label = \"prose\" },\n\
             ]\n",
        );
        let config = load_config(Some(&path), &env).unwrap();
        assert_eq!(
            config.overlay_binds,
            Some(vec![
                OverlayBind {
                    keys: "Ctrl+Space".to_string(),
                    label: "dictate".to_string()
                },
                OverlayBind {
                    keys: "Ctrl+P".to_string(),
                    label: "prose".to_string()
                },
            ])
        );
        let view = config.config_view(&env);
        assert_eq!(
            view["overlay_binds"],
            json!([
                {"keys": "Ctrl+Space", "label": "dictate"},
                {"keys": "Ctrl+P", "label": "prose"}
            ])
        );
    }

    #[test]
    fn invalid_overlay_binds_rejected() {
        let root = temp_dir("overlay-invalid");
        let env = fixture(&root);
        let cases = [
            (
                "\"not a list\"",
                "overlay_binds must be a list of { keys, label } tables",
            ),
            (
                "[{ keys = \"Ctrl+Space\" }]",
                "overlay_binds entries need non-empty string keys and label",
            ),
            (
                "[{ keys = \"Ctrl+Space\", label = \"\" }]",
                "overlay_binds entries need non-empty string keys and label",
            ),
            (
                "[{ keys = \"\", label = \"dictate\" }]",
                "overlay_binds entries need non-empty string keys and label",
            ),
            (
                "[{ keys = 1, label = \"dictate\" }]",
                "overlay_binds entries need non-empty string keys and label",
            ),
        ];
        for (value, expected) in cases {
            let path = write_config(&root, &format!("overlay_binds = {value}\n"));
            let err = load_config(Some(&path), &env).unwrap_err();
            assert_eq!(err.0, expected, "value: {value}");
        }
    }

    #[test]
    fn socket_fallback_without_xdg_runtime_dir() {
        let root = temp_dir("socket-fallback");
        let env = Env::from_pairs(&[("HOME", &root.join("home").to_string_lossy())]);
        let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
        let uid = unsafe { libc::getuid() };
        assert_eq!(
            config.socket_path.file_name().unwrap().to_string_lossy(),
            format!("voice-bridge-{uid}.sock")
        );
    }

    #[test]
    fn plugin_defaults() {
        let root = temp_dir("plugin-defaults");
        let env = fixture(&root);
        let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
        assert_eq!(
            config.plugin_dir,
            root.join("home")
                .join(".config")
                .join("voice-bridge")
                .join("plugins")
        );
        assert_eq!(
            config.plugins,
            vec![
                "markdown".to_string(),
                "helix".to_string(),
                "hooks".to_string(),
                "cues".to_string()
            ]
        );
        assert_eq!(config.hook_timeout_ms, 2000);
        assert!(config.hooks.is_empty());
        let view = config.config_view(&env);
        assert_eq!(view["state_dir"], json!(root.join("state").join("voice-bridge").to_string_lossy()));
        assert_eq!(view["plugins"], json!(["markdown", "helix", "hooks", "cues"]));
    }

    #[test]
    fn explicit_empty_plugins_disables_all() {
        let root = temp_dir("plugins-empty");
        let env = fixture(&root);
        let path = write_config(&root, "plugins = []\n");
        let config = load_config(Some(&path), &env).unwrap();
        assert!(config.plugins.is_empty());
        let view = config.config_view(&env);
        assert_eq!(view["plugins"], json!([]));
    }

    #[test]
    fn plugin_and_hook_overrides() {
        let root = temp_dir("plugin-overrides");
        let env = fixture(&root);
        let path = write_config(
            &root,
            "plugin_dir = \"~/plugins\"\n\
             plugins = [\"commands\", \"cleanup\"]\n\
             editor = \"myeditor\"\n\
             hook_timeout_ms = 500\n\
             [hooks]\n\
             segment_final = [\"~/bin/notify\"]\n\
             marker = [\"~/bin/mark --flag\"]\n",
        );
        let config = load_config(Some(&path), &env).unwrap();
        assert_eq!(config.plugin_dir, root.join("home").join("plugins"));
        assert_eq!(
            config.plugins,
            vec!["commands".to_string(), "cleanup".to_string()]
        );
        assert_eq!(config.hook_timeout_ms, 500);
        let mut expected = BTreeMap::new();
        expected.insert(
            "segment_final".to_string(),
            vec!["~/bin/notify".to_string()],
        );
        expected.insert(
            "marker".to_string(),
            vec!["~/bin/mark --flag".to_string()],
        );
        assert_eq!(config.hooks, expected);
        let view = config.config_view(&env);
        assert!(view.get("editor").is_none());
    }

    #[test]
    fn commands_table_is_parsed_into_config_view() {
        let root = temp_dir("commands-view");
        let env = fixture(&root);
        let path = write_config(
            &root,
            "[commands]\n\
             guard = \"tango\"\n\
             [commands.phrases]\n\
             marker = [\"mark\", \"mark two\"]\n\
             paragraph = [\"new paragraph\"]\n",
        );
        let config = load_config(Some(&path), &env).unwrap();
        let view = config.config_view(&env);
        assert_eq!(view["commands"]["guard"], json!("tango"));
        assert_eq!(
            view["commands"]["phrases"]["marker"],
            json!(["mark", "mark two"])
        );
        assert_eq!(
            view["commands"]["phrases"]["paragraph"],
            json!(["new paragraph"])
        );
        assert!(view["commands"]["phrases"].get("comment").is_none());
    }

    #[test]
    fn commands_defaults_to_an_empty_object_in_view() {
        let root = temp_dir("commands-defaults");
        let env = fixture(&root);
        let config = load_config(None, &env).unwrap();
        let view = config.config_view(&env);
        assert_eq!(view["commands"], json!({}));
    }

    #[test]
    fn commands_invalid_config_is_rejected() {
        let root = temp_dir("commands-invalid");
        let env = fixture(&root);
        let cases = [
            ("[commands]\ngurd = \"zulu\"\n", "unknown commands key: gurd"),
            ("[commands]\nguard = 7\n", "commands.guard must be a string"),
            (
                "[commands]\nphrases = []\n",
                "commands.phrases must be a table of lists of strings",
            ),
            (
                "[commands.phrases]\nmarker = \"mark\"\n",
                "commands.phrases.marker must be a list of strings",
            ),
            (
                "[commands.phrases]\nmarker = [\"mark\", 2]\n",
                "commands.phrases.marker must be a list of strings",
            ),
        ];
        for (index, (body, needle)) in cases.into_iter().enumerate() {
            let path = write_config(&root, body);
            let error = load_config(Some(&path), &env).unwrap_err();
            assert!(
                error.0.contains(needle),
                "case {index}: expected {needle:?} in {:?}",
                error.0
            );
        }
    }

    #[test]
    fn editor_key_is_ignored() {
        let root = temp_dir("editor-ignored");
        let env = fixture(&root);
        let path = write_config(&root, "editor = \"x\"\nplugins = [\"cues\"]\n");
        let config = load_config(Some(&path), &env).unwrap();
        assert_eq!(config.plugins, vec!["cues".to_string()]);
        let view = config.config_view(&env);
        assert!(view.get("editor").is_none());
    }

    #[test]
    fn empty_capture_target_is_none() {
        let root = temp_dir("capture-target-empty");
        let env = fixture(&root);
        let path = write_config(&root, "capture_target = \"\"\n");
        let config = load_config(Some(&path), &env).unwrap();
        assert_eq!(config.capture_target, None);
        let view = config.config_view(&env);
        assert_eq!(view["capture_target"], JsonValue::Null);
    }

    #[test]
    fn unknown_hook_event_parsed_for_plugin_validation() {
        let root = temp_dir("hook-unknown");
        let env = fixture(&root);
        let path = write_config(&root, "[hooks]\nnope = [\"/bin/true\"]\n");
        let config = load_config(Some(&path), &env).unwrap();
        assert_eq!(
            config.hooks.get("nope"),
            Some(&vec!["/bin/true".to_string()])
        );
    }

    #[test]
    fn config_view_has_all_contract_fields() {
        let root = temp_dir("view");
        let env = fixture(&root);
        let path = write_config(
            &root,
            "capture_target = \"mic\"\n\
             overlay_binds = [{ keys = \"Ctrl+O\", label = \"overlay\" }]\n",
        );
        let config = load_config(Some(&path), &env).unwrap();
        let view = config.config_view(&env);
        let keys = [
            "socket_path",
            "wtype_bin",
            "key_delay_ms",
            "player_cmd",
            "cue_dir",
            "markers_path",
            "capture_bin",
            "capture_target",
            "stt_worker_bin",
            "model_path",
            "stt_stream_mode",
            "stt_att_right",
            "stt_feed_ms",
            "stt_backend",
            "stt_perf_log",
            "stt_left_ms",
            "stt_chunk_ms",
            "stt_right_ms",
            "stream_output",
            "niri_config_path",
            "overlay_binds",
            "plugin_dir",
            "plugins",
            "hook_timeout_ms",
            "hooks",
            "commands",
            "plugin_config",
            "state_dir",
        ];
        for key in keys {
            assert!(view.get(key).is_some(), "missing config view key {key}");
        }
        assert!(view.get("editor").is_none());
        assert_eq!(view["capture_target"], json!("mic"));
        assert_eq!(view["overlay_binds"][0]["keys"], json!("Ctrl+O"));
        assert_eq!(view["plugins"], json!(["markdown", "helix", "hooks", "cues"]));
        assert_eq!(view["player_cmd"], json!(["pw-play"]));
        assert_eq!(view["stt_stream_mode"], json!("cache_aware"));
        assert_eq!(view["stream_output"], json!(true));
    }

    #[test]
    fn malformed_hooks_and_non_string_lists_rejected() {
        let root = temp_dir("config-invalid");
        let env = fixture(&root);
        let cases = [
            ("hooks = \"nope\"\n", "hooks must be a table of lists of strings"),
            (
                "[hooks]\nsegment_final = [1]\n",
                "hooks.segment_final must be a list of strings",
            ),
            (
                "[hooks]\nsegment_final = \"nope\"\n",
                "hooks.segment_final must be a list of strings",
            ),
            (
                "player_cmd = [\"pw-play\", 1]\n",
                "player_cmd entries must be strings",
            ),
            ("plugins = [\"cues\", 2]\n", "plugins entries must be strings"),
        ];
        for (body, expected) in cases {
            let path = write_config(&root, body);
            let err = load_config(Some(&path), &env).unwrap_err();
            assert_eq!(err.0, expected, "body: {body}");
        }
    }

    #[test]
    fn invalid_stt_modes_rejected() {
        let root = temp_dir("stt-invalid");
        let env = fixture(&root);
        let path = write_config(&root, "stt_stream_mode = \"nope\"\n");
        let err = load_config(Some(&path), &env).unwrap_err();
        assert!(err.0.starts_with("unknown stt_stream_mode:"), "{err}");
        let path = write_config(&root, "stt_backend = \"rocm\"\n");
        let err = load_config(Some(&path), &env).unwrap_err();
        assert!(err.0.starts_with("unknown stt_backend:"), "{err}");
    }

    #[test]
    fn silence_defaults_and_overrides() {
        let root = temp_dir("silence");
        let env = fixture(&root);
        let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
        assert_eq!(config.silence_threshold, 0.05);
        assert_eq!(config.silence_tick_ms, 250);
        let path = write_config(&root, "[silence]\nthreshold = 0.2\ntick_ms = 500\n");
        let config = load_config(Some(&path), &env).unwrap();
        assert_eq!(config.silence_threshold, 0.2);
        assert_eq!(config.silence_tick_ms, 500);
        let view = config.config_view(&env);
        assert_eq!(view["silence"]["threshold"], json!(0.2));
        assert_eq!(view["silence"]["tick_ms"], json!(500));
        let core = config.core_config();
        assert_eq!(core.silence_threshold, 0.2);
        assert_eq!(core.silence_tick_ms, 500);
    }

    #[test]
    fn invalid_silence_config_rejected() {
        let root = temp_dir("silence-invalid");
        let env = fixture(&root);
        let cases = [
            ("silence = \"nope\"\n", "silence must be a table with threshold and tick_ms"),
            ("[silence]\nthreshold = 0\n", "silence.threshold must be between 0 and 1"),
            ("[silence]\nthreshold = 2\n", "silence.threshold must be between 0 and 1"),
            ("[silence]\ntick_ms = 0\n", "silence.tick_ms must be a positive integer"),
            ("[silence]\nwat = 1\n", "unknown silence key: wat"),
        ];
        for (body, expected) in cases {
            let path = write_config(&root, body);
            let err = load_config(Some(&path), &env).unwrap_err();
            assert_eq!(err.0, expected, "body: {body}");
        }
    }

    #[test]
    fn plugin_config_is_parsed_into_config_view() {
        let root = temp_dir("plugin-config");
        let env = fixture(&root);
        let path = write_config(
            &root,
            "[plugin_config.pause]\n\
             pause_ms = 1200\n\
             action = \"marker\"\n\
             [plugin_config.cues]\n\
             tag_cues = { note = { freq = 600, duration_ms = 80 } }\n\
             [plugin_config.unused]\n\
             value = true\n",
        );
        let config = load_config(Some(&path), &env).unwrap();
        let view = config.config_view(&env);
        assert_eq!(
            view["plugin_config"]["pause"],
            json!({"pause_ms": 1200, "action": "marker"})
        );
        assert_eq!(
            view["plugin_config"]["cues"]["tag_cues"]["note"],
            json!({"freq": 600, "duration_ms": 80})
        );
        assert_eq!(view["plugin_config"]["unused"]["value"], json!(true));

        let empty_root = temp_dir("plugin-config-empty");
        let empty_env = fixture(&empty_root);
        let empty = load_config(Some(&empty_root.join("missing.toml")), &empty_env).unwrap();
        assert_eq!(empty.config_view(&empty_env)["plugin_config"], json!({}));
    }

    #[test]
    fn invalid_plugin_config_rejected() {
        let root = temp_dir("plugin-config-invalid");
        let env = fixture(&root);
        let cases = [
            (
                "plugin_config = \"nope\"\n",
                "plugin_config must be a table of plugin sections",
            ),
            (
                "[plugin_config]\npause = 1\n",
                "plugin_config.pause must be a table",
            ),
        ];
        for (body, expected) in cases {
            let path = write_config(&root, body);
            let err = load_config(Some(&path), &env).unwrap_err();
            assert_eq!(err.0, expected, "body: {body}");
        }
    }
}
