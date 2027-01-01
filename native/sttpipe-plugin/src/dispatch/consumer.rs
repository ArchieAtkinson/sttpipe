use super::convert::{event_to_lua, ops_to_lua};
use super::queue::{FinishGuard, FinishSignal, WorkerQueue};
use super::{ActionSink, Message};
use crate::host::{
    job_to_lua, json_to_lua, result_to_lua, HostShared, InstructionBudget, LogFn, LuaHost,
    ROLE_CONSUMER,
};
use crate::loader::LoadedPlugin;
use crate::transform::{parse_actions, token_to_lua};
use mlua::{Function, Lua, Table, Value};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use sttpipe_dictation::display::DisplayStore;

/// One consumer plugin and its Lua host, moved to a worker thread by the
/// dispatcher.
pub struct LuaConsumer {
    pub name: String,
    pub table: Table,
    pub commands: Option<Vec<String>>,
    pub events: Option<Vec<String>>,
    pub on_tick: bool,
    pub on_token: bool,
    pub on_tentative: bool,
    pub host: LuaHost,
}

impl LuaConsumer {
    pub fn from_plugin(plugin: LoadedPlugin) -> Self {
        let on_tick = matches!(plugin.table.get::<Value>("on_tick"), Ok(Value::Function(_)));
        let on_token = matches!(
            plugin.table.get::<Value>("on_token"),
            Ok(Value::Function(_))
        );
        let on_tentative = matches!(
            plugin.table.get::<Value>("on_tentative"),
            Ok(Value::Function(_))
        );
        Self {
            name: plugin.name,
            table: plugin.table,
            commands: plugin.commands,
            events: plugin.events,
            on_tick,
            on_token,
            on_tentative,
            host: plugin.host,
        }
    }
}

/// Serial consumer worker: owns one consumer's queue and thread.
pub(super) struct ConsumerWorker {
    pub(super) queue: Arc<WorkerQueue>,
    pub(super) shared: Arc<HostShared>,
    pub(super) commands: Option<Vec<String>>,
    pub(super) events: Option<Vec<String>>,
    pub(super) on_tick: bool,
    pub(super) on_token: bool,
    pub(super) on_tentative: bool,
    pub(super) handle: std::sync::Mutex<Option<JoinHandle<()>>>,
    pub(super) finished: Arc<FinishSignal>,
}

