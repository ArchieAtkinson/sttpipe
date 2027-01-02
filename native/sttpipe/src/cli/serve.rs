use crate::cli::daemon::{dispatch_request, DaemonActions, DaemonQueries};
use crate::cli::overlay_process::{start_overlay, stop_overlay};
use serde_json::{Map, Value};
use std::fs;
#[cfg(not(target_os = "macos"))]
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use sttpipe_core::capture::Capture;
#[cfg(not(target_os = "macos"))]
use sttpipe_core::capture::{AudioFrame, PwRecordCapture};
use sttpipe_core::stt::SttProcess;
use sttpipe_toolkit::config::{
    resolve_worker_bin, state_dir, Config, Env, InputConfig, RouteConfig,
};
use sttpipe_toolkit::dictation::Daemon;
use sttpipe_toolkit::display::DisplayStore;
use sttpipe_toolkit::formatting::{Formatter, FormatterChain};
use sttpipe_toolkit::pipeline::TextPipeline;
use sttpipe_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use sttpipe_toolkit::plugin::format::LuaFormatter;
use sttpipe_toolkit::plugin::host::{
    command_argv, strip_ansi, CommandBackend, CommandProvider, ContextProviderRef, InputService,
    KvStore, LogFn, NiriProvider, NoneProvider, SessionFn, SpeechFn, StatusFn, TimelineFn,
    TimerService, WtypeBackend, ZellijBackend,
};
use sttpipe_toolkit::plugin::loader::{load_plugins, LoadedPlugin};
use sttpipe_toolkit::plugin::transform::LuaTransformer;
use sttpipe_toolkit::server::{BroadcastSink, Broadcaster, Server};
use sttpipe_toolkit::stream::{CoreSink, Event, Transformer};

type BuiltPlugins = (
    Vec<Box<dyn Transformer>>,
    Vec<Arc<dyn Formatter>>,
    Vec<LuaConsumer>,
);

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_plugins(
    loaded: Vec<LoadedPlugin>,
    actions: Arc<dyn ActionSink>,
    display: &Arc<DisplayStore>,
    kv: &Arc<KvStore>,
    timer: &Arc<TimerService>,
    queries: &Arc<DaemonQueries>,
    context_provider: &ContextProviderRef,
    input_service: &Arc<InputService>,
    log: LogFn,
) -> BuiltPlugins {
    let mut transformers: Vec<Box<dyn Transformer>> = Vec::new();
    let mut formatters: Vec<Arc<dyn Formatter>> = Vec::new();
    let mut consumers: Vec<LuaConsumer> = Vec::new();
    for plugin in loaded {
        let role_count = plugin.roles.transformer as u8
            + plugin.roles.formatter as u8
            + plugin.roles.consumer as u8;
        debug_assert!(
            role_count <= 1,
            "plugin {} was not split into separate Lua hosts",
            plugin.name
        );
        plugin.host.set_display_store(Arc::clone(display));
        plugin.host.set_kv_store(Arc::clone(kv));
        plugin.host.set_timer_service(Arc::clone(timer));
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
        let speech_queries = Arc::clone(queries);
        let speech_provider: SpeechFn = Arc::new(move || speech_queries.speech());
        plugin.host.set_speech_provider(speech_provider);
        plugin
            .host
            .set_context_provider(Arc::clone(context_provider));
        plugin.host.set_input_service(Arc::clone(input_service));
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

#[cfg(not(target_os = "macos"))]
struct BinaryCapture(PwRecordCapture);

#[cfg(not(target_os = "macos"))]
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
        libc::signal(libc::SIGINT, handle_shutdown_signal as *const () as usize);
        libc::signal(libc::SIGTERM, handle_shutdown_signal as *const () as usize);
    }
}

