use crate::display::DisplayStore;
use mlua::{HookTriggers, Lua, LuaSerdeExt, Table, Value, VmState};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::os::unix::process::CommandExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Default per-callback Lua VM instruction budget.
pub const INSTRUCTION_BUDGET: u64 = 5_000_000;
const HOOK_INTERVAL: u32 = 1_000;
const MESSAGE_QUEUE_CAP: usize = 64;

pub const API_VERSION: u32 = 2;
pub const ROLE_FORMATTER: &str = "formatter";
pub const ROLE_TRANSFORMER: &str = "transformer";
pub const ROLE_CONSUMER: &str = "consumer";

pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type JobHandlerFn = Arc<dyn Fn(Job, JobResult) + Send + Sync>;
pub type FatalHandlerFn = Arc<dyn Fn(&str) + Send + Sync>;
pub type StatusFn = Arc<dyn Fn() -> JsonValue + Send + Sync>;
pub type TimelineFn = Arc<dyn Fn() -> JsonValue + Send + Sync>;
pub type SessionFn = Arc<dyn Fn() -> u64 + Send + Sync>;
pub type DeliverFn = Arc<dyn Fn(String, u64, JsonValue) -> bool + Send + Sync>;

pub(crate) struct MessageInbox {
    queue: Mutex<VecDeque<(String, JsonValue)>>,
}

impl MessageInbox {
    fn new() -> Self {
        Self {
            queue: Mutex::new(VecDeque::new()),
        }
    }

    fn push(&self, from: String, value: JsonValue) -> bool {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= MESSAGE_QUEUE_CAP {
            return false;
        }
        queue.push_back((from, value));
        true
    }

    pub(crate) fn drain(&self) -> Vec<(String, JsonValue)> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.drain(..).collect()
    }
}

/// Per-plugin message routing between its role VMs.
pub struct MessageBus {
    roles: Vec<String>,
    deliverers: Mutex<HashMap<String, DeliverFn>>,
    inboxes: HashMap<String, Arc<MessageInbox>>,
}

impl MessageBus {
    pub fn new(roles: impl IntoIterator<Item = String>) -> Self {
        let mut unique_roles: Vec<String> = Vec::new();
        for role in roles {
            if !unique_roles.contains(&role) {
                unique_roles.push(role);
            }
        }
        let mut deliverers: HashMap<String, DeliverFn> = HashMap::new();
        let mut inboxes = HashMap::new();
        for role in &unique_roles {
            let inbox = Arc::new(MessageInbox::new());
            inboxes.insert(role.clone(), Arc::clone(&inbox));
            deliverers.insert(
                role.clone(),
                Arc::new(move |from: String, _session: u64, value: JsonValue| {
                    inbox.push(from, value)
                }),
            );
        }
        Self {
            roles: unique_roles,
            deliverers: Mutex::new(deliverers),
            inboxes,
        }
    }

    pub fn roles(&self) -> &[String] {
        &self.roles
    }

    pub fn set_deliverer(&self, role: &str, deliverer: DeliverFn) {
        if self.roles.iter().any(|candidate| candidate == role) {
            self.deliverers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(role.to_string(), deliverer);
        }
    }

    pub fn send(&self, from: &str, to: &str, value: JsonValue) -> Result<bool, String> {
        self.send_with_session(from, to, 0, value)
    }

    pub fn send_with_session(
        &self,
        from: &str,
        to: &str,
        session: u64,
        value: JsonValue,
    ) -> Result<bool, String> {
        if !self.roles.iter().any(|role| role == to) {
            return Err(format!("unknown plugin role: {to}"));
        }
        let deliverer = self
            .deliverers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(to)
            .cloned();
        match deliverer {
            Some(deliverer) => Ok(deliverer(from.to_string(), session, value)),
            None => Ok(false),
        }
    }

    fn inbox(&self, role: &str) -> Option<Arc<MessageInbox>> {
        self.inboxes.get(role).cloned()
    }
}

/// A per-callback VM instruction counter.
#[derive(Clone, Debug)]
pub struct InstructionBudget {
    inner: Arc<AtomicU64>,
    limit: u64,
}

impl InstructionBudget {
    pub fn new(limit: u64) -> Self {
        Self {
            inner: Arc::new(AtomicU64::new(0)),
            limit,
        }
    }

    pub fn limit(&self) -> u64 {
        self.limit
    }

    pub fn reset(&self) {
        self.inner.store(0, Ordering::SeqCst);
    }

    pub fn used(&self) -> u64 {
        self.inner.load(Ordering::SeqCst)
    }

