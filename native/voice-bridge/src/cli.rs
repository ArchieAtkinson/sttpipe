use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as ProcessCommand};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use voice_bridge_core::capture::{AudioFrame, Capture, PwRecordCapture};
use voice_bridge_core::stt::SttProcess;
use voice_bridge_toolkit::config::{load_config, resolve_worker_bin, Config, Env};
use voice_bridge_toolkit::dictation::Daemon;
use voice_bridge_toolkit::display::DisplayStore;
use voice_bridge_toolkit::formatting::{Formatter, FormatterChain};
use voice_bridge_toolkit::pipeline::TextPipeline;
use voice_bridge_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use voice_bridge_toolkit::plugin::format::LuaFormatter;
use voice_bridge_toolkit::plugin::host::{LogFn, SessionFn, StatusFn, TimelineFn};
use voice_bridge_toolkit::plugin::loader::{load_plugins, LoadedPlugin};
use voice_bridge_toolkit::plugin::transform::LuaTransformer;
use voice_bridge_toolkit::server::{send_command, BroadcastSink, Broadcaster, Server};
use voice_bridge_toolkit::stream::{Action, CoreSink, Event, Transformer};

const USAGE: &str = "usage: voice-bridge [--config PATH] {serve [--overlay],overlay,session-toggle,tag,command,status} ...";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve { overlay: bool },
    Overlay,
    SessionToggle,
    Status,
    Tag(String),
    Custom { name: String, args: Map<String, Value> },
}

#[derive(Debug, PartialEq, Eq)]
pub struct ParsedArgs {
    pub config: Option<PathBuf>,
    pub command: Command,
}

pub fn parse_args(args: &[String]) -> Result<ParsedArgs, String> {
    let mut index = 0;
    let mut config = None;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--config" {
            index += 1;
            if index >= args.len() {
                return Err("--config requires a path".to_string());
            }
            config = Some(PathBuf::from(&args[index]));
            index += 1;
        } else if let Some(value) = arg.strip_prefix("--config=") {
            if value.is_empty() {
                return Err("--config requires a path".to_string());
            }
            config = Some(PathBuf::from(value));
            index += 1;
        } else {
            break;
        }
    }
    if index >= args.len() {
        return Err("a command is required".to_string());
    }
    let name = args[index].as_str();
    let rest = &args[index + 1..];
    let command = match name {
        "serve" => match rest {
            [] => Command::Serve { overlay: false },
            [flag] if flag == "--overlay" => Command::Serve { overlay: true },
            _ => return Err("invalid arguments for serve".to_string()),
        },
        "overlay" => {
            if rest.is_empty() {
                Command::Overlay
            } else {
                return Err("invalid arguments for overlay".to_string());
            }
        }
        "session-toggle" => {
            if rest.is_empty() {
                Command::SessionToggle
            } else {
                return Err("invalid arguments for session-toggle".to_string());
            }
        }
        "status" => {
            if rest.is_empty() {
                Command::Status
            } else {
                return Err("invalid arguments for status".to_string());
            }
        }
        "tag" => match rest {
            [tag] if !tag.is_empty() => Command::Tag(tag.clone()),
            [_] => return Err("tag must not be empty".to_string()),
            _ => return Err("tag requires a name".to_string()),
        },
        "command" => {
            let Some((name, arg_tokens)) = rest.split_first() else {
                return Err("command requires a name".to_string());
            };
            if name.is_empty() {
                return Err("command name must not be empty".to_string());
            }
            let mut args = Map::new();
            for token in arg_tokens {
                let Some((key, value)) = token.split_once('=') else {
                    return Err(format!(
                        "command arguments must be key=value, got: {token}"
                    ));
                };
                if key.is_empty() {
                    return Err("command argument key must not be empty".to_string());
                }
                args.insert(key.to_string(), Value::String(value.to_string()));
            }
            Command::Custom {
                name: name.clone(),
                args,
            }
        }
        other => return Err(format!("unknown command: {other}")),
    };
    Ok(ParsedArgs { config, command })
}

pub fn overlay_command(exe: &Path, config_path: Option<&Path>) -> Vec<String> {
    let mut command = vec![exe.to_string_lossy().into_owned()];
    if let Some(path) = config_path {
        command.push("--config".to_string());
        command.push(path.to_string_lossy().into_owned());
    }
    command.push("overlay".to_string());
    command
}

trait OverlayProcess {
    fn poll(&mut self) -> Option<i32>;
    fn terminate(&mut self);
    fn wait_timeout(&mut self, timeout: Duration) -> bool;
    fn kill(&mut self);
    fn wait(&mut self);
}