pub(crate) fn serve(config: &Config, env: &Env, overlay: bool, config_path: Option<&Path>) -> i32 {
    let log: LogFn = Arc::new(|message: &str| eprintln!("sttpipe: {message}"));
    let view = config.config_view(env);
    let loaded = match load_plugins(&view, log.clone()) {
        Ok(loaded) => loaded,
        Err(error) => {
            eprintln!("sttpipe: {error}");
            return 1;
        }
    };
    let actions = Arc::new(DaemonActions::new());
    let queries = Arc::new(DaemonQueries::new());
    let hub = Arc::new(Broadcaster::new());
    let display = Arc::new(DisplayStore::new());
    let kv = KvStore::new(state_dir(env).join("kv.json"), log.clone());
    let timer = TimerService::new();
    {
        let timer_actions = actions.clone();
        timer.set_emitter(Arc::new(move |session, action| {
            timer_actions.apply_for_session(session, vec![action])
        }));
    }
    let display_hub = Arc::clone(&hub);
    display.set_listener(Arc::new(move |changes| {
        for change in changes {
            display_hub.publish_display(&change.key, change.item.as_ref());
        }
    }));
    let context_provider = build_context_provider(config);
    let input_service = build_input_service(&config.wtype_bin, &config.input);
    for line in startup_diagnostics(
        &config.focus.provider,
        config.focus.query.as_ref(),
        &config.input.backend,
        &input_service.names(),
        &config.routes,
        &context_provider.snapshot(),
    ) {
        log(&line);
    }
    let (transformers, formatters, consumers) = build_plugins(
        loaded,
        actions.clone(),
        &display,
        &kv,
        &timer,
        &queries,
        &context_provider,
        &input_service,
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
    #[cfg(target_os = "macos")]
    let capture: Box<dyn Capture> = Box::new(sttpipe_core::capture::MacCapture::new(80));
    #[cfg(not(target_os = "macos"))]
    let capture: Box<dyn Capture> = Box::new(BinaryCapture(PwRecordCapture::new(
        config.capture_bin.clone(),
        config.capture_target.clone(),
        80,
    )));
    let core_config = config.core_config();
    let daemon = Daemon::new(
        core_config,
        Arc::clone(&display),
        capture,
        stt,
        Box::new(make_stt),
        pipeline,
        formatter,
        sink,
        log.clone(),
    );
    daemon.set_broadcaster(hub.clone());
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
            eprintln!("sttpipe: {error}");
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

/// Builds the configured context provider. `niri` is wired in a later task and
/// falls back to `none` for now; `command` uses the configured query argv.
fn build_context_provider(config: &Config) -> ContextProviderRef {
    match config.focus.provider.as_str() {
        "niri" => {
            let program = config
                .focus
                .query
                .as_ref()
                .and_then(|query| query.first())
                .cloned()
                .unwrap_or_else(|| "niri".to_string());
            Arc::new(NiriProvider::new(program))
        }
        "command" => Arc::new(CommandProvider::new(
            config.focus.query.clone().unwrap_or_default(),
        )),
        _ => Arc::new(NoneProvider),
    }
}

/// Builds the input service and registers the built-in `wtype` backend.
pub(crate) fn build_input_service(wtype_bin: &str, input: &InputConfig) -> Arc<InputService> {
    let service = InputService::new(input.backend.clone());
    let wtype_argv = command_argv(wtype_bin).unwrap_or_else(|_| vec![wtype_bin.to_string()]);
    service.register(Arc::new(WtypeBackend::new(wtype_argv)));
    // Register every built-in backend regardless of the default: a route may
    // select `zellij` or `command` while the default backend stays `wtype`.
    service.register(Arc::new(CommandBackend::new(
        input.text.clone().unwrap_or_default(),
        input.key.clone().unwrap_or_default(),
    )));
    service.register(Arc::new(ZellijBackend::new("zellij".to_string(), None)));
    Arc::new(service)
}

/// Startup diagnostics: the resolved focus/input/route configuration plus a
/// one-shot probe of focus and Zellij detection, so a misconfiguration is
/// visible in the daemon log instead of only surfacing on the first op.
pub(crate) fn startup_diagnostics(
    focus_provider: &str,
    focus_query: Option<&Vec<String>>,
    input_backend: &str,
    input_names: &[String],
    routes: &[RouteConfig],
    context: &serde_json::Value,
) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!("config: focus provider = {focus_provider}"));
    if let Some(query) = focus_query {
        lines.push(format!("config: focus query = {query:?}"));
    }
    lines.push(format!(
        "config: input default backend = {input_backend} (registered: {})",
        input_names.join(", ")
    ));
    lines.push(format!("config: {} route(s)", routes.len()));
    for (index, route) in routes.iter().enumerate() {
        lines.push(format!(
            "config: route[{index}] when={:?} backend={} session={:?} pane={:?} match={:?}",
            route.when, route.backend, route.session, route.pane, route.match_
        ));
    }

    lines.push(format!("detect: context = {context}"));
    let has_app = context
        .get("app_id")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|app| !app.is_empty());
    if focus_provider != "none" && !has_app {
        lines.push(format!(
            "warn: focus provider {focus_provider:?} returned no focused window (compositor not running, or its query command is not on PATH?)"
        ));
    }

    let uses_zellij =
        input_backend == "zellij" || routes.iter().any(|route| route.backend == "zellij");
    if uses_zellij {
        match probe_output(&["zellij".to_string(), "list-sessions".to_string()]) {
            Some(out) => {
                let sessions: Vec<String> = out
                    .lines()
                    .map(strip_ansi)
                    .filter(|line| !line.contains("EXITED"))
                    .filter_map(|line| line.split_whitespace().next().map(str::to_string))
                    .filter(|name| !name.is_empty())
                    .collect();
                lines.push(format!("detect: zellij sessions live = {sessions:?}"));
                let pinned = routes
                    .iter()
                    .find_map(|route| route.session.clone())
                    .filter(|session| session != "auto");
                let from_title = context
                    .get("title")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|title| title.split(" | ").next())
                    .map(str::trim)
                    .filter(|leading| sessions.iter().any(|session| session == leading))
                    .map(str::to_string);
                let single = if sessions.len() == 1 {
                    Some(sessions[0].clone())
                } else {
                    None
                };
                let (chosen, basis) = if let Some(session) = pinned {
                    (Some(session), "pinned")
                } else if let Some(session) = from_title {
                    (Some(session), "window title")
                } else if let Some(session) = single {
                    (Some(session), "single live session")
                } else if let Some(session) = diagnostic_scan_sessions(&sessions, routes, context) {
                    (Some(session), "focused pane match")
                } else {
                    (None, "")
                };
                match chosen {
                    Some(session) => {
                        lines.push(format!("detect: zellij session = {session} ({basis})"));
                        probe_zellij_panes(&session, routes, window_pane_part(context), &mut lines);
                    }
                    None if sessions.is_empty() => {
                        lines.push("warn: no zellij session is running".to_string());
                    }
                    None => lines.push(
                        "warn: several zellij sessions; pin `session` on the route".to_string(),
                    ),
                }
            }
            None => {
                lines.push("warn: `zellij list-sessions` failed (is zellij installed?)".to_string())
            }
        }
    }

    lines
}

