mod context;
mod input;
mod jobs;
mod lua;
mod process;
mod routes;
mod shared;
mod store;
mod timer;
mod zellij;

pub use context::*;
pub use input::*;
pub use jobs::*;
pub(crate) use lua::json_to_lua;
pub use process::*;
pub use routes::*;
pub use shared::*;
pub use store::KvStore;
pub use timer::TimerService;
pub use zellij::*;

use lua::{build_module, make_readonly};
use mlua::{HookTriggers, Lua, Table, Value, VmState};
use serde_json::Value as JsonValue;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use sttpipe_dictation::display::DisplayStore;

/// Default per-callback Lua VM instruction budget.
pub const INSTRUCTION_BUDGET: u64 = 5_000_000;
const HOOK_INTERVAL: u32 = 1_000;

pub const API_VERSION: u32 = 2;
/// Capability names a plugin may list in its `requires` declaration: host
/// feature flags and daemon service names. A `requires` entry not in this set
/// fails plugin loading.
pub const CAPABILITIES: &[&str] = &[
    "status",
    "timeline",
    "send",
    "role",
    "display",
    "tick",
    "token",
    "tentative",
    "events",
    "requires",
    "keybinds",
    "kv",
    "clipboard",
    "notify",
    "timer",
    "speech",
    "typing",
    "context",
    "input",
];
pub const ROLE_FORMATTER: &str = "formatter";
pub const ROLE_TRANSFORMER: &str = "transformer";
pub const ROLE_CONSUMER: &str = "consumer";

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type JobHandlerFn = Arc<dyn Fn(Job, JobResult) + Send + Sync>;
pub type FatalHandlerFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type StatusFn = Arc<dyn Fn() -> JsonValue + Send + Sync>;
pub type TimelineFn = Arc<dyn Fn() -> JsonValue + Send + Sync>;
pub type SpeechFn = Arc<dyn Fn() -> JsonValue + Send + Sync>;
pub type SessionFn = Arc<dyn Fn() -> u64 + Send + Sync>;
pub type DeliverFn = Arc<dyn Fn(String, u64, JsonValue) -> bool + Send + Sync>;

pub struct LuaHost {
    lua: Lua,
    shared: Arc<HostShared>,
    module: Table,
    config_table: Table,
    plugin_dir: PathBuf,
}

impl LuaHost {
    /// Creates a Lua 5.4 VM with the `sttpipe` host module installed.
    ///
    /// `config` is a generic JSON object supplied by the caller (built from
    /// `config.toml` with defaults applied). It must contain a string
    /// `plugin_dir`; `state_dir` defaults to `plugin_dir` when absent. Both are
    /// added to the read-only Lua config view.
    pub fn new(config: JsonValue, log: LogFn) -> Result<Self, String> {
        let Some(obj) = config.as_object() else {
            return Err("config must be a JSON object".to_string());
        };
        let plugin_dir = obj
            .get("plugin_dir")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "config.plugin_dir must be a string".to_string())?;
        let plugin_dir = PathBuf::from(plugin_dir);
        let state_dir = obj
            .get("state_dir")
            .and_then(JsonValue::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| plugin_dir.clone());

        let mut view = config.clone();
        if let Some(map) = view.as_object_mut() {
            map.insert(
                "plugin_dir".to_string(),
                JsonValue::String(plugin_dir.to_string_lossy().into_owned()),
            );
            map.insert(
                "state_dir".to_string(),
                JsonValue::String(state_dir.to_string_lossy().into_owned()),
            );
        }

        let lua = Lua::new();
        let shared = Arc::new(HostShared::new(
            log,
            InstructionBudget::new(INSTRUCTION_BUDGET),
        ));
        let hook_budget = shared.budget.clone();
        lua.set_hook(
            HookTriggers::new().every_nth_instruction(HOOK_INTERVAL),
            move |_lua, _debug| {
                if hook_budget.charge(u64::from(HOOK_INTERVAL)) {
                    Err(mlua::Error::RuntimeError(
                        "instruction budget exceeded".to_string(),
                    ))
                } else {
                    Ok(VmState::Continue)
                }
            },
        );