impl OverlayProcess for Child {
    fn poll(&mut self) -> Option<i32> {
        match self.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            Ok(None) => None,
            Err(_) => Some(-1),
        }
    }

    fn terminate(&mut self) {
        unsafe {
            libc::kill(self.id() as i32, libc::SIGTERM);
        }
    }

    fn wait_timeout(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            match self.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) => {}
                Err(_) => return true,
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn kill(&mut self) {
        let _ = Child::kill(self);
    }

    fn wait(&mut self) {
        let _ = Child::wait(self);
    }
}

fn stop_overlay(process: &mut dyn OverlayProcess) {
    if process.poll().is_some() {
        return;
    }
    process.terminate();
    if !process.wait_timeout(Duration::from_secs(2)) {
        process.kill();
        process.wait();
    }
}

fn spawn_overlay_child(argv: &[String]) -> io::Result<Child> {
    if argv.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty overlay command",
        ));
    }
    ProcessCommand::new(&argv[0]).args(&argv[1..]).spawn()
}

fn start_overlay_with<F, L>(
    exe: &Path,
    config_path: Option<&Path>,
    spawn: F,
    log: L,
) -> Option<Child>
where
    F: FnOnce(&[String]) -> io::Result<Child>,
    L: FnOnce(&str),
{
    let argv = overlay_command(exe, config_path);
    match spawn(&argv) {
        Ok(child) => Some(child),
        Err(error) => {
            log(&format!("voice-bridge: overlay failed to start: {error}"));
            None
        }
    }
}

fn start_overlay(config_path: Option<&Path>) -> Option<Child> {
    match std::env::current_exe() {
        Ok(exe) => start_overlay_with(&exe, config_path, spawn_overlay_child, |line| {
            eprintln!("{line}");
        }),
        Err(error) => {
            eprintln!("voice-bridge: overlay failed to start: {error}");
            None
        }
    }
}

pub fn run(argv: Vec<String>, env: &Env) -> i32 {
    if argv.len() == 1 && (argv[0] == "--help" || argv[0] == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let parsed = match parse_args(&argv) {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{USAGE}");
            eprintln!("voice-bridge: {message}");
            return 2;
        }
    };
    let config = match load_config(parsed.config.as_deref(), env) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("voice-bridge: {error}");
            return 1;
        }
    };
    match parsed.command {
        Command::Serve { overlay } => {
            serve(&config, env, overlay, parsed.config.as_deref())
        }
        Command::Overlay => match crate::overlay::render::run(&config) {
            Ok(()) => 0,
            Err(reason) => {
                eprintln!("voice-bridge: {reason}");
                1
            }
        },
        Command::SessionToggle => send_simple(&config, "session-toggle", Map::new()),
        Command::Status => send_simple(&config, "status", Map::new()),
        Command::Tag(name) => {
            let mut fields = Map::new();
            fields.insert("tag".to_string(), Value::String(name));
            send_simple(&config, "tag", fields)
        }
        Command::Custom { name, args } => {
            let mut fields = Map::new();
            fields.insert("name".to_string(), Value::String(name));
            fields.insert("args".to_string(), Value::Object(args));
            send_simple(&config, "command", fields)
        }
    }
}

fn send_simple(config: &Config, command: &str, fields: Map<String, Value>) -> i32 {
    match send_command(
        &config.socket_path,
        command,
        Duration::from_secs(15),
        fields,
    ) {
        Ok(reply) => {
            let ok = reply.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if !ok {
                let error = match reply.get("error") {
                    Some(Value::String(message)) => message.clone(),
                    Some(other) => other.to_string(),
                    None => "command failed".to_string(),
                };
                eprintln!("voice-bridge: {error}");
                return 1;
            }
            let state = reply.get("state").and_then(Value::as_str).unwrap_or("");
            let tag = reply.get("tag").and_then(Value::as_str).unwrap_or("");
            let line = format!("{state} {tag}");
            let line = line.trim();
            if !line.is_empty() {
                println!("{line}");
            }
            0
        }
        Err(error) => {
            eprintln!("voice-bridge: {error}");
            1
        }
    }
}

struct DaemonActions {
    daemon: Mutex<Option<Weak<Daemon>>>,
}

impl DaemonActions {
    fn new() -> Self {
        Self {
            daemon: Mutex::new(None),
        }
    }

    fn attach(&self, daemon: &Arc<Daemon>) {
        *self
            .daemon
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::downgrade(daemon));
    }

    fn upgrade(&self) -> Option<Arc<Daemon>> {
        self.daemon
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
    }
}

impl ActionSink for DaemonActions {
    fn apply(&self, actions: Vec<Action>) {
        if let Some(daemon) = self.upgrade() {
            daemon.apply_actions(actions);
        }
    }