fn diagnostic_scan_sessions(
    sessions: &[String],
    routes: &[RouteConfig],
    context: &serde_json::Value,
) -> Option<String> {
    let alternatives: Vec<&str> = routes
        .iter()
        .filter_map(|route| route.match_.as_deref())
        .flat_map(|matcher| matcher.split('|'))
        .filter(|part| !part.is_empty())
        .collect();
    if alternatives.is_empty() {
        return None;
    }
    let window_title = context.get("title").and_then(serde_json::Value::as_str);
    let pane_part = window_pane_part(context);
    let mut matched: Vec<(String, String)> = Vec::new();
    for session in sessions {
        let Some(pane) = focused_pane_of(session, pane_part) else {
            continue;
        };
        let title = pane
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let command = pane
            .get("pane_command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if alternatives
            .iter()
            .any(|alternative| title.contains(alternative) || command.contains(alternative))
        {
            matched.push((session.clone(), title.to_string()));
        }
    }
    if matched.len() == 1 {
        return Some(matched.remove(0).0);
    }
    if matched.len() > 1 {
        if let Some(window_title) = window_title {
            let pane_part = window_title
                .split_once(" | ")
                .map(|(_, rest)| rest)
                .unwrap_or(window_title)
                .trim();
            let refined: Vec<&(String, String)> = matched
                .iter()
                .filter(|(_, title)| {
                    let title = title.trim();
                    !title.is_empty()
                        && (title == pane_part
                            || pane_part.contains(title)
                            || title.contains(pane_part))
                })
                .collect();
            if refined.len() == 1 {
                return Some(refined[0].0.clone());
            }
        }
    }
    None
}

fn probe_zellij_panes(
    session: &str,
    routes: &[RouteConfig],
    pane_part: Option<&str>,
    lines: &mut Vec<String>,
) {
    let Some(pane) = focused_pane_of(session, pane_part) else {
        lines.push("warn: no focused zellij pane".to_string());
        return;
    };
    let title = pane
        .get("title")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let command = pane
        .get("pane_command")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let id = pane
        .get("id")
        .and_then(serde_json::Value::as_u64)
        .map(|id| format!("terminal_{id}"))
        .unwrap_or_default();
    lines.push(format!(
        "detect: focused zellij pane = {id} title={title:?} command={command:?}"
    ));
    for (index, route) in routes.iter().enumerate() {
        if let Some(matcher) = &route.match_ {
            let matched = matcher
                .split('|')
                .filter(|part| !part.is_empty())
                .any(|alternative| title.contains(alternative) || command.contains(alternative));
            lines.push(format!(
                "detect: route[{index}] match {matcher:?} -> {}",
                if matched { "ok" } else { "no match" }
            ));
        }
    }
}

/// The client's focused pane of a session. Prefers the compositor's window
/// title (`"<session> | <pane title>"`) — Zellij's per-pane `is_focused` is
/// `true` for the focused pane of every tab and layer, so it cannot name the
/// client's pane. Then `list-clients`, then the first focused, selectable,
/// non-plugin pane.
fn focused_pane_of(session: &str, pane_part: Option<&str>) -> Option<serde_json::Value> {
    let argv = vec![
        "zellij".to_string(),
        "--session".to_string(),
        session.to_string(),
        "action".to_string(),
        "list-panes".to_string(),
        "--json".to_string(),
        "--all".to_string(),
    ];
    let panes: serde_json::Value = serde_json::from_str(&probe_output(&argv)?).ok()?;
    let panes = panes.as_array()?;
    let candidates = || {
        panes.iter().filter(|pane| {
            pane.get("is_plugin").and_then(serde_json::Value::as_bool) == Some(false)
        })
    };
    if let Some(pane_part) = pane_part {
        if let Some(pane) = candidates().find(|pane| {
            let title = pane
                .get("title")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim();
            !title.is_empty()
                && (title == pane_part || pane_part.contains(title) || title.contains(pane_part))
        }) {
            return Some(pane.clone());
        }
    }
    if let Some(id) = probe_client_pane_id(session) {
        if let Some(pane) =
            candidates().find(|pane| pane.get("id").and_then(serde_json::Value::as_u64) == Some(id))
        {
            return Some(pane.clone());
        }
    }
    candidates()
        .find(|pane| {
            pane.get("is_focused").and_then(serde_json::Value::as_bool) == Some(true)
                && pane
                    .get("is_selectable")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
        })
        .cloned()
}

/// The pane title the compositor reports, from a Zellij window title of the
/// form `"<session> | <pane title>"`. `None` when the title is empty.
fn window_pane_part(context: &serde_json::Value) -> Option<&str> {
    let title = context.get("title").and_then(serde_json::Value::as_str)?;
    let part = title
        .split_once(" | ")
        .map(|(_, rest)| rest)
        .unwrap_or(title)
        .trim();
    (!part.is_empty()).then_some(part)
}

fn probe_client_pane_id(session: &str) -> Option<u64> {
    let argv = vec![
        "zellij".to_string(),
        "--session".to_string(),
        session.to_string(),
        "action".to_string(),
        "list-clients".to_string(),
    ];
    let out = probe_output(&argv)?;
    for line in out.lines() {
        // "CLIENT_ID ZELLIJ_PANE_ID RUNNING_COMMAND"
        let Some(field) = line.split_whitespace().nth(1) else {
            continue;
        };
        if let Some(id) = strip_ansi(field)
            .strip_prefix("terminal_")
            .and_then(|id| id.parse::<u64>().ok())
        {
            return Some(id);
        }
    }
    None
}

fn probe_output(argv: &[String]) -> Option<String> {
    let (program, args) = argv.split_first()?;
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}