        // A standalone host still needs a usable default input service; the
        // daemon replaces it with the configured one via `set_input_service`.
        let wtype_bin = view
            .get("wtype_bin")
            .and_then(JsonValue::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or("wtype")
            .to_string();
        let wtype_argv = command_argv(&wtype_bin).unwrap_or_else(|_| vec![wtype_bin.clone()]);
        let input_service = Arc::new(InputService::new("wtype"));
        input_service.register(Arc::new(WtypeBackend::new(wtype_argv)));
        shared.set_input_service(input_service);

        let raw_config =
            json_to_lua(&lua, &view).map_err(|e| format!("failed to serialize config: {e}"))?;
        let readonly_config = make_readonly(&lua, &raw_config)
            .map_err(|e| format!("failed to build config table: {e}"))?;
        let config_table = match readonly_config {
            Value::Table(table) => table,
            _ => return Err("config must be a table".to_string()),
        };

        let module = build_module(&lua, &shared, &view, &config_table, &plugin_dir, &state_dir)
            .map_err(|e| format!("failed to build sttpipe module: {e}"))?;
        let package: Table = lua
            .globals()
            .get("package")
            .map_err(|e| format!("failed to read package table: {e}"))?;
        let loaded: Table = package
            .get("loaded")
            .map_err(|e| format!("failed to read package.loaded: {e}"))?;
        loaded
            .set("sttpipe", &module)
            .map_err(|e| format!("failed to register sttpipe module: {e}"))?;

        Ok(Self {
            lua,
            shared,
            module,
            config_table,
            plugin_dir,
        })
    }

    pub fn config_table(&self) -> Table {
        self.config_table.clone()
    }

    pub fn plugin_dir(&self) -> &Path {
        &self.plugin_dir
    }

    pub fn lua(&self) -> &Lua {
        &self.lua
    }

    pub fn shared(&self) -> Arc<HostShared> {
        self.shared.clone()
    }

    pub fn log_fn(&self) -> LogFn {
        self.shared.log_fn()
    }

    pub fn budget(&self) -> InstructionBudget {
        self.shared.budget()
    }

    pub fn set_job_handler(&self, handler: JobHandlerFn) {
        self.shared.set_job_handler(handler);
    }

    pub fn set_fatal_handler(&self, handler: FatalHandlerFn) {
        self.shared.set_fatal_handler(handler);
    }

    pub fn set_role(&self, role: &str) {
        self.shared.set_role(role);
        let _ = self.module.set("role", role);
    }

    pub fn set_plugin_name(&self, name: &str) {
        self.shared.set_plugin_name(name);
    }

    pub fn set_display_store(&self, store: Arc<DisplayStore>) {
        self.shared.set_display_store(store);
    }

    pub fn display_store(&self) -> Option<Arc<DisplayStore>> {
        self.shared.display_store()
    }

    pub fn set_kv_store(&self, store: Arc<KvStore>) {
        self.shared.set_kv_store(store);
    }

    pub fn kv_store(&self) -> Option<Arc<KvStore>> {
        self.shared.kv_store()
    }

    pub fn set_timer_service(&self, service: Arc<TimerService>) {
        self.shared.set_timer_service(service);
    }

    pub fn set_message_bus(&self, bus: Arc<MessageBus>) {
        self.shared.set_message_bus(bus);
    }

    pub fn set_status_provider(&self, provider: StatusFn) {
        self.shared.set_status_provider(provider);
    }

    pub fn set_timeline_provider(&self, provider: TimelineFn) {
        self.shared.set_timeline_provider(provider);
    }

    pub fn set_session_provider(&self, provider: SessionFn) {
        self.shared.set_session_provider(provider);
    }

    pub fn set_speech_provider(&self, provider: SpeechFn) {
        self.shared.set_speech_provider(provider);
    }

    pub fn set_context_provider(&self, provider: ContextProviderRef) {
        self.shared.set_context_provider(provider);
    }

    pub fn set_input_service(&self, service: Arc<InputService>) {
        self.shared.set_input_service(service);
    }

    pub(crate) fn message_inbox(&self) -> Option<Arc<MessageInbox>> {
        let role = self.shared.role()?;
        let bus = self.shared.message_bus()?;
        bus.inbox(&role)
    }

    pub fn is_fatal(&self) -> bool {
        self.shared.is_fatal()
    }

    pub fn fatal_message(&self) -> Option<String> {
        self.shared.fatal_message()
    }

    /// Runs a Lua operation with a fresh per-callback instruction budget.
    pub fn with_budget<T>(&self, f: impl FnOnce() -> mlua::Result<T>) -> mlua::Result<T> {
        self.shared.budget.reset();
        f()
    }

    pub(crate) fn eval_plugin(&self, name: &str, source: &str) -> mlua::Result<Table> {
        self.with_budget(|| {
            let chunk = self.lua.load(source).set_name(format!("@{name}.lua"));
            match chunk.eval::<Value>()? {
                Value::Table(table) => Ok(table),
                other => Err(mlua::Error::RuntimeError(format!(
                    "plugin must return a table, got {}",
                    other.type_name()
                ))),
            }
        })
    }
}
