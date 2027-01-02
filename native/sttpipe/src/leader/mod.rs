pub mod keys;
pub mod model;

#[cfg(target_os = "linux")]
mod wayland;

use serde_json::{Map, Value};
use std::time::Duration;
use sttpipe_protocol::client::send_command;
use sttpipe_toolkit::config::Config;

use crate::leader::model::parse_keymap;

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
    let timeout = Duration::from_millis(config.leader_timeout_ms.max(1) as u64);
    let reply = send_command(&config.socket_path, "keybinds", timeout, Map::new())?;
    if reply.get("ok").and_then(Value::as_bool) == Some(false) {
        let message = reply
            .get("error")
            .and_then(Value::as_str)
            .or_else(|| reply.get("message").and_then(Value::as_str))
            .unwrap_or("keybinds request failed");
        return Err(message.to_string());
    }
    let keymap = parse_keymap(&reply);
    if keymap.sections.is_empty() {
        println!("sttpipe leader: no keybinds configured");
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        wayland::run(config, keymap, timeout)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (config, keymap, timeout);
        Err("leader surface is not supported on this platform yet".to_string())
    }
}
