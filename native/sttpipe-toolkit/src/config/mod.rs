mod env;
mod load;
mod paths;

pub use env::{state_dir, Env};
pub use load::load_config;
pub use paths::resolve_worker_bin;
#[cfg(test)]
pub(crate) use paths::WORKER_RELATIVE_PATH;

use crate::dictation::OutputMode;
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

#[cfg(target_os = "macos")]
pub const DEFAULT_PLAYER_CMD: &[&str] = &["afplay"];
#[cfg(not(target_os = "macos"))]
pub const DEFAULT_PLAYER_CMD: &[&str] = &["pw-play"];
pub const DEFAULT_MODEL_NAME: &str = "nemotron-speech-streaming-en-0.6b-Q8_0.gguf";
pub const STREAM_MODES: &[&str] = &["cache_aware", "buffered"];
pub use sttpipe_protocol::overlay::DEFAULT_OVERLAY_ITEMS;
pub const DEFAULT_PLUGINS: &[&str] =
    &["dictation", "markdown", "helix", "hooks", "cues", "silence"];

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommandsConfig {
    pub guard: Option<String>,
    pub phrases: BTreeMap<String, Vec<String>>,
}

/// Focus/context provider selection. `provider` is a preset name
/// (`none`, `niri`, `command`) or any name a plugin registers at load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FocusConfig {
    pub provider: String,
    pub query: Option<Vec<String>>,
}

impl Default for FocusConfig {
    fn default() -> Self {
        Self {
            provider: "none".to_string(),
            query: None,
        }
    }
}

/// Default input backend selection. `backend` is a preset name
/// (`wtype`, `zellij`, `command`) or any name a plugin registers at load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputConfig {
    pub backend: String,
    pub text: Option<Vec<String>>,
    pub key: Option<Vec<String>>,
}

impl Default for InputConfig {
    fn default() -> Self {
        Self {
            backend: "wtype".to_string(),
            text: None,
            key: None,
        }
    }
}

/// One context-to-backend route. `when` maps a context field name to a
/// regex; every entry must match for the route to apply.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RouteConfig {
    pub when: BTreeMap<String, String>,
    pub backend: String,
    pub session: Option<String>,
    pub pane: Option<String>,
    pub match_: Option<String>,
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
    pub output_mode: OutputMode,
    pub overlay_items: Vec<String>,
    pub plugin_dir: PathBuf,
    pub plugins: Vec<String>,
    pub hook_timeout_ms: i64,
    pub leader_timeout_ms: i64,
    pub hooks: BTreeMap<String, Vec<String>>,
    pub commands: CommandsConfig,
    pub focus: FocusConfig,
    pub input: InputConfig,
    pub routes: Vec<RouteConfig>,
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

impl Config {
    pub fn config_view(&self, env: &Env) -> JsonValue {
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
        let focus = {
            let mut map = serde_json::Map::new();
            map.insert(
                "provider".to_string(),
                serde_json::json!(self.focus.provider),
            );
            if let Some(query) = &self.focus.query {
                map.insert("query".to_string(), serde_json::json!(query));
            }
            JsonValue::Object(map)
        };
        let input = {
            let mut map = serde_json::Map::new();
            map.insert("backend".to_string(), serde_json::json!(self.input.backend));
            if let Some(text) = &self.input.text {
                map.insert("text".to_string(), serde_json::json!(text));
            }
            if let Some(key) = &self.input.key {
                map.insert("key".to_string(), serde_json::json!(key));
            }
            JsonValue::Object(map)
        };
        let routes: Vec<JsonValue> = self
            .routes
            .iter()
            .map(|route| {
                let when: serde_json::Map<String, JsonValue> = route
                    .when
                    .iter()
                    .map(|(field, matcher)| (field.clone(), serde_json::json!(matcher)))
                    .collect();
                serde_json::json!({
                    "when": JsonValue::Object(when),
                    "backend": route.backend,
                    "session": route.session,
                    "pane": route.pane,
                    "match": route.match_,
                })
            })
            .collect();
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
            "output_mode": self.output_mode.as_str(),
            "overlay_items": self.overlay_items,
            "plugin_dir": self.plugin_dir.to_string_lossy().into_owned(),
            "plugins": self.plugins,
            "hook_timeout_ms": self.hook_timeout_ms,
            "leader_timeout_ms": self.leader_timeout_ms,
            "hooks": hooks,
            "commands": commands,
            "focus": focus,
            "input": input,
            "routes": routes,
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
            output_mode: self.output_mode,
        }
    }
}