    fn apply_for_session(&self, session: u64, actions: Vec<Action>) {
        if let Some(daemon) = self.upgrade() {
            daemon.apply_actions_for_session(session, actions);
        }
    }

    fn fatal(&self, message: String) {
        if let Some(daemon) = self.upgrade() {
            // A transformer callback runs while the daemon lock is held, so
            // locking the daemon here would deadlock. Apply the fatal failure
            // on a fresh thread after the callback unwinds.
            let _ = std::thread::Builder::new()
                .name("plugin-fatal".to_string())
                .spawn(move || daemon.fatal_plugin_failure(message));
        }
    }
}

struct DaemonQueries {
    daemon: Mutex<Option<Weak<Daemon>>>,
}

impl DaemonQueries {
    fn new() -> Self {
        Self {
            daemon: Mutex::new(None),
        }
    }

    fn attach(&self, daemon: &Arc<Daemon>) {
        *self
            .daemon
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::downgrade(daemon));
    }

    fn upgrade(&self) -> Option<Arc<Daemon>> {
        self.daemon
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(Weak::upgrade)
    }

    fn status(&self) -> Value {
        self.upgrade()
            .map(|daemon| daemon.plugin_status())
            .unwrap_or(Value::Null)
    }

    fn timeline(&self) -> Value {
        self.upgrade()
            .map(|daemon| daemon.plugin_timeline())
            .unwrap_or(Value::Null)
    }

    fn session(&self) -> u64 {
        self.upgrade()
            .map(|daemon| daemon.plugin_session_generation())
            .unwrap_or(0)
    }
}

fn build_plugins(
    loaded: Vec<LoadedPlugin>,
    actions: Arc<dyn ActionSink>,
    display: &Arc<DisplayStore>,
    queries: &Arc<DaemonQueries>,
    log: LogFn,
) -> (
    Vec<Box<dyn Transformer>>,
    Vec<Arc<dyn Formatter>>,
    Vec<LuaConsumer>,
) {
    let mut transformers: Vec<Box<dyn Transformer>> = Vec::new();
    let mut formatters: Vec<Arc<dyn Formatter>> = Vec::new();
    let mut consumers: Vec<LuaConsumer> = Vec::new();
    for plugin in loaded {
        let role_count = plugin.roles.transformer as u8
            + plugin.roles.formatter as u8
            + plugin.roles.consumer as u8;
        if role_count > 1 {
            log(&format!(
                "plugin {} failed: multi-role plugin was not split into separate Lua hosts",
                plugin.name
            ));
            continue;
        }
        plugin.host.set_display_store(Arc::clone(display));
        let fatal_actions = actions.clone();
        plugin.host.set_fatal_handler(Arc::new(move |message| {
            fatal_actions.fatal(message.to_string());
        }));
        let status_queries = Arc::clone(queries);
        let status_provider: StatusFn = Arc::new(move || status_queries.status());
        plugin.host.set_status_provider(status_provider);
        let timeline_queries = Arc::clone(queries);
        let timeline_provider: TimelineFn = Arc::new(move || timeline_queries.timeline());
        plugin.host.set_timeline_provider(timeline_provider);
        let session_queries = Arc::clone(queries);
        let session_provider: SessionFn = Arc::new(move || session_queries.session());
        plugin.host.set_session_provider(session_provider);
        if plugin.roles.transformer {
            match LuaTransformer::from_plugin(&plugin) {
                Ok(transformer) => transformers.push(Box::new(transformer)),
                Err(error) => log(&format!("plugin {} failed: {error}", plugin.name)),
            }
        }
        if plugin.roles.formatter {
            match LuaFormatter::from_plugin(&plugin) {
                Ok(formatter) => formatters.push(Arc::new(formatter)),
                Err(error) => log(&format!("plugin {} failed: {error}", plugin.name)),
            }
        }
        if plugin.roles.consumer {
            consumers.push(LuaConsumer::from_plugin(plugin));
        }
    }
    (transformers, formatters, consumers)
}

struct BinaryCapture(PwRecordCapture);

impl Capture for BinaryCapture {
    fn start(
        &mut self,
        on_frame: Box<dyn Fn(AudioFrame) + Send>,
        on_error: Box<dyn Fn(String) + Send>,
    ) -> io::Result<()> {
        self.0.start(on_frame, on_error)
    }

    fn stop(&mut self) {
        self.0.stop();
    }
}

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_signal: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

fn install_signal_handlers() {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGINT, handle_shutdown_signal as usize);
        libc::signal(libc::SIGTERM, handle_shutdown_signal as usize);
    }
}

