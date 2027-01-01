use super::jobs::{result_to_lua, Job, RunOptions};
use super::process::{command_argv, run_process_cancellable};
use super::shared::HostShared;
use super::{API_VERSION, ROLE_CONSUMER};
use mlua::{Lua, LuaSerdeExt, Table, Value};
use serde_json::Value as JsonValue;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(super) fn build_module(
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
    features.set("tick", true)?;
    features.set("token", true)?;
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
pub(super) fn make_readonly(lua: &Lua, value: &Value) -> mlua::Result<Value> {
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

#[cfg(test)]
#[path = "lua_tests.rs"]
mod tests;
