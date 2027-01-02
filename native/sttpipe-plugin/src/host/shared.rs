use super::{
    ContextProviderRef, DeliverFn, FatalHandlerFn, InputService, Job, JobHandlerFn, JobResult,
    KvStore, LogFn, SessionFn, SpeechFn, StatusFn, TimelineFn, TimerService,
};
use serde_json::Value as JsonValue;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use sttpipe_dictation::display::DisplayStore;
use sttpipe_dictation::stream::Action;

const MESSAGE_QUEUE_CAP: usize = 64;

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

    pub fn set_deliverer(&self, role: &str, deliverer: DeliverFn) {
        if self.roles.iter().any(|candidate| candidate == role) {
            self.deliverers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(role.to_string(), deliverer);
        }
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

    pub(crate) fn inbox(&self, role: &str) -> Option<Arc<MessageInbox>> {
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

    pub fn reset(&self) {
        self.inner.store(0, Ordering::SeqCst);
    }

    /// Charge `instructions` against the budget; returns true when exceeded.
    pub fn charge(&self, instructions: u64) -> bool {
        let used = self.inner.fetch_add(instructions, Ordering::SeqCst) + instructions;
        used > self.limit
    }
}

/// State shared between the Lua host module and the binary's wiring.
///
/// The async `spawn` completion seam is [`HostShared::set_job_handler`]: the
/// background process thread calls the installed handler with the owning
/// plugin's `job` and `result`. The dispatcher installs a handler that
/// forwards `(job, result)` to that plugin's worker inbox, which invokes the
/// plugin's `on_job(job, result)`.
pub struct HostShared {
    log: LogFn,
    pub(crate) budget: InstructionBudget,
    fatal_flag: AtomicBool,
    fatal_message: Mutex<Option<String>>,
    fatal_handler: Mutex<Option<FatalHandlerFn>>,
    job_handler: Mutex<Option<JobHandlerFn>>,
    next_job: AtomicU64,
    pub(crate) active_jobs: AtomicU64,
    pub(crate) cancelled: AtomicBool,
    role: Mutex<Option<String>>,
    plugin_name: Mutex<Option<String>>,
    display_store: Mutex<Option<Arc<DisplayStore>>>,
    kv_store: Mutex<Option<Arc<KvStore>>>,
    timer_service: Mutex<Option<Arc<TimerService>>>,
    bus: Mutex<Option<Arc<MessageBus>>>,
    status_provider: Mutex<Option<StatusFn>>,
    timeline_provider: Mutex<Option<TimelineFn>>,
    session_provider: Mutex<Option<SessionFn>>,
    speech_provider: Mutex<Option<SpeechFn>>,
    context_provider: Mutex<Option<ContextProviderRef>>,
    input_service: Mutex<Option<Arc<InputService>>>,
    callback_session: AtomicU64,
    pending_actions: Mutex<Vec<Action>>,
}

impl HostShared {
    pub(crate) fn new(log: LogFn, budget: InstructionBudget) -> Self {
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
            kv_store: Mutex::new(None),
            timer_service: Mutex::new(None),
            bus: Mutex::new(None),
            status_provider: Mutex::new(None),
            timeline_provider: Mutex::new(None),
            session_provider: Mutex::new(None),
            speech_provider: Mutex::new(None),
            context_provider: Mutex::new(None),
            input_service: Mutex::new(None),
            callback_session: AtomicU64::new(0),
            pending_actions: Mutex::new(Vec::new()),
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
        *self.plugin_name.lock().unwrap_or_else(|e| e.into_inner()) = Some(name.to_string());
    }

    pub fn plugin_name(&self) -> Option<String> {
        self.plugin_name
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_display_store(&self, store: Arc<DisplayStore>) {
        *self.display_store.lock().unwrap_or_else(|e| e.into_inner()) = Some(store);
    }

    pub fn display_store(&self) -> Option<Arc<DisplayStore>> {
        self.display_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_kv_store(&self, store: Arc<KvStore>) {
        *self.kv_store.lock().unwrap_or_else(|e| e.into_inner()) = Some(store);
    }

    pub fn kv_store(&self) -> Option<Arc<KvStore>> {
        self.kv_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_timer_service(&self, service: Arc<TimerService>) {
        *self.timer_service.lock().unwrap_or_else(|e| e.into_inner()) = Some(service);
    }

    pub fn timer_service(&self) -> Option<Arc<TimerService>> {
        self.timer_service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Queues an action produced as a side effect of a host call (for example a
    /// shared `kv.set` change event) to be applied after the current callback
    /// returns.
    pub fn push_pending_action(&self, action: Action) {
        self.pending_actions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(action);
    }

    /// Drains actions queued during the current callback.
    pub(crate) fn take_pending_actions(&self) -> Vec<Action> {
        std::mem::take(
            &mut *self
                .pending_actions
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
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

    pub(crate) fn status(&self) -> Result<JsonValue, String> {
        let provider = self
            .status_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        provider
            .ok_or_else(|| "status is not available".to_string())
            .map(|provider| provider())
    }

    pub(crate) fn timeline(&self) -> Result<JsonValue, String> {
        let provider = self
            .timeline_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        provider
            .ok_or_else(|| "timeline is not available".to_string())
            .map(|provider| provider())
    }

    pub fn set_speech_provider(&self, provider: SpeechFn) {
        *self
            .speech_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    pub fn set_context_provider(&self, provider: ContextProviderRef) {
        *self
            .context_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    pub(crate) fn context(&self) -> Result<JsonValue, String> {
        let provider = self
            .context_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Ok(provider
            .map(|provider| provider.snapshot())
            .unwrap_or_else(|| serde_json::json!({ "kind": "generic" })))
    }

    pub(crate) fn context_provider_name(&self) -> String {
        self.context_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|provider| provider.name().to_string())
            .unwrap_or_else(|| "none".to_string())
    }

    pub fn set_input_service(&self, service: Arc<InputService>) {
        *self.input_service.lock().unwrap_or_else(|e| e.into_inner()) = Some(service);
    }

    pub(crate) fn input_service(&self) -> Option<Arc<InputService>> {
        self.input_service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn input_text(&self, target: Option<&JsonValue>, text: &str) -> Result<(), String> {
        let service = self
            .input_service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| "input is not available".to_string())?;
        service.send_text(target, text)
    }

    pub(crate) fn input_key(
        &self,
        target: Option<&JsonValue>,
        name: &str,
        mods: &[String],
    ) -> Result<(), String> {
        let service = self
            .input_service
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| "input is not available".to_string())?;
        service.send_key(target, name, mods)
    }

    pub(crate) fn speech(&self) -> Result<JsonValue, String> {
        let provider = self
            .speech_provider
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        provider
            .ok_or_else(|| "speech is not available".to_string())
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

    pub(crate) fn fail(&self, message: &str) {
        self.fatal_flag.store(true, Ordering::SeqCst);
        *self.fatal_message.lock().unwrap() = Some(message.to_string());
        let handler = self.fatal_handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            handler(message);
        }
    }

    pub(crate) fn next_job_id(&self) -> u64 {
        self.next_job.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn deliver_job(&self, job: Job, result: JobResult) {
        if self.is_cancelled() {
            return;
        }
        let handler = self.job_handler.lock().unwrap().clone();
        if let Some(handler) = handler {
            handler(job, result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{LuaHost, ROLE_CONSUMER, ROLE_TRANSFORMER};
    use serde_json::json;
    use std::sync::Mutex;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("sttpipe-host-{}-{}-{}", std::process::id(), tag, n));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_for(dir: &std::path::Path) -> JsonValue {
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
                local vb = require("sttpipe")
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
    fn host_send_reports_full_inbox() {
        let dir = temp_dir("send-full");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let bus = Arc::new(MessageBus::new(vec![ROLE_CONSUMER.to_string()]));
        host.set_role(ROLE_TRANSFORMER);
        host.set_message_bus(Arc::clone(&bus));
        for _ in 0..MESSAGE_QUEUE_CAP {
            assert!(bus
                .send_with_session(ROLE_TRANSFORMER, ROLE_CONSUMER, 0, json!(1))
                .unwrap());
        }
        assert!(!bus
            .send_with_session(ROLE_TRANSFORMER, ROLE_CONSUMER, 0, json!(1))
            .unwrap());
    }
}
