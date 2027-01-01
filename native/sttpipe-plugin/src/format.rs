use crate::host::{json_to_lua, HostShared, InstructionBudget, LogFn, MessageInbox};
use crate::loader::LoadedPlugin;
use mlua::{Function, Lua, Value};
use std::sync::{Arc, Mutex};
use sttpipe_dictation::display::DisplayStore;
use sttpipe_dictation::formatting::Formatter;

struct FormatterInner {
    _lua: Lua,
    shared: Arc<HostShared>,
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
                shared: plugin.host.shared(),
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
        // Formatters are pure and return only a string, so host side effects
        // (for example `kv.set`) cannot become actions; drain them so the
        // pending queue never grows without bound.
        let _ = inner.shared.take_pending_actions();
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
                        inner.shared.refresh_callback_session();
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
        inner.shared.refresh_callback_session();
        inner.budget.reset();
        let value = inner.format_fn.call::<Value>((tag, raw, final_));
        let _ = inner.shared.take_pending_actions();
        let value = match value {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::load_plugin;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use sttpipe_dictation::display::DisplayStore;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-format-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn formatter_disable_clears_published_display_items() {
        let dir = temp_dir("display-clear");
        let log: LogFn = Arc::new(|_| {});
        std::fs::write(
            dir.join("formatter.lua"),
            r#"
            local vb = require("sttpipe")
            return {
              format = function(tag, raw, final_)
                vb.display("wrapper", { type = "badge", text = tag })
                if raw == "boom" then
                  error("boom")
                end
                return raw
              end,
            }
            "#,
        )
        .unwrap();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["formatter"],
        });
        let plugin = load_plugin(&config, "formatter", log).unwrap();
        let store = Arc::new(DisplayStore::new());
        plugin.host.set_display_store(Arc::clone(&store));
        let formatter = LuaFormatter::from_plugin(&plugin).unwrap();
        assert_eq!(
            formatter.format("prose", "ok", false).as_deref(),
            Some("ok")
        );
        assert_eq!(
            serde_json::Value::Object(store.payload()),
            json!({"formatter.wrapper": {"type": "badge", "text": "prose"}})
        );
        assert_eq!(formatter.format("prose", "boom", false), None);
        assert!(store.payload().is_empty());
    }
}
