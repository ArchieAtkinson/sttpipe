use crate::plugin::host::{InstructionBudget, LogFn};
use crate::plugin::loader::LoadedPlugin;
use mlua::{Function, Lua, Value};
use std::sync::Mutex;
use voice_bridge_core::formatting::Formatter;

struct FormatterInner {
    _lua: Lua,
    format_fn: Function,
    budget: InstructionBudget,
    log: LogFn,
    name: String,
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
        Ok(Self {
            inner: Mutex::new(FormatterInner {
                _lua: plugin.host.lua().clone(),
                format_fn,
                budget: plugin.host.budget(),
                log: plugin.host.log_fn(),
                name: plugin.name.clone(),
                disabled: false,
            }),
        })
    }

    fn disable(inner: &mut FormatterInner, err: &str) {
        if !inner.disabled {
            inner.disabled = true;
            (inner.log)(&format!("formatter plugin {} disabled: {err}", inner.name));
        }
    }
}

impl Formatter for LuaFormatter {
    fn format(&self, tag: &str, raw: &str, final_: bool) -> Option<String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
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
