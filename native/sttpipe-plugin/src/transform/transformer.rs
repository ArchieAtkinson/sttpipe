use super::parse::parse_result_value;
use super::token::token_to_lua;
use crate::host::{json_to_lua, HostShared, InstructionBudget, LogFn, MessageInbox};
use crate::loader::LoadedPlugin;
use mlua::{Function, Lua, Table, Value};
use std::sync::Arc;
use sttpipe_dictation::display::DisplayStore;
use sttpipe_dictation::stream::{TransformResult, Transformer};
use sttpipe_dictation::tokens::Token;

pub struct LuaTransformer {
    name: String,
    shared: Arc<HostShared>,
    lua: Lua,
    feed_fn: Option<Function>,
    flush_fn: Option<Function>,
    on_message: Option<Function>,
    inbox: Option<Arc<MessageInbox>>,
    budget: InstructionBudget,
    log: LogFn,
    display: Option<Arc<DisplayStore>>,
    disabled: bool,
}

impl LuaTransformer {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        name: &str,
        shared: Arc<HostShared>,
        lua: &Lua,
        table: &Table,
        budget: InstructionBudget,
        log: LogFn,
        inbox: Option<Arc<MessageInbox>>,
        display: Option<Arc<DisplayStore>>,
    ) -> Result<Self, String> {
        let feed_fn = table
            .get::<Option<Function>>("feed")
            .map_err(|e| e.to_string())?;
        let flush_fn = table
            .get::<Option<Function>>("flush")
            .map_err(|e| e.to_string())?;
        let on_message = table
            .get::<Option<Function>>("on_message")
            .map_err(|e| e.to_string())?;
        Ok(Self {
            name: name.to_string(),
            shared,
            lua: lua.clone(),
            feed_fn,
            flush_fn,
            on_message,
            inbox,
            budget,
            log,
            display,
            disabled: false,
        })
    }

    pub fn from_plugin(plugin: &LoadedPlugin) -> Result<Self, String> {
        Self::new(
            &plugin.name,
            plugin.host.shared(),
            plugin.host.lua(),
            &plugin.table,
            plugin.host.budget(),
            plugin.host.log_fn(),
            plugin.host.message_inbox(),
            plugin.host.display_store(),
        )
    }

    fn drain_messages(&mut self) -> Result<(), String> {
        let Some(inbox) = self.inbox.clone() else {
            return Ok(());
        };
        let messages = inbox.drain();
        let Some(callback) = self.on_message.clone() else {
            return Ok(());
        };
        for (from, value) in messages {
            let lua_value = json_to_lua(&self.lua, &value).map_err(|e| e.to_string())?;
            self.shared.refresh_callback_session();
            self.budget.reset();
            callback
                .call::<Value>((from, lua_value))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    fn disable(&mut self, err: &str) {
        if !self.disabled {
            self.disabled = true;
            if let Some(display) = &self.display {
                display.clear_plugin(&self.name);
            }
            (self.log)(&format!("text plugin {} disabled: {err}", self.name));
        }
    }

    fn passthrough(token: Token) -> TransformResult {
        TransformResult {
            tokens: vec![token],
            actions: Vec::new(),
        }
    }

    /// Best-effort recovery on a failed feed: ask the plugin to flush whatever
    /// it was holding, then pass the current token through and disable it.
    fn fail_feed(&mut self, token: Token, err: &str) -> TransformResult {
        let mut recovered = if self.disabled {
            TransformResult::default()
        } else if let Some(function) = self.flush_fn.clone() {
            self.shared.refresh_callback_session();
            self.budget.reset();
            match function.call::<Value>(()) {
                Ok(value) => parse_result_value(&self.lua, value).unwrap_or_default(),
                Err(_) => TransformResult::default(),
            }
        } else {
            TransformResult::default()
        };
        self.disable(err);
        recovered.tokens.push(token);
        recovered
    }
}

impl Transformer for LuaTransformer {
    fn name(&self) -> &str {
        &self.name
    }

    fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
        if self.disabled {
            return Ok(Self::passthrough(token));
        }
        if let Err(err) = self.drain_messages() {
            self.disable(&err);
            return Ok(Self::passthrough(token));
        }
        let Some(function) = self.feed_fn.clone() else {
            return Ok(Self::passthrough(token));
        };
        let lua_token = match token_to_lua(&self.lua, &token) {
            Ok(value) => value,
            Err(err) => return Ok(self.fail_feed(token, &err.to_string())),
        };
        self.shared.refresh_callback_session();
        self.budget.reset();
        let value = match function.call::<Value>(lua_token) {
            Ok(value) => value,
            Err(err) => return Ok(self.fail_feed(token, &err.to_string())),
        };
        let pending = self.shared.take_pending_actions();
        match parse_result_value(&self.lua, value) {
            Ok(mut result) => {
                result.actions.extend(pending);
                Ok(result)
            }
            Err(err) => Ok(self.fail_feed(token, &err)),
        }
    }

    fn flush(&mut self) -> Result<TransformResult, String> {
        if self.disabled {
            return Ok(TransformResult::default());
        }
        if let Err(err) = self.drain_messages() {
            self.disable(&err);
            return Ok(TransformResult::default());
        }
        let Some(function) = self.flush_fn.clone() else {
            return Ok(TransformResult::default());
        };
        self.shared.refresh_callback_session();
        self.budget.reset();
        let value = match function.call::<Value>(()) {
            Ok(value) => value,
            Err(err) => {
                self.disable(&err.to_string());
                return Ok(TransformResult::default());
            }
        };
        let pending = self.shared.take_pending_actions();
        match parse_result_value(&self.lua, value) {
            Ok(mut result) => {
                result.actions.extend(pending);
                Ok(result)
            }
            Err(err) => {
                self.disable(&err);
                Ok(TransformResult::default())
            }
        }
    }
}

#[cfg(test)]
#[path = "transformer_tests.rs"]
mod tests;