    /// Charge `instructions` against the budget; returns true when exceeded.
    pub fn charge(&self, instructions: u64) -> bool {
        let used = self.inner.fetch_add(instructions, Ordering::SeqCst) + instructions;
        used > self.limit
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub argv: Vec<String>,
    #[serde(default)]
    pub session: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobResult {
    pub stdout: String,
    pub stderr: String,
    pub code: Option<i32>,
    pub timed_out: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunOptions {
    pub stdin: Option<String>,
    pub timeout_ms: Option<u64>,
    pub env: Option<Vec<(String, String)>>,
}

/// State shared between the Lua host module and the binary's wiring.
///
/// The async `spawn` completion seam is [`HostShared::set_job_handler`]: the
/// background process thread calls the installed handler with the owning
/// plugin's `job` and `result`. The Task 6 dispatcher installs a handler that
/// forwards `(job, result)` to that plugin's worker inbox, which invokes the
/// plugin's `on_job(job, result)`.
pub struct HostShared {
    log: LogFn,
    budget: InstructionBudget,
    fatal_flag: AtomicBool,
    fatal_message: Mutex<Option<String>>,
    fatal_handler: Mutex<Option<FatalHandlerFn>>,
    job_handler: Mutex<Option<JobHandlerFn>>,
    next_job: AtomicU64,
    active_jobs: AtomicU64,
    cancelled: AtomicBool,
    role: Mutex<Option<String>>,
    plugin_name: Mutex<Option<String>>,
    display_store: Mutex<Option<Arc<DisplayStore>>>,
    bus: Mutex<Option<Arc<MessageBus>>>,
    status_provider: Mutex<Option<StatusFn>>,
    timeline_provider: Mutex<Option<TimelineFn>>,
    session_provider: Mutex<Option<SessionFn>>,
    callback_session: AtomicU64,
}

impl HostShared {
    fn new(log: LogFn, budget: InstructionBudget) -> Self {
        Self {
            log,
            budget,
            fatal_flag: AtomicBool::new(false),
            fatal_message: Mutex::new(None),
            fatal_handler: Mutex::new(None),
            job_handler: Mutex::new(None),
            next_job: AtomicU64::new(0),
            active_jobs: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            role: Mutex::new(None),
            plugin_name: Mutex::new(None),
            display_store: Mutex::new(None),
            bus: Mutex::new(None),
            status_provider: Mutex::new(None),
            timeline_provider: Mutex::new(None),
            session_provider: Mutex::new(None),
            callback_session: AtomicU64::new(0),
        }
    }

    pub fn set_session_provider(&self, provider: SessionFn) {
        *self
            .session_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    pub(crate) fn refresh_callback_session(&self) {
        let provider = self
            .session_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(provider) = provider {
            self.callback_session.store(provider(), Ordering::SeqCst);
        }
    }

    pub(crate) fn set_callback_session(&self, session: u64) {
        self.callback_session.store(session, Ordering::SeqCst);
    }

    pub(crate) fn callback_session(&self) -> u64 {
        self.callback_session.load(Ordering::SeqCst)
    }

    pub fn set_role(&self, role: &str) {
        *self.role.lock().unwrap_or_else(|e| e.into_inner()) = Some(role.to_string());
    }

    pub fn role(&self) -> Option<String> {
        self.role.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_plugin_name(&self, name: &str) {
        *self
            .plugin_name
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(name.to_string());
    }

    pub fn plugin_name(&self) -> Option<String> {
        self.plugin_name
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_display_store(&self, store: Arc<DisplayStore>) {
        *self
            .display_store
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(store);
    }

    pub fn display_store(&self) -> Option<Arc<DisplayStore>> {
        self.display_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_message_bus(&self, bus: Arc<MessageBus>) {
        *self.bus.lock().unwrap_or_else(|e| e.into_inner()) = Some(bus);
    }

    pub fn message_bus(&self) -> Option<Arc<MessageBus>> {
        self.bus.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_status_provider(&self, provider: StatusFn) {
        *self
            .status_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    pub fn set_timeline_provider(&self, provider: TimelineFn) {
        *self
            .timeline_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    fn status(&self) -> Result<JsonValue, String> {
        let provider = self
            .status_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        provider
            .ok_or_else(|| "status is not available".to_string())
            .map(|provider| provider())
    }

    fn timeline(&self) -> Result<JsonValue, String> {
        let provider = self
            .timeline_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        provider
            .ok_or_else(|| "timeline is not available".to_string())
            .map(|provider| provider())
    }

    pub fn log(&self, message: &str) {
        (self.log)(message);
    }

    pub fn log_fn(&self) -> LogFn {
        self.log.clone()
    }

    pub fn budget(&self) -> InstructionBudget {
        self.budget.clone()
    }

    pub fn set_fatal_handler(&self, handler: FatalHandlerFn) {
        *self.fatal_handler.lock().unwrap() = Some(handler);
    }

    pub fn set_job_handler(&self, handler: JobHandlerFn) {
        *self.job_handler.lock().unwrap() = Some(handler);
    }

    pub fn is_fatal(&self) -> bool {
        self.fatal_flag.load(Ordering::SeqCst)
    }

    pub fn fatal_message(&self) -> Option<String> {
        self.fatal_message.lock().unwrap().clone()
    }

    /// Number of spawned jobs that have not yet delivered their completion.
    pub fn active_jobs(&self) -> u64 {
        self.active_jobs.load(Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn wait_no_jobs(&self, deadline: Instant) -> bool {
        loop {
            if self.active_jobs() == 0 {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(5)));
        }
    }

    fn fail(&self, message: &str) {
        self.fatal_flag.store(true, Ordering::SeqCst);
        *self.fatal_message.lock().unwrap() = Some(message.to_string());
        let handler = self.fatal_handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            handler(message);
        }
    }

    fn next_job_id(&self) -> u64 {
        self.next_job.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn deliver_job(&self, job: Job, result: JobResult) {
        if self.is_cancelled() {
            return;
        }
        let handler = self.job_handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            handler(job, result);
        }
    }
}

pub struct LuaHost {
    lua: Lua,
    shared: Arc<HostShared>,
    module: Table,
    config: JsonValue,
    config_table: Table,
    plugin_dir: PathBuf,
    state_dir: PathBuf,
}

impl LuaHost {
    /// Creates a Lua 5.4 VM with the `voice_bridge` host module installed.
    ///
    /// `config` is a generic JSON object supplied by the caller (Task 8 builds
    /// it from `config.toml` with defaults applied). It must contain a string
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
        let shared = Arc::new(HostShared::new(log, InstructionBudget::new(INSTRUCTION_BUDGET)));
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

        let raw_config = json_to_lua(&lua, &view)
            .map_err(|e| format!("failed to serialize config: {e}"))?;
        let readonly_config = make_readonly(&lua, &raw_config)
            .map_err(|e| format!("failed to build config table: {e}"))?;
        let config_table = match readonly_config {
            Value::Table(table) => table,
            _ => return Err("config must be a table".to_string()),
        };

        let module = build_module(
            &lua,
            &shared,
            &config_table,
            &plugin_dir,
            &state_dir,
        )
        .map_err(|e| format!("failed to build voice_bridge module: {e}"))?;
        let package: Table = lua
            .globals()
            .get("package")
            .map_err(|e| format!("failed to read package table: {e}"))?;
        let loaded: Table = package
            .get("loaded")
            .map_err(|e| format!("failed to read package.loaded: {e}"))?;
        loaded
            .set("voice_bridge", &module)
            .map_err(|e| format!("failed to register voice_bridge module: {e}"))?;

        Ok(Self {
            lua,
            shared,
            module,
            config: view,
            config_table,
            plugin_dir,
            state_dir,
        })
    }

    pub fn config(&self) -> &JsonValue {
        &self.config
    }

    pub fn config_table(&self) -> Table {
        self.config_table.clone()
    }

    pub fn plugin_dir(&self) -> &Path {
        &self.plugin_dir
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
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

    pub(crate) fn message_inbox(&self) -> Option<Arc<MessageInbox>> {
        let role = self.shared.role()?;
        let bus = self.shared.message_bus()?;
        bus.inbox(&role)
    }

    pub(crate) fn drain_messages(&self) -> Vec<(String, JsonValue)> {
        self.message_inbox()
            .map(|inbox| inbox.drain())
            .unwrap_or_default()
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

fn build_module(
    lua: &Lua,
    shared: &Arc<HostShared>,
    config_table: &Table,
    plugin_dir: &Path,
    state_dir: &Path,
) -> mlua::Result<Table> {
    let module = lua.create_table()?;
    module.set("api_version", API_VERSION)?;
    let features = lua.create_table()?;
    features.set("status", true)?;
    features.set("timeline", true)?;
    features.set("send", true)?;
    features.set("role", true)?;
    features.set("display", true)?;
    features.set("level", true)?;
    module.set("features", features)?;
    module.set("config", Value::Table(config_table.clone()))?;

    let status_shared = shared.clone();
    module.set(
        "status",
        lua.create_function(move |lua, ()| -> mlua::Result<Value> {
            let value = status_shared
                .status()
                .map_err(mlua::Error::RuntimeError)?;
            json_to_lua(lua, &value)
        })?,
    )?;
    let timeline_shared = shared.clone();
    module.set(
        "timeline",
        lua.create_function(move |lua, ()| -> mlua::Result<Value> {
            let value = timeline_shared
                .timeline()
                .map_err(mlua::Error::RuntimeError)?;
            json_to_lua(lua, &value)
        })?,
    )?;
    let display_shared = shared.clone();
    module.set(
        "display",
        lua.create_function(
            move |lua, (name, item): (String, Value)| -> mlua::Result<bool> {
                let plugin = display_shared.plugin_name().ok_or_else(|| {
                    mlua::Error::RuntimeError("plugin name is not configured".to_string())
                })?;
                let store = display_shared.display_store().ok_or_else(|| {
                    mlua::Error::RuntimeError("display is not available".to_string())
                })?;
                let parsed = match item {
                    Value::Nil => None,
                    other => {
                        let json: JsonValue = lua.from_value(other).map_err(|e| {
                            mlua::Error::RuntimeError(format!(
                                "display item must be JSON-serializable: {e}"
                            ))
                        })?;
                        Some(json)
                    }
                };
                store
                    .publish(&plugin, &name, parsed.as_ref())
                    .map_err(mlua::Error::RuntimeError)?;
                Ok(true)
            },
        )?,
    )?;

    let send_shared = shared.clone();
    module.set(
        "send",
        lua.create_function(
            move |lua, (role, value): (String, Value)| -> mlua::Result<bool> {
                let json: JsonValue = lua.from_value(value).map_err(|e| {
                    mlua::Error::RuntimeError(format!(
                        "send message must be JSON-serializable: {e}"
                    ))
                })?;
                let from = send_shared.role().ok_or_else(|| {
                    mlua::Error::RuntimeError("plugin role is not configured".to_string())
                })?;
                let bus = send_shared.message_bus().ok_or_else(|| {
                    mlua::Error::RuntimeError("plugin messaging is not available".to_string())
                })?;
                let session = send_shared.callback_session();
                bus.send_with_session(&from, &role, session, json)
                    .map_err(mlua::Error::RuntimeError)
            },
        )?,
    )?;

    let json_table = lua.create_table()?;
    json_table.set(
        "encode",
        lua.create_function(|lua, value: Value| -> mlua::Result<String> {
            let value: JsonValue = lua
                .from_value(value)
                .map_err(|e| mlua::Error::RuntimeError(format!("json.encode: {e}")))?;
            serde_json::to_string(&value)
                .map_err(|e| mlua::Error::RuntimeError(format!("json.encode: {e}")))
        })?,
    )?;
    json_table.set(
        "decode",
        lua.create_function(|lua, text: String| -> mlua::Result<Value> {
            let value: JsonValue = serde_json::from_str(&text)
                .map_err(|e| mlua::Error::RuntimeError(format!("json.decode: {e}")))?;
            json_to_lua(lua, &value)
                .map_err(|e| mlua::Error::RuntimeError(format!("json.decode: {e}")))
        })?,
    )?;
    module.set("json", json_table)?;

    let log_shared = shared.clone();
    module.set(
        "log",
        lua.create_function(move |_, message: String| -> mlua::Result<()> {
            log_shared.log(&message);
            Ok(())
        })?,
    )?;

    let paths = lua.create_table()?;
    paths.set("state_dir", state_dir.to_string_lossy().into_owned())?;
    paths.set("plugin_dir", plugin_dir.to_string_lossy().into_owned())?;
    module.set("paths", paths)?;

    let sleep_shared = shared.clone();
    module.set(
        "sleep",
        lua.create_function(move |_, seconds: f64| -> mlua::Result<()> {
            if !seconds.is_finite() || seconds < 0.0 {
                return Err(mlua::Error::RuntimeError(
                    "sleep seconds must be a non-negative number".to_string(),
                ));
            }
            let mut remaining = Duration::try_from_secs_f64(seconds).map_err(|_| {
                mlua::Error::RuntimeError("sleep seconds out of range".to_string())
            })?;
            while !remaining.is_zero() {
                if sleep_shared.is_cancelled() {
                    return Err(mlua::Error::RuntimeError(
                        "cancelled during shutdown".to_string(),
                    ));
                }
                let slice = remaining.min(Duration::from_millis(25));
                std::thread::sleep(slice);
                remaining = remaining.saturating_sub(slice);
            }
            Ok(())
        })?,
    )?;

    module.set(
        "time",
        lua.create_function(|_, ()| -> mlua::Result<f64> {
            let duration = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            Ok(duration.as_secs_f64())
        })?,
    )?;

    module.set(
        "command_argv",
        lua.create_function(|_, command: String| -> mlua::Result<Vec<String>> {
            command_argv(&command).map_err(mlua::Error::RuntimeError)
        })?,
    )?;

    let run_shared = shared.clone();
    module.set(
        "run",
        lua.create_function(
            move |lua, (argv, opts): (Vec<String>, Option<Table>)| -> mlua::Result<Table> {
                let opts = parse_run_options(opts.as_ref())?;
                let result = run_process_cancellable(&argv, &opts, Some(&run_shared.cancelled));
                result_to_lua(lua, &result)
            },
        )?,
    )?;

    let spawn_shared = shared.clone();
    module.set(
        "spawn",
        lua.create_function(
            move |_, (argv, opts): (Vec<String>, Option<Table>)| -> mlua::Result<u64> {
                if let Some(role) = spawn_shared.role() {
                    if role != ROLE_CONSUMER {
                        return Err(mlua::Error::RuntimeError(format!(
                            "spawn is only available to consumer plugins (role is {role})"
                        )));
                    }
                }
                let opts = parse_run_options(opts.as_ref())?;
                let id = spawn_shared.next_job_id();
                let job = Job {
                    id,
                    argv: argv.clone(),
                    session: spawn_shared.callback_session(),
                };
                let shared = spawn_shared.clone();
                spawn_shared.active_jobs.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let result =
                        run_process_cancellable(&job.argv, &opts, Some(&shared.cancelled));
                    shared.deliver_job(job, result);
                    shared.active_jobs.fetch_sub(1, Ordering::SeqCst);
                });
                Ok(id)
            },
        )?,
    )?;

    let fail_shared = shared.clone();
    module.set(
        "fail",
        lua.create_function(move |_, message: String| -> mlua::Result<()> {
            fail_shared.fail(&message);
            Ok(())
        })?,
    )?;

    Ok(module)
}

/// Builds a read-only proxy for a JSON config value converted to Lua.
///
/// The proxy keeps the real data in an opaque backing table exposed only via
/// `__index`/`__pairs`/`__len`, so Lua cannot mutate any key at any depth.
fn make_readonly(lua: &Lua, value: &Value) -> mlua::Result<Value> {
    match value {
        Value::Table(table) => {
            let mut entries = Vec::new();
            for pair in table.clone().pairs::<Value, Value>() {
                entries.push(pair?);
            }
            let backing = lua.create_table()?;
            for (key, val) in entries {
                let val = make_readonly(lua, &val)?;
                backing.raw_set(key, val)?;
            }
            let proxy = lua.create_table()?;
            let metatable = lua.create_table()?;
            metatable.set("__index", backing.clone())?;
            metatable.set(
                "__newindex",
                lua.create_function(|_, _: mlua::MultiValue| -> mlua::Result<()> {
                    Err(mlua::Error::RuntimeError("config is read-only".to_string()))
                })?,
            )?;
            let backing_pairs = backing.clone();
            metatable.set(
                "__pairs",
                lua.create_function(
                    move |lua, _: Table| -> mlua::Result<(mlua::Function, Table, Value)> {
                        let next: mlua::Function = lua.globals().get("next")?;
                        Ok((next, backing_pairs.clone(), Value::Nil))
                    },
                )?,
            )?;
            let backing_len = backing.clone();
            metatable.set(
                "__len",
                lua.create_function(move |_, _: Table| -> mlua::Result<usize> {
                    Ok(backing_len.raw_len())
                })?,
            )?;
            metatable.set("__metatable", false)?;
            proxy.set_metatable(Some(metatable));
            Ok(Value::Table(proxy))
        }
        other => Ok(other.clone()),
    }
}

/// Converts JSON to Lua, tagging each decoded table's metatable with
/// `__vb_json_type = "array" | "object"` so plugins can tell `[]` from `{}`.
pub(crate) fn json_to_lua(lua: &Lua, value: &JsonValue) -> mlua::Result<Value> {
    let mark = |table: Table, kind: &str| -> mlua::Result<Value> {
        let metatable = lua.create_table()?;
        metatable.set("__vb_json_type", kind)?;
        table.set_metatable(Some(metatable));
        Ok(Value::Table(table))
    };
    match value {
        JsonValue::Null => Ok(Value::Nil),
        JsonValue::Bool(value) => Ok(Value::Boolean(*value)),
        JsonValue::Number(number) => {
            if let Some(value) = number.as_i64() {
                Ok(Value::Integer(value))
            } else if let Some(value) = number.as_u64() {
                Ok(Value::Integer(value as i64))
            } else {
                Ok(Value::Number(number.as_f64().unwrap_or(0.0)))
            }
        }
        JsonValue::String(text) => Ok(Value::String(lua.create_string(text)?)),
        JsonValue::Array(items) => {
            let table = lua.create_table()?;
            for (index, item) in items.iter().enumerate() {
                table.raw_set(index + 1, json_to_lua(lua, item)?)?;
            }
            mark(table, "array")
        }
        JsonValue::Object(map) => {
            let table = lua.create_table()?;
            for (key, item) in map {
                table.raw_set(key.as_str(), json_to_lua(lua, item)?)?;
            }
            mark(table, "object")
        }
    }
}

fn parse_run_options(opts: Option<&Table>) -> mlua::Result<RunOptions> {
    let mut out = RunOptions::default();
    let Some(table) = opts else {
        return Ok(out);
    };
    out.stdin = table.get::<Option<String>>("stdin")?;
    if let Some(ms) = table.get::<Option<i64>>("timeout_ms")? {
        if ms < 0 {
            return Err(mlua::Error::RuntimeError(
                "timeout_ms must be non-negative".to_string(),
            ));
        }
        out.timeout_ms = Some(ms as u64);
    }
    if let Some(env_table) = table.get::<Option<Table>>("env")? {
        let mut env = Vec::new();
        for pair in env_table.pairs::<String, String>() {
            env.push(pair?);
        }
        out.env = Some(env);
    }
    Ok(out)
}

fn result_to_lua(lua: &Lua, result: &JobResult) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("stdout", result.stdout.as_str())?;
    table.set("stderr", result.stderr.as_str())?;
    table.set("code", result.code)?;
    table.set("timed_out", result.timed_out)?;
    table.set("error", result.error.clone())?;
    Ok(table)
}

pub fn job_to_lua(lua: &Lua, job: &Job) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("id", job.id)?;
    table.set("argv", job.argv.clone())?;
    Ok(table)
}

pub fn result_to_lua_table(lua: &Lua, result: &JobResult) -> mlua::Result<Table> {
    result_to_lua(lua, result)
}

fn terminate_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Runs an external process, capturing stdout/stderr with an optional timeout.
#[allow(dead_code)]
pub fn run_process(argv: &[String], opts: &RunOptions) -> JobResult {
    run_process_cancellable(argv, opts, None)
}

fn run_process_cancellable(
    argv: &[String],
    opts: &RunOptions,
    cancel: Option<&AtomicBool>,
) -> JobResult {
    let error_result = |message: String| JobResult {
        stdout: String::new(),
        stderr: String::new(),
        code: None,
        timed_out: false,
        error: Some(message),
    };
    let is_cancelled =
        || cancel.is_some_and(|flag| flag.load(Ordering::SeqCst));
    if argv.is_empty() {
        return error_result("empty command".to_string());
    }
    if is_cancelled() {
        return error_result("cancelled during shutdown".to_string());
    }

    let mut command = std::process::Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(env) = &opts.env {
        for (key, value) in env {
            command.env(key, value);
        }
    }
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => return error_result(err.to_string()),
    };

    let stdout_rx = spawn_reader(child.stdout.take());
    let stderr_rx = spawn_reader(child.stderr.take());

    if let Some(mut stdin) = child.stdin.take() {
        if let Some(input) = opts.stdin.clone() {
            std::thread::spawn(move || {
                let _ = stdin.write_all(input.as_bytes());
            });
        }
    }

    let deadline = opts
        .timeout_ms
        .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
    let mut timed_out = false;
    let mut cancelled = false;
    let mut wait_error: Option<String> = None;
    let mut status = None;
    loop {
        if is_cancelled() {
            terminate_child(&mut child);
            cancelled = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => {
                if let Some(deadline) = deadline {
                    if Instant::now() >= deadline {
                        terminate_child(&mut child);
                        timed_out = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(err) => {
                terminate_child(&mut child);
                wait_error = Some(err.to_string());
                break;
            }
        }
    }

    let collect_timeout = if timed_out || cancelled || wait_error.is_some() {
        Duration::from_millis(200)
    } else {
        Duration::from_secs(5)
    };
    let stdout = stdout_rx
        .and_then(|rx| rx.recv_timeout(collect_timeout).ok())
        .unwrap_or_default();
    let stderr = stderr_rx
        .and_then(|rx| rx.recv_timeout(collect_timeout).ok())
        .unwrap_or_default();

    JobResult {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        code: status.and_then(|s| s.code()),
        timed_out,
        error: if cancelled {
            Some("cancelled during shutdown".to_string())
        } else {
            wait_error
        },
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    reader: Option<R>,
) -> Option<std::sync::mpsc::Receiver<Vec<u8>>> {
    let mut reader = reader?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    Some(rx)
}

/// Splits a command string shell-style and expands `~` in argv[0].
pub fn command_argv(command: &str) -> Result<Vec<String>, String> {
    let mut argv = shell_split(command)?;
    if let Some(first) = argv.first_mut() {
        *first = expand_tilde(first);
    }
    Ok(argv)
}

fn shell_split(input: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
            i += 1;
        } else if ch == '\'' {
            has_token = true;
            i += 1;
            while i < chars.len() && chars[i] != '\'' {
                current.push(chars[i]);
                i += 1;
            }
            if i >= chars.len() {
                return Err("unterminated single quote".to_string());
            }
            i += 1;
        } else if ch == '"' {
            has_token = true;
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\'
                    && i + 1 < chars.len()
                    && matches!(chars[i + 1], '"' | '\\' | '$' | '`')
                {
                    i += 1;
                    current.push(chars[i]);
                } else {
                    current.push(chars[i]);
                }
                i += 1;
            }
            if i >= chars.len() {
                return Err("unterminated double quote".to_string());
            }
            i += 1;
        } else if ch == '\\' {
            has_token = true;
            if i + 1 >= chars.len() {
                return Err("trailing backslash".to_string());
            }
            i += 1;
            current.push(chars[i]);
            i += 1;
        } else {
            has_token = true;
            current.push(ch);
            i += 1;
        }
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

fn expand_tilde(arg: &str) -> String {
    if arg == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return home;
        }
    } else if let Some(rest) = arg.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let mut expanded = home;
            if !expanded.ends_with('/') {
                expanded.push('/');
            }
            expanded.push_str(rest);
            return expanded;
        }
    }
    arg.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-host-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_for(dir: &Path) -> JsonValue {
        json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": [],
        })
    }

    fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let captured = logs.clone();
        let log: LogFn = Arc::new(move |line: &str| {
            captured.lock().unwrap().push(line.to_string());
        });
        (log, logs)
    }

    #[test]
    fn json_decode_distinguishes_arrays_and_objects() {
        let dir = temp_dir("json-types");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let types: (String, String, usize, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local function kind(v) return getmetatable(v).__vb_json_type end
                local empty = vb.json.decode("[]")
                local obj = vb.json.decode("{}")
                local mixed = vb.json.decode('[{"op":"command","args":{}}]')
                return kind(empty), kind(obj), #empty, kind(mixed[1].args)
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(types, ("array".into(), "object".into(), 0, "object".into()));
    }

    #[test]
    fn command_argv_expands_tilde_and_quotes() {
        let dir = temp_dir("argv");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let argv: Vec<String> = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                return vb.command_argv('~/bin/echo "hello world" \'single quoted\' plain')
                "#,
            )
            .eval()
            .unwrap();
        let home = std::env::var("HOME").unwrap();
        assert_eq!(argv[0], format!("{home}/bin/echo"));
        assert_eq!(argv[1], "hello world");
        assert_eq!(argv[2], "single quoted");
        assert_eq!(argv[3], "plain");

        let empty: Vec<String> = host
            .lua()
            .load(r#"return require("voice_bridge").command_argv("   ")"#)
            .eval()
            .unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn host_module_exposes_config_paths_json_log_time_and_fail() {
        let dir = temp_dir("module");
        let (log, logs) = capture_logs();
        let mut config = config_for(&dir);
        config["wtype_bin"] = json!("wtype-test");
        config["nested"] = json!({"a": 1});
        let host = LuaHost::new(config, log).unwrap();

        let result: (String, String, String, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local ok = pcall(function() vb.config.wtype_bin = "hacked" end)
                vb.log("hello lua")
                return vb.config.wtype_bin, vb.paths.state_dir, tostring(ok), vb.json.encode({ x = 1 })
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(result.0, "wtype-test");
        assert_eq!(result.1, dir.to_string_lossy());
        assert_eq!(result.2, "false");
        assert_eq!(result.3, r#"{"x":1}"#);
        assert_eq!(*logs.lock().unwrap(), vec!["hello lua".to_string()]);

        let decoded: String = host
            .lua()
            .load(r#"return require("voice_bridge").json.decode('{"x":"y"}').x"#)
            .eval()
            .unwrap();
        assert_eq!(decoded, "y");

        let future: f64 = host
            .lua()
            .load(r#"return require("voice_bridge").time()"#)
            .eval()
            .unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        assert!((now - future).abs() < 5.0);

        host.lua()
            .load(r#"require("voice_bridge").fail("fatal from lua")"#)
            .exec()
            .unwrap();
        assert!(host.is_fatal());
        assert_eq!(host.fatal_message().as_deref(), Some("fatal from lua"));
    }

    #[test]
    fn sleep_huge_raises_lua_error_instead_of_panicking() {
        let dir = temp_dir("sleep-huge");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let (ok, err): (bool, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local ok, err = pcall(function() vb.sleep(1e300) end)
                return ok, tostring(err)
                "#,
            )
            .eval()
            .unwrap();
        assert!(!ok);
        assert!(err.contains("out of range"), "{err}");
    }

    #[test]
    fn huge_timeout_ms_is_treated_as_no_deadline() {
        let dir = temp_dir("huge-timeout");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let (stdout, timed_out): (String, bool) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local r = vb.run({"/bin/sh", "-c", "printf ok"}, { timeout_ms = 9223372036854775807 })
                return r.stdout, r.timed_out
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(stdout, "ok");
        assert!(!timed_out);
    }

    #[test]
    fn host_run_captures_stdin_stdout_stderr_and_errors() {
        let dir = temp_dir("run");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let (stdout, stderr, code, timed_out, error): (
            String,
            String,
            Option<i32>,
            bool,
            Option<String>,
        ) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local r = vb.run({"/bin/sh", "-c", "cat; echo err >&2"}, { stdin = "hi" })
                return r.stdout, r.stderr, r.code, r.timed_out, r.error
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(stdout, "hi");
        assert_eq!(stderr, "err\n");
        assert_eq!(code, Some(0));
        assert!(!timed_out);
        assert_eq!(error, None);

        let (missing_out, missing_code, missing_error): (String, Option<i32>, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local r = vb.run({"/definitely/not-a-binary"})
                return r.stdout, r.code, r.error
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(missing_out, "");
        assert_eq!(missing_code, None);
        assert!(!missing_error.is_empty());
    }

    #[test]
    fn host_run_and_spawn_support_env_timeout_and_completion_handler() {
        let dir = temp_dir("spawn");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let env: String = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local r = vb.run({"/bin/sh", "-c", "printf %s \"$VB_TEST\""}, { env = { VB_TEST = "ok" } })
                return r.stdout
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(env, "ok");

        let (timed_out, code): (bool, Option<i32>) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local r = vb.run({"/bin/sh", "-c", "sleep 1"}, { timeout_ms = 50 })
                return r.timed_out, r.code
                "#,
            )
            .eval()
            .unwrap();
        assert!(timed_out);
        assert_eq!(code, None);

        let (tx, rx) = mpsc::channel();
        host.set_job_handler(Arc::new(move |job, result| {
            tx.send((job, result)).unwrap();
        }));
        let job_id: u64 = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                return vb.spawn({"/bin/sh", "-c", "printf spawned"}, {})
                "#,
            )
            .eval()
            .unwrap();
        let (job, result) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(job.id, job_id);
        assert_eq!(job.argv[0], "/bin/sh");
        assert_eq!(result.stdout, "spawned");
        assert_eq!(result.code, Some(0));
        assert!(result.error.is_none());
        assert!(!result.timed_out);
    }

    #[test]
    fn config_json_null_values_are_lua_nil() {
        let dir = temp_dir("config-null");
        let (log, _) = capture_logs();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": [],
            "capture_target": null,
            "overlay_items": null,
            "nested": { "missing": null },
        });
        let host = LuaHost::new(config, log).unwrap();
        let result: (bool, bool, bool, bool) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                return vb.config.capture_target == nil,
                  vb.config.overlay_items == nil,
                  vb.config.nested.missing == nil,
                  not vb.config.capture_target
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(result, (true, true, true, true));
    }

    #[test]
    fn host_module_exposes_version_features_and_role() {
        let dir = temp_dir("api-surface");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        host.set_role(ROLE_TRANSFORMER);
        let (version, status, timeline, send, display, role): (u32, bool, bool, bool, bool, String) =
            host
                .lua()
                .load(
                    r#"
                    local vb = require("voice_bridge")
                    return vb.api_version, vb.features.status, vb.features.timeline,
                      vb.features.send, vb.features.display, vb.role
                    "#,
                )
                .eval()
                .unwrap();
        assert_eq!(version, 2);
        assert_eq!(version, API_VERSION);
        assert!(status && timeline && send && display);
        assert_eq!(role, "transformer");
    }

    #[test]
    fn host_display_publish_validates_and_namespaces_items() {
        let dir = temp_dir("display");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let store = Arc::new(DisplayStore::new());
        host.set_plugin_name("demo");
        host.set_display_store(Arc::clone(&store));
        let (ok, bad_type, bad_name, bad_value): (bool, bool, bool, bool) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local ok = vb.display("status", { type = "badge", text = "active" })
                vb.display("level", { type = "meter", value = 0.25 })
                local bad_type = pcall(vb.display, "x", { type = "bogus" })
                local bad_name = pcall(vb.display, "bad.name", { type = "text", text = "x" })
                local bad_value = pcall(vb.display, "x", { type = "meter", value = 2 })
                return ok, bad_type, bad_name, bad_value
                "#,
            )
            .eval()
            .unwrap();
        assert!(ok);
        assert!(!bad_type && !bad_name && !bad_value);
        assert_eq!(
            JsonValue::Object(store.payload()),
            json!({
                "demo.status": {"type": "badge", "text": "active"},
                "demo.level": {"type": "meter", "value": 0.25},
            })
        );
        host.lua()
            .load(r#"require("voice_bridge").display("status", nil)"#)
            .exec()
            .unwrap();
        assert_eq!(
            JsonValue::Object(store.payload()),
            json!({"demo.level": {"type": "meter", "value": 0.25}})
        );
    }

    #[test]
    fn host_display_requires_plugin_name_and_store() {
        let dir = temp_dir("display-missing");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let (ok, error): (bool, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local ok, err = pcall(vb.display, "x", { type = "text", text = "a" })
                return ok, tostring(err)
                "#,
            )
            .eval()
            .unwrap();
        assert!(!ok);
        assert!(error.contains("plugin name is not configured"), "{error}");
        host.set_plugin_name("demo");
        let (ok, error): (bool, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local ok, err = pcall(vb.display, "x", { type = "text", text = "a" })
                return ok, tostring(err)
                "#,
            )
            .eval()
            .unwrap();
        assert!(!ok);
        assert!(error.contains("display is not available"), "{error}");
    }

    #[test]
    fn host_status_and_timeline_read_providers() {
        let dir = temp_dir("providers");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        host.set_status_provider(Arc::new(|| {
            json!({"state": "recording", "tag": "thought", "input_level": 0.5})
        }));
        host.set_timeline_provider(Arc::new(|| {
            json!({"events": [{"name": "tag"}], "tokens": []})
        }));
        let (state, tag, event): (String, String, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local status = vb.status()
                local timeline = vb.timeline()
                return status.state, status.tag, timeline.events[1].name
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(state, "recording");
        assert_eq!(tag, "thought");
        assert_eq!(event, "tag");
    }

    #[test]
    fn host_send_routes_between_registered_roles() {
        let dir = temp_dir("send");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let bus = Arc::new(MessageBus::new(vec![
            ROLE_TRANSFORMER.to_string(),
            ROLE_CONSUMER.to_string(),
        ]));
        host.set_role(ROLE_TRANSFORMER);
        host.set_message_bus(Arc::clone(&bus));
        let (sent, unknown_rejected): (bool, bool) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local ok = pcall(vb.send, "nope", {})
                return vb.send("consumer", { n = 7 }), not ok
                "#,
            )
            .eval()
            .unwrap();
        assert!(sent);
        assert!(unknown_rejected);
        let messages = bus.inbox(ROLE_CONSUMER).unwrap().drain();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].0, ROLE_TRANSFORMER);
        assert_eq!(messages[0].1, json!({"n": 7}));
    }

    #[test]
    fn host_spawn_rejected_outside_consumer_role() {
        let dir = temp_dir("spawn-role");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        host.set_role(ROLE_FORMATTER);
        let (ok, message): (bool, String) = host
            .lua()
            .load(
                r#"
                local vb = require("voice_bridge")
                local ok, err = pcall(vb.spawn, {"/bin/true"}, {})
                return ok, tostring(err)
                "#,
            )
            .eval()
            .unwrap();
        assert!(!ok);
        assert!(message.contains("consumer"), "unexpected error: {message}");
    }

    #[test]
    fn host_send_reports_full_inbox() {
        let dir = temp_dir("send-full");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let bus = Arc::new(MessageBus::new(vec![ROLE_CONSUMER.to_string()]));
        host.set_role(ROLE_TRANSFORMER);
        host.set_message_bus(Arc::clone(&bus));
        for _ in 0..MESSAGE_QUEUE_CAP {
            assert!(bus
                .send(ROLE_TRANSFORMER, ROLE_CONSUMER, json!(1))
                .unwrap());
        }
        assert!(!bus
            .send(ROLE_TRANSFORMER, ROLE_CONSUMER, json!(1))
            .unwrap());
    }
}
