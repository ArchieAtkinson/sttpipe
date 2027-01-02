pub mod keymap;
pub mod keys;
mod lock;
pub mod model;

#[cfg(target_os = "linux")]
mod wayland;

use serde_json::{Map, Value};
use std::time::Duration;
use sttpipe_protocol::client::send_command;
use sttpipe_toolkit::config::Config;

use crate::leader::model::{parse_keymap, LeaderKeymap};

const KEYBINDS_QUERY_TIMEOUT: Duration = Duration::from_millis(2000);
pub(super) const DISPATCH_TIMEOUT: Duration = Duration::from_secs(15);

pub fn run(config: &Config) -> Result<(), String> {
    match run_inner(config) {
        Ok(()) => Ok(()),
        Err(error) => {
            eprintln!("sttpipe leader: {error}");
            Err(error)
        }
    }
}

fn run_inner(config: &Config) -> Result<(), String> {
    let lock_path = lock::lock_path(&config.socket_path);
    let lock = lock::LeaderLock::acquire(&lock_path)
        .map_err(|error| format!("cannot acquire leader lock: {error}"))?;
    if lock.is_none() {
        // Another palette already holds the keyboard grab; do not stack one.
        return Ok(());
    }
    let reply = send_command(
        &config.socket_path,
        "keybinds",
        KEYBINDS_QUERY_TIMEOUT,
        Map::new(),
    )?;
    let keymap = parse_keybinds_reply(&reply)?;
    let idle_timeout = Duration::from_millis(config.leader_timeout_ms.max(1) as u64);
    #[cfg(target_os = "linux")]
    {
        wayland::run(config, keymap, idle_timeout)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, keymap, idle_timeout);
        Err("leader surface is not supported on this platform yet".to_string())
    }
}

fn parse_keybinds_reply(reply: &Value) -> Result<LeaderKeymap, String> {
    check_reply_ok(reply, "keybinds request failed")?;
    let keymap = parse_keymap(reply);
    if keymap.sections.is_empty() {
        return Err("no keybinds configured".to_string());
    }
    Ok(keymap)
}

pub(super) fn check_reply_ok(reply: &Value, fallback: &str) -> Result<(), String> {
    if reply.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let message = reply
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| reply.get("message").and_then(Value::as_str))
        .unwrap_or(fallback);
    Err(message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_keybinds_reply_is_an_error() {
        let error = parse_keybinds_reply(&json!({ "ok": true, "plugins": [] })).unwrap_err();
        assert_eq!(error, "no keybinds configured");

        let error = parse_keybinds_reply(&json!({ "ok": true })).unwrap_err();
        assert_eq!(error, "no keybinds configured");
    }

    #[test]
    fn failed_keybinds_reply_returns_the_daemon_error() {
        let error = parse_keybinds_reply(&json!({
            "ok": false,
            "error": "daemon unavailable",
        }))
        .unwrap_err();
        assert_eq!(error, "daemon unavailable");
    }

    #[test]
    fn check_reply_ok_reports_daemon_errors_and_fallbacks() {
        assert_eq!(check_reply_ok(&json!({ "ok": true }), "fallback"), Ok(()));
        assert_eq!(
            check_reply_ok(&json!({ "ok": false, "error": "boom" }), "fallback"),
            Err("boom".to_string())
        );
        assert_eq!(
            check_reply_ok(&json!({ "ok": false }), "fallback"),
            Err("fallback".to_string())
        );
        assert_eq!(
            check_reply_ok(&json!({ "ok": false, "message": "nope" }), "fallback"),
            Err("nope".to_string())
        );
    }
}