impl ConsumerWorker {
    pub(super) fn spawn(consumer: LuaConsumer, actions: Arc<dyn ActionSink>, log: LogFn) -> Self {
        let worker_name = consumer.name.clone();
        let queue = Arc::new(WorkerQueue::new());
        let shared = consumer.host.shared();
        let commands = consumer.commands.clone();
        let events = consumer.events.clone();
        let on_tick = consumer.on_tick;
        let on_token = consumer.on_token;
        let on_tentative = consumer.on_tentative;
        if let Some(bus) = shared.message_bus() {
            let deliver_queue = queue.clone();
            bus.set_deliverer(
                ROLE_CONSUMER,
                Arc::new(move |from, sender_session, message| {
                    deliver_queue.enqueue(Message::PluginMessage {
                        from,
                        message,
                        session: sender_session,
                    });
                    true
                }),
            );
        }
        let job_queue = queue.clone();
        consumer.host.set_job_handler(Arc::new(move |job, result| {
            job_queue.enqueue(Message::JobDone { job, result });
        }));
        let fatal_actions = actions.clone();
        consumer.host.set_fatal_handler(Arc::new(move |message| {
            fatal_actions.fatal(message.to_string());
        }));
        let thread_queue = queue.clone();
        let finished = Arc::new(FinishSignal::new());
        let thread_finished = finished.clone();
        let handle = thread::Builder::new()
            .name(format!("plugin-consumer-{worker_name}"))
            .spawn(move || {
                let _finish_guard = FinishGuard(thread_finished);
                let LuaConsumer {
                    name, table, host, ..
                } = consumer;
                let lua = host.lua().clone();
                let budget = host.budget();
                let display = host.display_store();
                let on_ops = table.get::<Option<Function>>("on_ops").ok().flatten();
                let on_event = table.get::<Option<Function>>("on_event").ok().flatten();
                let on_tick = table.get::<Option<Function>>("on_tick").ok().flatten();
                let on_token = table.get::<Option<Function>>("on_token").ok().flatten();
                let on_tentative = table.get::<Option<Function>>("on_tentative").ok().flatten();
                let on_command = table.get::<Option<Function>>("on_command").ok().flatten();
                let on_job = table.get::<Option<Function>>("on_job").ok().flatten();
                let on_message = table.get::<Option<Function>>("on_message").ok().flatten();
                let mut ctx = WorkerCtx {
                    _host: host,
                    lua,
                    on_ops,
                    on_event,
                    on_tick,
                    on_token,
                    on_tentative,
                    on_command,
                    on_job,
                    on_message,
                    budget,
                    display,
                    actions,
                    disabled: false,
                };
                loop {
                    let message = thread_queue.pop_wait();
                    let shutdown = matches!(message, Message::Shutdown);
                    let message = match message {
                        Message::Ops {
                            ops: first,
                            session,
                        } => Message::Ops {
                            ops: thread_queue.drain_consecutive_ops(first, session),
                            session,
                        },
                        other => other,
                    };
                    let result = match &message {
                        Message::Barrier { signal } => {
                            signal.arrive();
                            Ok(())
                        }
                        _ if ctx.disabled => Ok(()),
                        _ => ctx.process_message(message),
                    };
                    if let Err(err) = result {
                        if !ctx.disabled {
                            ctx.disabled = true;
                            if let Some(display) = &ctx.display {
                                display.clear_plugin(&name);
                            }
                            (log)(&format!("plugin {name} disabled: {err}"));
                        }
                    }
                    thread_queue.complete();
                    if shutdown {
                        break;
                    }
                }
            })
            .expect("failed to spawn consumer worker thread");
        Self {
            queue,
            shared,
            commands,
            events,
            on_tick,
            on_token,
            on_tentative,
            handle: std::sync::Mutex::new(Some(handle)),
            finished,
        }
    }

    pub(super) fn accepts_tick(&self) -> bool {
        self.on_tick
    }

    pub(super) fn accepts_token(&self) -> bool {
        self.on_token
    }

    pub(super) fn accepts_tentative(&self) -> bool {
        self.on_tentative
    }

    pub(super) fn accepts_command(&self, name: &str) -> bool {
        match &self.commands {
            Some(commands) => commands.iter().any(|command| command == name),
            None => true,
        }
    }

    pub(super) fn accepts_event(&self, name: &str) -> bool {
        match &self.events {
            Some(events) => events.iter().any(|event| event == name),
            None => true,
        }
    }
}

struct WorkerCtx {
    _host: LuaHost,
    lua: Lua,
    on_ops: Option<Function>,
    on_event: Option<Function>,
    on_tick: Option<Function>,
    on_token: Option<Function>,
    on_tentative: Option<Function>,
    on_command: Option<Function>,
    on_job: Option<Function>,
    on_message: Option<Function>,
    budget: InstructionBudget,
    display: Option<Arc<DisplayStore>>,
    actions: Arc<dyn ActionSink>,
    disabled: bool,
}

