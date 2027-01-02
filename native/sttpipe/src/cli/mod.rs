mod args;
mod client;
mod daemon;
mod keybinds;
mod overlay_process;
mod serve;

#[cfg(test)]
mod tests;

use args::{parse_args, Command};
use client::send_simple;
use serde_json::{Map, Value};
use serve::serve;
use sttpipe_toolkit::config::{load_config, Config, Env};

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run_overlay(config: &Config) -> i32 {
    let overlay_config = sttpipe_protocol::overlay::OverlayConfig::new(
        config.socket_path.clone(),
        config.overlay_items.clone(),
    );
    #[cfg(target_os = "linux")]
    let result = crate::overlay::wayland::run(&overlay_config);
    #[cfg(target_os = "macos")]
    let result = crate::overlay::macos::run(&overlay_config);
    match result {
        Ok(()) => 0,
        Err(reason) => {
            eprintln!("sttpipe: {reason}");
            1
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn run_overlay(_config: &Config) -> i32 {
    eprintln!("sttpipe: overlay is not supported on this platform yet");
    1
}

const USAGE: &str =
    "usage: sttpipe [--config PATH] {serve [--overlay],overlay,leader,session-toggle,tag,output-mode,command,status} ...";

pub fn run(argv: Vec<String>, env: &Env) -> i32 {
    if argv.len() == 1 && (argv[0] == "--help" || argv[0] == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let parsed = match parse_args(&argv) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{USAGE}");
            eprintln!("sttpipe: {message}");
            return 2;
        }
    };
    let config = match load_config(parsed.config.as_deref(), env) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("sttpipe: {error}");
            return 1;
        }
    };
    match parsed.command {
        Command::Serve { overlay } => serve(&config, env, overlay, parsed.config.as_deref()),
        Command::Overlay => run_overlay(&config),
        Command::Leader => match crate::leader::run(&config) {
            Ok(()) => 0,
            Err(_) => 1,
        },
        Command::SessionToggle => send_simple(&config, "session-toggle", Map::new()),
        Command::Status => send_simple(&config, "status", Map::new()),
        Command::Tag(name) => {
            let mut fields = Map::new();
            fields.insert("tag".to_string(), Value::String(name));
            send_simple(&config, "tag", fields)
        }
        Command::OutputMode(mode) => {
            let mut args = Map::new();
            args.insert("mode".to_string(), Value::String(mode));
            let mut fields = Map::new();
            fields.insert("name".to_string(), Value::String("output_mode".to_string()));
            fields.insert("args".to_string(), Value::Object(args));
            send_simple(&config, "command", fields)
        }
        Command::Custom { name, args } => {
            let mut fields = Map::new();
            fields.insert("name".to_string(), Value::String(name));
            fields.insert("args".to_string(), Value::Object(args));
            send_simple(&config, "command", fields)
        }
    }
}