fn serve(config: &Config, env: &Env, overlay: bool, config_path: Option<&Path>) -> i32 {
    let log: LogFn = Arc::new(|message: &str| eprintln!("voice-bridge: {message}"));
    let view = config.config_view(env);
    let loaded = match load_plugins(&view, log.clone()) {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!("voice-bridge: {error}");
            return 1;
        }
    };
    let actions = Arc::new(DaemonActions::new());
    let queries = Arc::new(DaemonQueries::new());
    let display = Arc::new(DisplayStore::new());
    let hub = Arc::new(Broadcaster::new());
    let (transformers, formatters, consumers) = build_plugins(
        loaded,
        actions.clone(),
        &display,
        &queries,
        log.clone(),
    );
    let dispatcher = Arc::new(Dispatcher::new(consumers, actions.clone(), log.clone()));
    let sink: Arc<dyn CoreSink> = Arc::new(BroadcastSink::new(
        dispatcher.clone() as Arc<dyn CoreSink>,
        Arc::clone(&hub),
    ));
    let pipeline = TextPipeline::new(transformers, log.clone());
    let formatter: Arc<dyn Formatter> = Arc::new(FormatterChain::new(formatters));

    let worker_bin = resolve_worker_bin(&config.stt_worker_bin);
    let mut stt_command = vec![
        worker_bin,
        "--model".to_string(),
        config.model_path.to_string_lossy().into_owned(),
        "--backend".to_string(),
        config.stt_backend.clone(),
    ];
    if config.stt_perf_log {
        stt_command.push("--perf-log".to_string());
    }
    let make_stt = {
        let command = stt_command.clone();
        let log = log.clone();
        move || SttProcess::new(command.clone(), log.clone())
    };
    let stt = make_stt();
    let capture = BinaryCapture(PwRecordCapture::new(
        config.capture_bin.clone(),
        config.capture_target.clone(),
        80,
    ));
    let core_config = config.core_config();
    let daemon = Daemon::new(
        core_config,
        Arc::clone(&display),
        Box::new(capture),
        stt,
        Box::new(make_stt),
        pipeline,
        formatter,
        sink,
        log.clone(),
    );
    daemon.set_broadcaster(Arc::clone(&hub));
    actions.attach(&daemon);
    queries.attach(&daemon);
    daemon.prepare();
    dispatcher.event(Event::lifecycle(
        "startup",
        0,
        "idle",
        None,
        Map::new(),
        queries.timeline(),
    ));
    if !dispatcher.drain(Duration::from_secs(1)) {
        log("startup plugin actions did not finish within 1s");
    }

    let handler_daemon = Arc::clone(&daemon);
    let handler: Arc<dyn Fn(Value) -> Value + Send + Sync> =
        Arc::new(move |request| dispatch_request(&handler_daemon, request));
    let socket_path = config.socket_path.clone();
    let server = match Server::bind_with_broadcaster(&socket_path, handler, Arc::clone(&hub)) {
        Ok(server) => Arc::new(server),
        Err(error) => {
            eprintln!("voice-bridge: {error}");
            daemon.close();
            dispatcher.close();
            return 1;
        }
    };

    let mut overlay_child = if overlay {
        start_overlay(config_path)
    } else {
        None
    };

    install_signal_handlers();
    let serve_server = Arc::clone(&server);
    let server_thread = std::thread::spawn(move || serve_server.serve_forever());
    while !SHUTDOWN_REQUESTED.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
    }
    server.shutdown();
    let _ = server_thread.join();
    if let Some(mut child) = overlay_child.take() {
        stop_overlay(&mut child);
    }
    daemon.close();
    dispatcher.close();
    let _ = fs::remove_file(&socket_path);
    0
}

fn dispatch_request(daemon: &Daemon, request: Value) -> Value {
    let Some(object) = request.as_object() else {
        return error_reply("unknown command: null".to_string());
    };
    let Some(command) = object.get("cmd").and_then(Value::as_str) else {
        let display = match object.get("cmd") {
            Some(Value::String(value)) => value.clone(),
            Some(Value::Null) | None => "null".to_string(),
            Some(other) => other.to_string(),
        };
        return error_reply(format!("unknown command: {display}"));
    };
    match command {
        "tag" => match object.get("tag") {
            Some(Value::String(value)) => daemon.tag(value),
            Some(Value::Null) | None => error_reply("tag requires a name".to_string()),
            Some(_) => error_reply("tag must be a string".to_string()),
        },
        "session-toggle" => daemon.session_toggle(),
        "status" => daemon.status(),
        "timeline" => daemon.timeline(),
        "display" => daemon.display(),
        "command" => {
            let name = match object.get("name") {
                Some(Value::String(value)) if !value.is_empty() => value.clone(),
                Some(Value::String(_)) => {
                    return error_reply("command name must not be empty".to_string())
                }
                _ => return error_reply("command requires a name".to_string()),
            };
            let args = match object.get("args") {
                Some(Value::Object(args)) => args.clone(),
                None | Some(Value::Null) => Map::new(),
                _ => return error_reply("command args must be an object".to_string()),
            };
            daemon.command(&name, args)
        }
        other => error_reply(format!("unknown command: {other}")),
    }
}