impl WorkerCtx {
    fn process_message(&mut self, message: Message) -> Result<(), String> {
        match message {
            Message::Shutdown | Message::Barrier { .. } => Ok(()),
            Message::Ops { ops, session } => {
                let Some(callback) = self.on_ops.clone() else {
                    return Ok(());
                };
                self._host.shared().set_callback_session(session);
                let lua_ops = ops_to_lua(&self.lua, &ops).map_err(|e| e.to_string())?;
                self.budget.reset();
                let value = callback
                    .call::<Value>(Value::Table(lua_ops))
                    .map_err(|e| e.to_string())?;
                self.apply_returned_actions_for_session(value, Some(session))?;
                Ok(())
            }
            Message::Event(event) => {
                let Some(callback) = self.on_event.clone() else {
                    return Ok(());
                };
                let session = event.session;
                self._host.shared().set_callback_session(session);
                let lua_event = event_to_lua(&self.lua, &event).map_err(|e| e.to_string())?;
                self.budget.reset();
                let value = callback
                    .call::<Value>(Value::Table(lua_event))
                    .map_err(|e| e.to_string())?;
                self.apply_returned_actions_for_session(value, Some(session))?;
                Ok(())
            }
            Message::Tick { at_sample, session } => {
                let Some(callback) = self.on_tick.clone() else {
                    return Ok(());
                };
                self._host.shared().set_callback_session(session);
                self.budget.reset();
                let value = callback
                    .call::<Value>(at_sample)
                    .map_err(|e| e.to_string())?;
                self.apply_returned_actions_for_session(value, Some(session))?;
                Ok(())
            }
            Message::Token {
                token,
                at_sample,
                session,
            } => {
                let Some(callback) = self.on_token.clone() else {
                    return Ok(());
                };
                self._host.shared().set_callback_session(session);
                let lua_token = token_to_lua(&self.lua, &token).map_err(|e| e.to_string())?;
                self.budget.reset();
                let value = callback
                    .call::<Value>((lua_token, at_sample))
                    .map_err(|e| e.to_string())?;
                self.apply_returned_actions_for_session(value, Some(session))?;
                Ok(())
            }
            Message::Tentative {
                text,
                at_sample,
                session,
            } => {
                let Some(callback) = self.on_tentative.clone() else {
                    return Ok(());
                };
                self._host.shared().set_callback_session(session);
                self.budget.reset();
                let value = callback
                    .call::<Value>((text, at_sample))
                    .map_err(|e| e.to_string())?;
                self.apply_returned_actions_for_session(value, Some(session))?;
                Ok(())
            }
            Message::Command {
                name,
                args,
                session,
            } => {
                let Some(callback) = self.on_command.clone() else {
                    return Ok(());
                };
                self._host.shared().set_callback_session(session);
                let lua_args = json_to_lua(&self.lua, &args).map_err(|e| e.to_string())?;
                self.budget.reset();
                // false/nil is ignored; the consumer owns any unsupported log.
                let value = callback
                    .call::<Value>((name, lua_args))
                    .map_err(|e| e.to_string())?;
                if matches!(value, Value::Table(_)) {
                    self.apply_returned_actions_for_session(value, Some(session))?;
                } else {
                    self.apply_pending_actions_for_session(session);
                }
                Ok(())
            }
            Message::JobDone { job, result } => {
                let Some(callback) = self.on_job.clone() else {
                    return Ok(());
                };
                let session = job.session;
                self._host.shared().set_callback_session(session);
                let lua_job = job_to_lua(&self.lua, &job).map_err(|e| e.to_string())?;
                let lua_result = result_to_lua(&self.lua, &result).map_err(|e| e.to_string())?;
                self.budget.reset();
                let value = callback
                    .call::<Value>((lua_job, lua_result))
                    .map_err(|e| e.to_string())?;
                self.apply_returned_actions_for_session(value, Some(session))?;
                Ok(())
            }
            Message::PluginMessage {
                from,
                message,
                session,
            } => {
                let Some(callback) = self.on_message.clone() else {
                    return Ok(());
                };
                self._host.shared().set_callback_session(session);
                let lua_message = json_to_lua(&self.lua, &message).map_err(|e| e.to_string())?;
                self.budget.reset();
                let value = callback
                    .call::<Value>((from, lua_message))
                    .map_err(|e| e.to_string())?;
                self.apply_returned_actions_for_session(value, Some(session))?;
                Ok(())
            }
        }
    }

    fn apply_returned_actions_for_session(
        &self,
        value: Value,
        session: Option<u64>,
    ) -> Result<(), String> {
        let pending = self._host.shared().take_pending_actions();
        let mut actions = parse_actions(&self.lua, value)?;
        actions.extend(pending);
        if !actions.is_empty() {
            match session {
                Some(session) => self.actions.apply_for_session(session, actions),
                None => self.actions.apply(actions),
            }
        }
        Ok(())
    }

    /// Applies only the actions queued as host-call side effects during the
    /// current callback (for example shared `kv.set` change events), for
    /// callbacks that return no action list of their own.
    fn apply_pending_actions_for_session(&self, session: u64) {
        let actions = self._host.shared().take_pending_actions();
        if !actions.is_empty() {
            self.actions.apply_for_session(session, actions);
        }
    }
}
