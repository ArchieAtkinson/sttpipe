use crate::display::DisplayStore;
use crate::plugin::host::{json_to_lua, InstructionBudget, LogFn, MessageInbox};
use crate::plugin::loader::LoadedPlugin;
use mlua::{Function, Lua, Value};
use std::sync::{Arc, Mutex};
use crate::formatting::Formatter;

struct FormatterInner {
    _lua: Lua,
    format_fn: Function,
    on_message: Option<Function>,
    inbox: Option<Arc<MessageInbox>>,
    budget: InstructionBudget,
    log: LogFn,
    name: String,
    display: Option<Arc<DisplayStore>>,
    disabled: bool,
}

pub struct LuaFormatter {
    inner: Mutex<FormatterInner>,
}

impl LuaFormatter {
    pub fn from_plugin(plugin: &LoadedPlugin) -> Result<Self, String> {
        let format_fn = plugin
            .table
            .get::<Option<Function>>("format")
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "formatter plugin has no format function".to_string())?;
        let on_message = plugin
            .table
            .get::<Option<Function>>("on_message")
            .map_err(|e| e.to_string())?;
        Ok(Self {
            inner: Mutex::new(FormatterInner {
                _lua: plugin.host.lua().clone(),
                format_fn,
                on_message,
                inbox: plugin.host.message_inbox(),
                budget: plugin.host.budget(),
                log: plugin.host.log_fn(),
                name: plugin.name.clone(),
                display: plugin.host.display_store(),
                disabled: false,
            }),
        })
    }

    fn disable(inner: &mut FormatterInner, err: &str) {
        if !inner.disabled {
            inner.disabled = true;
            if let Some(display) = &inner.display {
                display.clear_plugin(&inner.name);
            }
            (inner.log)(&format!("formatter plugin {} disabled: {err}", inner.name));
        }
    }
}

impl Formatter for LuaFormatter {
    fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(inbox) = inner.inbox.clone() {
            let messages = inbox.drain();
            if !inner.disabled {
                if let Some(callback) = inner.on_message.clone() {
                    for (from, value) in messages {
                        let lua_value = match json_to_lua(&inner._lua, &value) {
                            Ok(value) => value,
                            Err(err) => {
                                Self::disable(&mut inner, &err.to_string());
                                return None;
                            }
                        };
                        inner.budget.reset();
                        if let Err(err) = callback.call::<Value>((from, lua_value)) {
                            Self::disable(&mut inner, &err.to_string());
                            return None;
                        }
                    }
                }
            }
        }
        if inner.disabled {
            return None;
        }
        inner.budget.reset();
        let value = match inner.format_fn.call::<Value>((tag, raw, final_)) {
            Ok(value) => value,
            Err(err) => {
                Self::disable(&mut inner, &err.to_string());
                return None;
            }
        };
        match value {
            Value::Nil => None,
            Value::String(text) => match text.to_str() {
                Ok(text) => Some(text.to_string()),
                Err(err) => {
                    Self::disable(&mut inner, &err.to_string());
                    None
                }
            },
            other => {
                Self::disable(
                    &mut inner,
                    &format!(
                        "format must return a string or nil, got {}",
                        other.type_name()
                    ),
                );
                None
            }
        }
    }
}