fn error_reply(message: String) -> Value {
    serde_json::json!({"ok": false, "error": message})
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeProcess {
        returncode: Option<i32>,
        hang: bool,
        terminated: bool,
        killed: bool,
        wait_calls: Vec<Option<Duration>>,
    }

    impl FakeProcess {
        fn new(hang: bool) -> Self {
            Self {
                returncode: None,
                hang,
                terminated: false,
                killed: false,
                wait_calls: Vec::new(),
            }
        }
    }

    impl OverlayProcess for FakeProcess {
        fn poll(&mut self) -> Option<i32> {
            self.returncode
        }

        fn terminate(&mut self) {
            self.terminated = true;
        }

        fn wait_timeout(&mut self, timeout: Duration) -> bool {
            self.wait_calls.push(Some(timeout));
            if self.hang && self.returncode.is_none() {
                false
            } else {
                self.returncode = Some(0);
                true
            }
        }

        fn kill(&mut self) {
            self.killed = true;
            self.returncode = Some(-9);
        }

        fn wait(&mut self) {
            self.wait_calls.push(None);
        }
    }

    #[test]
    fn serve_overlay_flag_launches_child_with_config() {
        let exe = Path::new("/opt/voice-bridge");
        assert_eq!(
            overlay_command(exe, None),
            vec!["/opt/voice-bridge".to_string(), "overlay".to_string()]
        );
        assert_eq!(
            overlay_command(exe, Some(Path::new("/tmp/vb.toml"))),
            vec![
                "/opt/voice-bridge".to_string(),
                "--config".to_string(),
                "/tmp/vb.toml".to_string(),
                "overlay".to_string(),
            ]
        );
        let parsed = parse_args(&[
            "--config".to_string(),
            "/tmp/vb.toml".to_string(),
            "serve".to_string(),
            "--overlay".to_string(),
        ])
        .unwrap();
        assert_eq!(parsed.config, Some(PathBuf::from("/tmp/vb.toml")));
        assert_eq!(parsed.command, Command::Serve { overlay: true });
    }

    #[test]
    fn overlay_start_failure_does_not_stop_serve() {
        let mut seen = Vec::new();
        let mut logs = Vec::new();
        let child = start_overlay_with(
            Path::new("/opt/voice-bridge"),
            Some(Path::new("/tmp/vb.toml")),
            |argv| {
                seen = argv.to_vec();
                Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no such executable",
                ))
            },
            |line| logs.push(line.to_string()),
        );
        assert!(child.is_none());
        assert_eq!(
            seen,
            vec![
                "/opt/voice-bridge".to_string(),
                "--config".to_string(),
                "/tmp/vb.toml".to_string(),
                "overlay".to_string(),
            ]
        );
        assert_eq!(logs.len(), 1);
        assert!(
            logs[0].starts_with("voice-bridge: overlay failed to start:"),
            "{:?}",
            logs
        );
        assert!(logs[0].contains("no such executable"), "{:?}", logs);
    }

    #[test]
    fn stop_overlay_terminates_and_kills_after_timeout() {
        let mut proc = FakeProcess::new(false);
        stop_overlay(&mut proc);
        assert!(proc.terminated);
        assert!(!proc.killed);
        assert_eq!(proc.wait_calls, vec![Some(Duration::from_secs(2))]);

        let mut hanging = FakeProcess::new(true);
        stop_overlay(&mut hanging);
        assert!(hanging.terminated);
        assert!(hanging.killed);
        assert_eq!(
            hanging.wait_calls,
            vec![Some(Duration::from_secs(2)), None]
        );
    }

    #[test]
    fn stop_overlay_leaves_exited_process_alone() {
        let mut proc = FakeProcess::new(false);
        proc.returncode = Some(0);
        stop_overlay(&mut proc);
        assert!(!proc.terminated);
        assert!(proc.wait_calls.is_empty());
    }

    struct FatalSink {
        fatals: Mutex<Vec<String>>,
    }

    impl ActionSink for FatalSink {
        fn apply(&self, _actions: Vec<Action>) {}
        fn fatal(&self, message: String) {
            self.fatals.lock().unwrap().push(message);
        }
    }

    fn plugin_temp_dir(tag: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-cli-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn plugin_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let captured = logs.clone();
        let log: LogFn = Arc::new(move |line: &str| {
            captured.lock().unwrap().push(line.to_string());
        });
        (log, logs)
    }

    #[test]
    fn transformer_only_fatal_reaches_action_sink() {
        let dir = plugin_temp_dir("transformer-fatal");
        let (log, _logs) = plugin_logs();
        fs::write(
            dir.join("boom.lua"),
            r#"
            local vb = require("voice_bridge")
            return {
              feed = function(token)
                vb.fail("transformer exploded")
                return { tokens = { token } }
              end,
            }
            "#,
        )
        .unwrap();
        let config = serde_json::json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["boom"],
        });
        let loaded = load_plugins(&config, log.clone()).unwrap();
        assert_eq!(loaded.len(), 1);
        let sink = Arc::new(FatalSink {
            fatals: Mutex::new(Vec::new()),
        });
        let queries = Arc::new(DaemonQueries::new());
        let display = Arc::new(DisplayStore::new());
        let (transformers, _formatters, consumers) =
            build_plugins(loaded, sink.clone(), &display, &queries, log.clone());
        assert!(consumers.is_empty());
        let mut pipeline = TextPipeline::new(transformers, log.clone());
        let token = voice_bridge_toolkit::tokens::Token {
            text: "a".to_string(),
            segment: 0,
            tag: Some(voice_bridge_toolkit::formatting::Tag::prose()),
            t0_sample: None,
            t1_sample: None,
        };
        let _ = pipeline.feed(token);
        assert_eq!(
            *sink.fatals.lock().unwrap(),
            vec!["transformer exploded".to_string()]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dual_role_plugin_gets_separate_vms_and_both_roles_work() {
        let dir = plugin_temp_dir("dual-role");
        let (log, logs) = plugin_logs();
        fs::write(
            dir.join("dual.lua"),
            r#"
            local vb = require("voice_bridge")
            local count = 0
            return {
              feed = function(token)
                count = count + 1
                token.text = token.text .. ":" .. count
                return { tokens = { token } }
              end,
              on_event = function(event)
                count = count + 1
                vb.log("dual-event:" .. event.event .. ":" .. count)
              end,
            }
            "#,
        )
        .unwrap();
        let config = serde_json::json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["dual"],
        });
        let loaded = load_plugins(&config, log.clone()).unwrap();
        assert_eq!(loaded.len(), 2, "dual-role plugin must load per role");
        let sink = Arc::new(FatalSink {
            fatals: Mutex::new(Vec::new()),
        });
        let queries = Arc::new(DaemonQueries::new());
        let display = Arc::new(DisplayStore::new());
        let (transformers, _formatters, consumers) =
            build_plugins(loaded, sink.clone(), &display, &queries, log.clone());
        assert_eq!(transformers.len(), 1);
        assert_eq!(consumers.len(), 1);
        let mut pipeline = TextPipeline::new(transformers, log.clone());
        let dispatcher = Dispatcher::new(consumers, sink, log.clone());

        let event = voice_bridge_toolkit::stream::Event::lifecycle(
            "ping",
            0,
            "recording",
            voice_bridge_toolkit::formatting::Tag::prose(),
            Map::new(),
            serde_json::json!({}),
        );
        dispatcher.event(event.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        while !logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line == "dual-event:ping:1")
        {
            assert!(Instant::now() < deadline, "consumer event timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
        let token = |text: &str| voice_bridge_toolkit::tokens::Token {
            text: text.to_string(),
            segment: 0,
            tag: Some(voice_bridge_toolkit::formatting::Tag::prose()),
            t0_sample: None,
            t1_sample: None,
        };
        let (tokens, _) = pipeline.feed(token("a"));
        assert_eq!(tokens[0].text, "a:1");
        dispatcher.event(event);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line == "dual-event:ping:2")
        {
            assert!(Instant::now() < deadline, "second consumer event timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
        let (tokens, _) = pipeline.feed(token("b"));
        assert_eq!(tokens[0].text, "b:2");
        assert!(dispatcher.drain(Duration::from_secs(2)));
        dispatcher.close();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_subcommand_exits_with_usage_error() {
        let err = parse_args(&["hook".to_string()]).unwrap_err();
        assert!(err.contains("unknown command"), "{err}");
        let err = parse_args(&["install-hook".to_string()]).unwrap_err();
        assert!(err.contains("unknown command"), "{err}");
        let err = parse_args(&["tag".to_string()]).unwrap_err();
        assert!(err.contains("tag"), "{err}");
        let err = parse_args(&[]).unwrap_err();
        assert!(err.contains("command"), "{err}");
        let parsed = parse_args(&["tag".to_string(), "bogus".to_string()]).unwrap();
        assert_eq!(parsed.command, Command::Tag("bogus".to_string()));
    }

    #[test]
    fn invalid_arguments_return_clear_errors() {
        let cases: [(&[&str], &str); 9] = [
            (&["--config"], "--config requires a path"),
            (&["serve", "--bogus"], "invalid arguments for serve"),
            (&["overlay", "x"], "invalid arguments for overlay"),
            (
                &["session-toggle", "x"],
                "invalid arguments for session-toggle",
            ),
            (&["status", "x"], "invalid arguments for status"),
            (&["tag"], "tag requires a name"),
            (&["tag", ""], "tag must not be empty"),
            (&["command"], "command requires a name"),
            (&["command", "x", "bad"], "key=value"),
        ];
        for (args, needle) in cases {
            let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
            let err = parse_args(&args).unwrap_err();
            assert!(err.contains(needle), "{args:?}: {err}");
        }
    }

    #[test]
    fn parse_global_config_and_simple_commands() {
        let parsed = parse_args(&[
            "--config=/tmp/a.toml".to_string(),
            "tag".to_string(),
            "thought".to_string(),
        ])
        .unwrap();
        assert_eq!(parsed.config, Some(PathBuf::from("/tmp/a.toml")));
        assert_eq!(parsed.command, Command::Tag("thought".to_string()));
        for (arg, expected) in [
            ("session-toggle", Command::SessionToggle),
            ("status", Command::Status),
        ] {
            let parsed = parse_args(&[arg.to_string()]).unwrap();
            assert_eq!(parsed.command, expected);
        }
        for legacy in ["end-paragraph", "marker"] {
            let err = parse_args(&[legacy.to_string()]).unwrap_err();
            assert!(err.contains("unknown command"), "{legacy}: {err}");
        }
        let parsed = parse_args(&["command".to_string(), "end-paragraph".to_string()]).unwrap();
        assert_eq!(
            parsed.command,
            Command::Custom {
                name: "end-paragraph".to_string(),
                args: Map::new(),
            }
        );
        let parsed = parse_args(&[
            "command".to_string(),
            "marker".to_string(),
            "a=1".to_string(),
            "b=two".to_string(),
        ])
        .unwrap();
        let mut expected_args = Map::new();
        expected_args.insert("a".to_string(), Value::String("1".to_string()));
        expected_args.insert("b".to_string(), Value::String("two".to_string()));
        assert_eq!(
            parsed.command,
            Command::Custom {
                name: "marker".to_string(),
                args: expected_args,
            }
        );
    }

    struct NullCapture;

    impl Capture for NullCapture {
        fn start(
            &mut self,
            _on_frame: Box<dyn Fn(AudioFrame) + Send>,
            _on_error: Box<dyn Fn(String) + Send>,
        ) -> io::Result<()> {
            Ok(())
        }

        fn stop(&mut self) {}
    }

    struct NullSink;

    impl CoreSink for NullSink {
        fn output(&self, _op: voice_bridge_toolkit::stream::OutputOp) {}

        fn event(&self, _event: voice_bridge_toolkit::stream::Event) {}
    }

    fn test_daemon() -> (Arc<Daemon>, Arc<DisplayStore>) {
        let log: LogFn = Arc::new(|_| {});
        let display = Arc::new(DisplayStore::new());
        let config = voice_bridge_toolkit::dictation::CoreConfig {
            socket_path: PathBuf::from("/tmp/unused-voice-bridge.sock"),
            capture_bin: "pw-record".to_string(),
            capture_target: None,
            stt_worker_bin: "stt-worker".to_string(),
            model_path: PathBuf::from("/tmp/model"),
            stt_stream_mode: voice_bridge_toolkit::dictation::SttStreamMode::CacheAware,
            stt_att_right: 6,
            stt_feed_ms: 20,
            stt_left_ms: 5600,
            stt_chunk_ms: 1040,
            stt_right_ms: 1040,
            stt_backend: "auto".to_string(),
            stt_perf_log: false,
            output_mode: voice_bridge_toolkit::dictation::OutputMode::Stream,
        };
        let pipeline = TextPipeline::new(Vec::new(), log.clone());
        let formatter: Arc<dyn Formatter> = Arc::new(FormatterChain::plain());
        let stt_log = log.clone();
        let stt = SttProcess::new(vec!["/bin/false".to_string()], stt_log);
        let factory_log = log.clone();
        let factory: Box<dyn Fn() -> SttProcess + Send> =
            Box::new(move || SttProcess::new(vec!["/bin/false".to_string()], factory_log.clone()));
        let daemon = Daemon::new(
            config,
            Arc::clone(&display),
            Box::new(NullCapture),
            stt,
            factory,
            pipeline,
            formatter,
            Arc::new(NullSink),
            log,
        );
        (daemon, display)
    }

    #[test]
    fn dispatch_request_queries_commands_and_validation_errors() {
        let (daemon, display) = test_daemon();
        display
            .publish(
                "demo",
                "mode",
                Some(&serde_json::json!({"type": "badge", "text": "idle"})),
            )
            .unwrap();

        let status = dispatch_request(&daemon, serde_json::json!({"cmd": "status"}));
        assert_eq!(status["ok"], serde_json::json!(true));
        assert_eq!(
            status["display"]["demo.mode"],
            serde_json::json!({"type": "badge", "text": "idle"})
        );
        let display_reply = dispatch_request(&daemon, serde_json::json!({"cmd": "display"}));
        assert_eq!(
            display_reply,
            serde_json::json!({
                "ok": true,
                "items": {"demo.mode": {"type": "badge", "text": "idle"}}
            })
        );
        let timeline = dispatch_request(&daemon, serde_json::json!({"cmd": "timeline"}));
        assert_eq!(timeline["ok"], serde_json::json!(true));
        assert!(timeline["events"].is_array());
        assert!(timeline["tokens"].is_array());

        assert_eq!(
            dispatch_request(&daemon, serde_json::json!({"cmd": "command"})),
            serde_json::json!({"ok": false, "error": "command requires a name"})
        );
        assert_eq!(
            dispatch_request(&daemon, serde_json::json!({"cmd": "command", "name": ""})),
            serde_json::json!({"ok": false, "error": "command name must not be empty"})
        );
        assert_eq!(
            dispatch_request(
                &daemon,
                serde_json::json!({"cmd": "command", "name": "x", "args": []})
            ),
            serde_json::json!({"ok": false, "error": "command args must be an object"})
        );
        let accepted = dispatch_request(
            &daemon,
            serde_json::json!({"cmd": "command", "name": "x", "args": null}),
        );
        assert_eq!(accepted["ok"], serde_json::json!(true));
        let timeline = daemon.timeline();
        let command_event = timeline["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|event| event["name"] == "command")
            .expect("generic command event");
        assert_eq!(command_event["data"]["name"], serde_json::json!("x"));
        assert_eq!(command_event["data"]["args"], serde_json::json!({}));

        assert_eq!(
            dispatch_request(&daemon, serde_json::json!({"cmd": "end-paragraph"})),
            serde_json::json!({"ok": false, "error": "unknown command: end-paragraph"})
        );
        assert_eq!(
            dispatch_request(&daemon, serde_json::json!({"cmd": "marker"})),
            serde_json::json!({"ok": false, "error": "unknown command: marker"})
        );
        assert_eq!(
            dispatch_request(&daemon, serde_json::json!({"cmd": "tag"})),
            serde_json::json!({"ok": false, "error": "tag requires a name"})
        );
        assert_eq!(
            dispatch_request(&daemon, serde_json::json!({"cmd": "tag", "tag": 3})),
            serde_json::json!({"ok": false, "error": "tag must be a string"})
        );
        let set_tag = dispatch_request(
            &daemon,
            serde_json::json!({"cmd": "tag", "tag": "thought"}),
        );
        assert_eq!(set_tag["ok"], serde_json::json!(true));
        let before_empty = dispatch_request(&daemon, serde_json::json!({"cmd": "status"}));
        assert_eq!(before_empty["state"], serde_json::json!("idle"));
        assert_eq!(before_empty["tag"], serde_json::json!("thought"));
        let empty_tag = dispatch_request(&daemon, serde_json::json!({"cmd": "tag", "tag": ""}));
        assert_eq!(empty_tag["ok"], serde_json::json!(false));
        assert_eq!(empty_tag["error"], serde_json::json!("tag must not be empty"));
        assert_eq!(empty_tag["state"], before_empty["state"]);
        assert_eq!(empty_tag["tag"], before_empty["tag"]);
        let empty_command_tag = dispatch_request(
            &daemon,
            serde_json::json!({"cmd": "command", "name": "tag", "args": {"name": ""}}),
        );
        assert_eq!(empty_command_tag["ok"], serde_json::json!(false));
        assert_eq!(
            empty_command_tag["error"],
            serde_json::json!("tag must not be empty")
        );
        assert_eq!(empty_command_tag["state"], before_empty["state"]);
        assert_eq!(empty_command_tag["tag"], before_empty["tag"]);
    }
}
