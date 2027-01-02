use super::*;
use crate::host::{
    CommandBackend, CommandProvider, InputService, LogFn, LuaHost, NiriProvider, NoneProvider,
    WtypeBackend, ZellijBackend, ROLE_TRANSFORMER,
};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;
use sttpipe_dictation::display::DisplayStore;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("sttpipe-host-{}-{}-{}", std::process::id(), tag, n));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn config_for(dir: &Path) -> JsonValue {
    json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": [],
    })
}

fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let captured = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        captured.lock().unwrap().push(line.to_string());
    });
    (log, logs)
}

#[test]
fn speech_service_reads_the_provider() {
    let dir = temp_dir("speech");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    host.set_speech_provider(Arc::new(
        || json!({"speaking": true, "recording": true, "last_activity_sample": 42, "level": 0.5}),
    ));
    let (speaking, last, level) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                return vb.speech.speaking(), vb.speech.last_activity_sample(), vb.speech.level()
                "#,
        )
        .eval::<(bool, i64, f64)>()
        .unwrap();
    assert!(speaking);
    assert_eq!(last, 42);
    assert_eq!(level, 0.5);
}

#[test]
fn typing_service_is_exposed() {
    let dir = temp_dir("typing");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    let (text_kind, key_kind, ok_kind) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local result = vb.typing.text("hi")
                return type(vb.typing.text), type(vb.typing.key), type(result.ok)
                "#,
        )
        .eval::<(String, String, String)>()
        .unwrap();
    assert_eq!(text_kind, "function");
    assert_eq!(key_kind, "function");
    // Best-effort: returns `{ ok = <boolean>, error = <string|nil> }`.
    assert_eq!(ok_kind, "boolean");
}

#[test]
fn clipboard_and_notify_services_are_exposed() {
    let dir = temp_dir("services");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    let (clipboard_get, notify, set_kind) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local ok = vb.clipboard.set("hello")
                return type(vb.clipboard.get), type(vb.notify), type(ok)
                "#,
        )
        .eval::<(String, String, String)>()
        .unwrap();
    assert_eq!(clipboard_get, "function");
    assert_eq!(notify, "function");
    // `set` is best-effort: it returns a boolean even when the helper is absent.
    assert_eq!(set_kind, "boolean");
}

#[test]
fn json_decode_distinguishes_arrays_and_objects() {
    let dir = temp_dir("json-types");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    let types: (String, String, usize, String) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local function kind(v) return getmetatable(v).__vb_json_type end
                local empty = vb.json.decode("[]")
                local obj = vb.json.decode("{}")
                local mixed = vb.json.decode('[{"op":"command","args":{}}]')
                return kind(empty), kind(obj), #empty, kind(mixed[1].args)
                "#,
        )
        .eval()
        .unwrap();
    assert_eq!(types, ("array".into(), "object".into(), 0, "object".into()));
}

#[test]
fn host_module_exposes_config_paths_json_log_time_and_fail() {
    let dir = temp_dir("module");
    let (log, logs) = capture_logs();
    let mut config = config_for(&dir);
    config["wtype_bin"] = json!("wtype-test");
    config["nested"] = json!({"a": 1});
    let host = LuaHost::new(config, log).unwrap();

    let result: (String, String, String, String) = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                local ok = pcall(function() vb.config.wtype_bin = "hacked" end)
                vb.log("hello lua")
                return vb.config.wtype_bin, vb.paths.state_dir, tostring(ok), vb.json.encode({ x = 1 })
                "#,
            )
            .eval()
            .unwrap();
    assert_eq!(result.0, "wtype-test");
    assert_eq!(result.1, dir.to_string_lossy());
    assert_eq!(result.2, "false");
    assert_eq!(result.3, r#"{"x":1}"#);
    assert_eq!(*logs.lock().unwrap(), vec!["hello lua".to_string()]);

    let decoded: String = host
        .lua()
        .load(r#"return require("sttpipe").json.decode('{"x":"y"}').x"#)
        .eval()
        .unwrap();
    assert_eq!(decoded, "y");

    let future: f64 = host
        .lua()
        .load(r#"return require("sttpipe").time()"#)
        .eval()
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    assert!((now - future).abs() < 5.0);

    host.lua()
        .load(r#"require("sttpipe").fail("fatal from lua")"#)
        .exec()
        .unwrap();
    assert!(host.is_fatal());
    assert_eq!(host.fatal_message().as_deref(), Some("fatal from lua"));
}

#[test]
fn sleep_huge_raises_lua_error_instead_of_panicking() {
    let dir = temp_dir("sleep-huge");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    let (ok, err): (bool, String) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local ok, err = pcall(function() vb.sleep(1e300) end)
                return ok, tostring(err)
                "#,
        )
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(err.contains("out of range"), "{err}");
}

#[test]
fn config_json_null_values_are_lua_nil() {
    let dir = temp_dir("config-null");
    let (log, _) = capture_logs();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": [],
        "capture_target": null,
        "overlay_items": null,
        "nested": { "missing": null },
    });
    let host = LuaHost::new(config, log).unwrap();
    let result: (bool, bool, bool, bool) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                return vb.config.capture_target == nil,
                  vb.config.overlay_items == nil,
                  vb.config.nested.missing == nil,
                  not vb.config.capture_target
                "#,
        )
        .eval()
        .unwrap();
    assert_eq!(result, (true, true, true, true));
}

#[test]
fn host_module_exposes_version_features_and_role() {
    let dir = temp_dir("api-surface");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    host.set_role(ROLE_TRANSFORMER);
    let (version, status, timeline, send, display, role): (u32, bool, bool, bool, bool, String) =
        host.lua()
            .load(
                r#"
                    local vb = require("sttpipe")
                    return vb.api_version, vb.features.status, vb.features.timeline,
                      vb.features.send, vb.features.display, vb.role
                    "#,
            )
            .eval()
            .unwrap();
    assert_eq!(version, 2);
    assert_eq!(version, API_VERSION);
    assert!(status && timeline && send && display);
    assert_eq!(role, "transformer");
}

#[test]
fn host_module_exposes_keybinds_feature() {
    let dir = temp_dir("keybinds-feature");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    let keybinds: bool = host
        .lua()
        .load(r#"return require("sttpipe").features.keybinds == true"#)
        .eval()
        .unwrap();
    assert!(keybinds);
}

#[test]
fn host_display_publish_validates_and_namespaces_items() {
    let dir = temp_dir("display");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    let store = Arc::new(DisplayStore::new());
    host.set_plugin_name("demo");
    host.set_display_store(Arc::clone(&store));
    let (ok, bad_type, bad_name, bad_value): (bool, bool, bool, bool) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local ok = vb.display("status", { type = "badge", text = "active" })
                vb.display("level", { type = "meter", value = 0.25 })
                local bad_type = pcall(vb.display, "x", { type = "bogus" })
                local bad_name = pcall(vb.display, "bad.name", { type = "text", text = "x" })
                local bad_value = pcall(vb.display, "x", { type = "meter", value = 2 })
                return ok, bad_type, bad_name, bad_value
                "#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    assert!(!bad_type && !bad_name && !bad_value);
    assert_eq!(
        JsonValue::Object(store.payload()),
        json!({
            "demo.status": {"type": "badge", "text": "active"},
            "demo.level": {"type": "meter", "value": 0.25},
        })
    );
    host.lua()
        .load(r#"require("sttpipe").display("status", nil)"#)
        .exec()
        .unwrap();
    assert_eq!(
        JsonValue::Object(store.payload()),
        json!({"demo.level": {"type": "meter", "value": 0.25}})
    );
}

#[test]
fn host_display_requires_plugin_name_and_store() {
    let dir = temp_dir("display-missing");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    let (ok, error): (bool, String) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local ok, err = pcall(vb.display, "x", { type = "text", text = "a" })
                return ok, tostring(err)
                "#,
        )
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(error.contains("plugin name is not configured"), "{error}");
    host.set_plugin_name("demo");
    let (ok, error): (bool, String) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local ok, err = pcall(vb.display, "x", { type = "text", text = "a" })
                return ok, tostring(err)
                "#,
        )
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(error.contains("display is not available"), "{error}");
}

#[test]
fn host_status_and_timeline_read_providers() {
    let dir = temp_dir("providers");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    host.set_status_provider(Arc::new(
        || json!({"state": "recording", "tag": "thought", "input_level": 0.5}),
    ));
    host.set_timeline_provider(Arc::new(
        || json!({"events": [{"name": "tag"}], "tokens": []}),
    ));
    let (state, tag, event): (String, String, String) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                local status = vb.status()
                local timeline = vb.timeline()
                return status.state, status.tag, timeline.events[1].name
                "#,
        )
        .eval()
        .unwrap();
    assert_eq!(state, "recording");
    assert_eq!(tag, "thought");
    assert_eq!(event, "tag");
}

#[test]
fn context_snapshot_default_is_generic() {
    let dir = temp_dir("context-none");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    host.set_context_provider(Arc::new(NoneProvider));
    let (kind, provider) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                return vb.context.snapshot().kind, vb.context.provider()
                "#,
        )
        .eval::<(String, String)>()
        .unwrap();
    assert_eq!(kind, "generic");
    assert_eq!(provider, "none");
}

#[test]
fn command_provider_parses_query_json() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("context-command");
    let script = dir.join("focus.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '{\"app_id\":\"foot\",\"title\":\"hx main.rs\",\"pid\":42}'\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    host.set_context_provider(Arc::new(CommandProvider::new(vec![script
        .to_string_lossy()
        .into_owned()])));
    let (app_id, title, kind) = host
        .lua()
        .load(
            r#"
                local c = require("sttpipe").context.snapshot()
                return c.app_id, c.title, c.kind
                "#,
        )
        .eval::<(String, String, String)>()
        .unwrap();
    assert_eq!(app_id, "foot");
    assert_eq!(title, "hx main.rs");
    assert_eq!(kind, "app");
}

#[test]
fn niri_provider_parses_focused_window() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("niri-focus");
    let script = dir.join("niri.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\nprintf '{\"id\":7,\"app_id\":\"foot\",\"title\":\"hx main.rs\",\"pid\":9}'\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    host.set_context_provider(Arc::new(NiriProvider::new(
        script.to_string_lossy().into_owned(),
    )));
    let (app_id, title, kind) = host
        .lua()
        .load(
            r#"
                local c = require("sttpipe").context.snapshot()
                return c.app_id, c.title, c.kind
                "#,
        )
        .eval::<(String, String, String)>()
        .unwrap();
    assert_eq!(app_id, "foot");
    assert_eq!(title, "hx main.rs");
    assert_eq!(kind, "app");
}

#[test]
fn niri_absent_degrades_to_generic() {
    let dir = temp_dir("niri-absent");
    let (log, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), log).unwrap();
    host.set_context_provider(Arc::new(NiriProvider::new(
        "/definitely/not-a-binary".to_string(),
    )));
    let kind: String = host
        .lua()
        .load(r#"return require("sttpipe").context.snapshot().kind"#)
        .eval()
        .unwrap();
    assert_eq!(kind, "generic");
}

fn input_service_with_wtype(script: &std::path::Path) -> Arc<InputService> {
    let service = InputService::new("wtype");
    service.register(Arc::new(WtypeBackend::new(vec![script
        .to_string_lossy()
        .into_owned()])));
    Arc::new(service)
}

#[test]
fn input_service_wtype_records_argv() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("input-wtype");
    let script = dir.join("wtype.sh");
    let log = dir.join("wtype.log");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\n", log.display()),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(input_service_with_wtype(&script));
    let ok: bool = host
        .lua()
        .load(r#"return require("sttpipe").input.text(nil, "hi").ok"#)
        .eval()
        .unwrap();
    assert!(ok);
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(recorded.trim(), "-- hi");
}

#[test]
fn input_wtype_missing_reports_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("input-wtype-fail");
    let script = dir.join("wtype.sh");
    std::fs::write(&script, "#!/bin/sh\nexit 1\n").unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(input_service_with_wtype(&script));
    let (ok, err): (bool, Option<String>) = host
        .lua()
        .load(r#"local r = require("sttpipe").input.text(nil, "x") return r.ok, r.error"#)
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(err.is_some_and(|e| !e.is_empty()));
}

#[test]
fn command_backend_appends_args() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("input-command");
    let script = dir.join("send.sh");
    let log = dir.join("send.log");
    std::fs::write(
        &script,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> {}\n", log.display()),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    let service = InputService::new("command");
    let program = script.to_string_lossy().into_owned();
    service.register(Arc::new(CommandBackend::new(
        vec![program.clone(), "--".to_string()],
        vec![program.clone(), "key".to_string()],
    )));
    host.set_input_service(Arc::new(service));
    let ok: bool = host
        .lua()
        .load(r#"return require("sttpipe").input.text(nil, "x").ok"#)
        .eval()
        .unwrap();
    assert!(ok);
    assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "-- x");
}

fn fake_zellij(dir: &Path, sessions: &str, panes: &str) -> (String, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("zellij.sh");
    let log = dir.join("zellij.log");
    let panes_file = dir.join("panes.json");
    std::fs::write(&panes_file, panes).unwrap();
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *list-sessions*) printf '%s\\n' {sessions} ;;\n  *list-panes*) cat {} ;;\n  *list-clients*) ;; \n  *) printf '%s\\n' \"$*\" >> {} ;;\nesac\n",
            panes_file.display(),
            log.display()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    (script.to_string_lossy().into_owned(), log)
}

fn zellij_service(program: &str) -> Arc<InputService> {
    let service = InputService::new("wtype");
    service.register(Arc::new(ZellijBackend::new(program.to_string(), None)));
    Arc::new(service)
}

const ONE_PANE: &str =
    "[{\"id\":2,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"hx\"}]";

#[test]
fn zellij_text_uses_paste_to_focused_pane() {
    let dir = temp_dir("zellij-paste");
    let (program, log) = fake_zellij(&dir, "dev", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let ok: bool = host
        .lua()
        .load(r#"return require("sttpipe").input.text({ backend = "zellij" }, "hello").ok"#)
        .eval()
        .unwrap();
    assert!(ok);
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().trim(),
        "--session dev action paste --pane-id terminal_2 -- hello"
    );
}

#[test]
fn zellij_single_session_is_auto_selected() {
    let dir = temp_dir("zellij-solo");
    let (program, log) = fake_zellij(&dir, "solo", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let _: bool = host
        .lua()
        .load(r#"return require("sttpipe").input.text({ backend = "zellij" }, "hi").ok"#)
        .eval()
        .unwrap();
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("--session solo"));
}

#[test]
fn zellij_multiline_text_is_one_paste() {
    let dir = temp_dir("zellij-multiline");
    let (program, log) = fake_zellij(&dir, "dev", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let _: bool = host
        .lua()
        .load(r#"return require("sttpipe").input.text({ backend = "zellij" }, "a\nb").ok"#)
        .eval()
        .unwrap();
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert_eq!(recorded.matches("action paste").count(), 1);
    assert!(recorded.contains("a\nb"));
    assert!(!recorded.contains("send-keys"));
}

#[test]
fn zellij_paste_marker_is_neutralized() {
    let dir = temp_dir("zellij-marker");
    let (program, log) = fake_zellij(&dir, "dev", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let _: bool = host
        .lua()
        .load(r#"return require("sttpipe").input.text({ backend = "zellij" }, "x\27[201~y").ok"#)
        .eval()
        .unwrap();
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert!(
        !recorded.contains('\u{1b}'),
        "control bytes leaked: {recorded:?}"
    );
    assert!(recorded.contains("-- xy"), "recorded: {recorded:?}");
}

#[test]
fn zellij_requires_session_when_ambiguous() {
    let dir = temp_dir("zellij-ambiguous");
    let (program, log) = fake_zellij(&dir, "\"dev\" \"other\"", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let (ok, err): (bool, Option<String>) = host
        .lua()
        .load(
            r#"local r = require("sttpipe").input.text({ backend = "zellij" }, "x") return r.ok, r.error"#,
        )
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(err.is_some_and(|e| e.contains("session")));
    assert!(std::fs::read_to_string(&log).unwrap_or_default().is_empty());
}

#[test]
fn lua_context_provider_registers_and_snapshots() {
    let dir = temp_dir("register-context");
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    let kind: String = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                vb.context.register("custom", { snapshot = function() return { kind = "x" } end })
                return vb.context.snapshot().kind
                "#,
        )
        .eval()
        .unwrap();
    assert_eq!(kind, "x");
}

#[test]
fn lua_input_backend_registers_and_sends() {
    let dir = temp_dir("register-input");
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    let recorded: String = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                recorded = {}
                local ok = vb.input.register("recorder", {
                    text = function(target, text) recorded[#recorded + 1] = text end,
                    key = function(target, name, mods) recorded[#recorded + 1] = name end,
                })
                local r = vb.input.text({ backend = "recorder" }, "hello")
                return tostring(ok) .. ":" .. table.concat(recorded, ",") .. ":" .. tostring(r.ok)
                "#,
        )
        .eval()
        .unwrap();
    assert_eq!(recorded, "true:hello:true");
}

#[test]
fn target_defaults_to_generic_wtype() {
    let dir = temp_dir("target-default");
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    let (backend, kind) = host
        .lua()
        .load(r#"local t = require("sttpipe").target() return t.backend, t.kind"#)
        .eval::<(String, String)>()
        .unwrap();
    assert_eq!(backend, "wtype");
    assert_eq!(kind, "generic");
}

#[test]
fn target_uses_routes_and_context() {
    let dir = temp_dir("target-route");
    let mut config = config_for(&dir);
    config["input"] = json!({ "backend": "wtype" });
    config["routes"] =
        json!([{ "when": { "title": "hx" }, "backend": "zellij", "session": "dev" }]);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config, logfn).unwrap();
    let (backend, kind, session) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                vb.context.register("t", { snapshot = function() return { title = "hx main.rs" } end })
                local t = vb.target()
                return t.backend, t.kind, tostring(t.session)
                "#,
        )
        .eval::<(String, String, String)>()
        .unwrap();
    assert_eq!(backend, "zellij");
    assert_eq!(kind, "target");
    assert_eq!(session, "dev");
}

#[test]
fn zellij_match_requires_the_focused_pane_to_match() {
    let dir = temp_dir("zellij-match-fail");
    let panes = "[{\"id\":2,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"bash\",\"pane_command\":\"bash\"}]";
    let (program, _log) = fake_zellij(&dir, "dev", panes);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let (ok, err): (bool, Option<String>) = host
        .lua()
        .load(
            r#"local r = require("sttpipe").input.text({ backend = "zellij", match = "hx|helix" }, "x") return r.ok, r.error"#,
        )
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(
        err.as_deref().is_some_and(|e| e.contains("does not match")),
        "err: {err:?}"
    );
}

#[test]
fn zellij_match_accepts_a_helix_pane() {
    let dir = temp_dir("zellij-match-ok");
    let (program, log) = fake_zellij(&dir, "dev", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let ok: bool = host
        .lua()
        .load(
            r#"return require("sttpipe").input.text({ backend = "zellij", match = "hx|helix" }, "x").ok"#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("action paste"));
}

#[test]
fn target_falls_back_to_wtype_when_the_route_pane_does_not_match() {
    let dir = temp_dir("target-pane-fallback");
    let panes = "[{\"id\":2,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"bash\",\"pane_command\":\"bash\"}]";
    let (program, _log) = fake_zellij(&dir, "dev", panes);
    let mut config = config_for(&dir);
    config["input"] = json!({ "backend": "wtype" });
    config["routes"] = json!([{
        "when": { "app_id": "dev.zellij.Zellij" },
        "backend": "zellij",
        "match": "hx|helix"
    }]);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config, logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let backend: String = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                vb.context.register("t", { snapshot = function()
                    return { app_id = "dev.zellij.Zellij", title = "dev | bash" }
                end })
                return vb.target().backend
                "#,
        )
        .eval()
        .unwrap();
    assert_eq!(backend, "wtype");
}

#[test]
fn target_uses_zellij_when_the_route_pane_matches() {
    let dir = temp_dir("target-pane-match");
    let (program, _log) = fake_zellij(&dir, "dev", ONE_PANE);
    let mut config = config_for(&dir);
    config["input"] = json!({ "backend": "wtype" });
    config["routes"] = json!([{
        "when": { "app_id": "dev.zellij.Zellij" },
        "backend": "zellij",
        "match": "hx|helix"
    }]);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config, logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let backend: String = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                vb.context.register("t", { snapshot = function()
                    return { app_id = "dev.zellij.Zellij", title = "dev | hx" }
                end })
                return vb.target().backend
                "#,
        )
        .eval()
        .unwrap();
    assert_eq!(backend, "zellij");
}

#[test]
fn zellij_auto_resolves_session_from_window_title() {
    let dir = temp_dir("zellij-auto-title");
    let (program, log) = fake_zellij(&dir, "\"dev\" \"other\"", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let ok: bool = host
        .lua()
        .load(
            r#"return require("sttpipe").input.text({ backend = "zellij", context = { title = "dev | hx main.rs" } }, "hi").ok"#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert!(recorded.contains("--session dev"), "recorded: {recorded:?}");
}

#[test]
fn zellij_auto_errors_when_title_has_no_session() {
    let dir = temp_dir("zellij-auto-nomatch");
    let (program, log) = fake_zellij(&dir, "\"dev\" \"other\"", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let (ok, err): (bool, Option<String>) = host
        .lua()
        .load(
            r#"local r = require("sttpipe").input.text({ backend = "zellij", context = { title = "unrelated title" } }, "hi") return r.ok, r.error"#,
        )
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(
        err.as_deref().is_some_and(|e| e.contains("session")),
        "err: {err:?}"
    );
    assert!(std::fs::read_to_string(&log).unwrap_or_default().is_empty());
}

#[test]
fn zellij_scan_finds_unique_matching_session() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("zellij-scan");
    let script = dir.join("zellij.sh");
    let log = dir.join("zellij.log");
    let body = format!(
        r#"#!/bin/sh
log='{log}'
case "$*" in
  *list-sessions*) printf '%s\n' dev other ;;
  *list-panes*)
    case "$*" in
      *"--session dev "*) printf '%s' '[{{"id":1,"is_plugin":false,"is_focused":true,"is_selectable":true,"title":"bash","pane_command":"bash"}}]' ;;
      *) printf '%s' '[{{"id":2,"is_plugin":false,"is_focused":true,"is_selectable":true,"title":"hx","pane_command":"hx"}}]' ;;
    esac ;;
  *) printf '%s\n' "$*" >> "$log" ;;
esac
"#,
        log = log.display()
    );
    std::fs::write(&script, body).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&script.to_string_lossy()));
    let ok: bool = host
        .lua()
        .load(
            r#"return require("sttpipe").input.text({ backend = "zellij", match = "hx|helix", context = { title = "unrelated" } }, "hi").ok"#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert!(
        recorded.contains("--session other action paste"),
        "recorded: {recorded:?}"
    );
}

#[test]
fn target_then_input_chain_resolves_zellij_session() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("chain-zellij");
    let script = dir.join("zellij.sh");
    let log = dir.join("zellij.log");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *list-sessions*) printf '%s\\n' empty system lore-dump ;;\n  *list-panes*) printf '%s' '[{{\"id\":2,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"hx\",\"pane_command\":\"hx\"}}]' ;;\n  *) printf '%s\\n' \"$*\" >> {} ;;\nesac\n",
            log.display()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let mut config = config_for(&dir);
    config["input"] = json!({ "backend": "wtype" });
    config["routes"] = json!([{ "when": { "app_id": "dev.zellij.Zellij" }, "backend": "zellij", "match": "hx|helix" }]);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config, logfn).unwrap();
    host.set_input_service(zellij_service(&script.to_string_lossy()));
    let (has_context, ok, err) = host
        .lua()
        .load(
            r#"
                local vb = require("sttpipe")
                vb.context.register("t", { snapshot = function()
                    return { app_id = "dev.zellij.Zellij", title = "empty | x", kind = "app" }
                end })
                local t = vb.target()
                local ctx = t.context and t.context.title or "NO-CONTEXT"
                local r = vb.input.text(t, "hi")
                return ctx, r.ok, tostring(r.error)
                "#,
        )
        .eval::<(String, bool, String)>()
        .unwrap();
    assert_eq!(has_context, "empty | x");
    assert!(ok, "err: {err}");
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("--session empty"));
}

#[test]
fn niri_snapshot_reflects_latest_query() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("niri-fresh");
    let script = dir.join("niri.sh");
    let count = dir.join("niri.count");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *focused-window*)\n    n=0\n    if [ -f {count} ]; then n=$(cat {count}); fi\n    n=$((n + 1))\n    printf '%s' \"$n\" > {count}\n    printf '{{\"app_id\":\"foot\",\"title\":\"t%s\"}}' \"$n\" ;;\n  *) sleep 5 ;;\nesac\n",
            count = count.display()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let provider = NiriProvider::new(script.to_string_lossy().into_owned());
    let first = provider.snapshot();
    let second = provider.snapshot();
    assert_ne!(
        first.get("title"),
        second.get("title"),
        "snapshot must query fresh: {first} vs {second}"
    );
}

#[test]
fn zellij_session_cache_follows_focus() {
    let dir = temp_dir("zellij-cache-focus");
    let (program, log) = fake_zellij(&dir, "dev other", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    for (title, text) in [("dev | x", "a"), ("other | y", "b")] {
        let script = format!(
            r#"return require("sttpipe").input.text({{ backend = "zellij", context = {{ title = "{title}" }} }}, "{text}").ok"#
        );
        let ok: bool = host.lua().load(script).eval().unwrap();
        assert!(ok);
    }
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert!(
        recorded.contains("--session dev action paste --pane-id terminal_2 -- a"),
        "{recorded}"
    );
    assert!(
        recorded.contains("--session other action paste --pane-id terminal_2 -- b"),
        "{recorded}"
    );
}

#[test]
fn zellij_title_token_does_not_pick_the_wrong_session() {
    let dir = temp_dir("zellij-token");
    let (program, log) = fake_zellij(&dir, "dev other", ONE_PANE);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let (ok, err): (bool, Option<String>) = host
        .lua()
        .load(
            r#"local r = require("sttpipe").input.text({ backend = "zellij", context = { title = "notes | about dev" } }, "x") return r.ok, r.error"#,
        )
        .eval()
        .unwrap();
    assert!(!ok);
    assert!(
        err.as_deref().is_some_and(|e| e.contains("session")),
        "{err:?}"
    );
    assert!(
        std::fs::read_to_string(&log).unwrap_or_default().is_empty(),
        "must not paste into a guessed session"
    );
}

#[test]
fn zellij_live_sessions_ignore_ansi_colour() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("zellij-ansi");
    let script = dir.join("zellij.sh");
    let log = dir.join("zellij.log");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n  *list-sessions*) printf '\\033[32;1mempty\\033[m\\n\\033[32;1msystem\\033[m\\n' ;;\n  *list-panes*) printf '%s' '[{{\"id\":2,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"hx\",\"pane_command\":\"hx\"}}]' ;;\n  *) printf '%s\\n' \"$*\" >> {} ;;\nesac\n",
            log.display()
        ),
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&script.to_string_lossy()));
    let ok: bool = host
        .lua()
        .load(
            r#"return require("sttpipe").input.text({ backend = "zellij", context = { title = "empty | x" } }, "hi").ok"#,
        )
        .eval()
        .unwrap();
    assert!(ok);
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert!(
        recorded.contains("--session empty action paste"),
        "recorded: {recorded:?}"
    );
    assert!(!recorded.contains('\u{1b}'), "escapes leaked: {recorded:?}");
}

/// A Zellij whose `list-panes` reports two `is_focused` panes (one per tab):
/// pane 1 runs fish, pane 2 runs helix. `list-clients` says the attached client
/// is on pane 1, so the client pane must win over raw `is_focused`.
fn two_pane_zellij(dir: &Path) -> (String, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("zellij.sh");
    let log = dir.join("zellij.log");
    let panes = "[{\"id\":1,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"~/empty - fish\",\"pane_command\":\"fish\",\"tab_id\":0},{\"id\":2,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"~/notes/prose: hx free-dolly.md - hx\",\"pane_command\":\"hx\",\"tab_id\":1}]";
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in\n  *list-sessions*) printf '%s\\n' dev ;;\n  *list-panes*) printf '%s' '{panes}' ;;\n  *list-clients*) printf 'CLIENT_ID ZELLIJ_PANE_ID RUNNING_COMMAND\\n1 terminal_1 fish\\n' ;;\n  *) printf '%s\\n' \"$*\" >> {} ;;\nesac\n",
        log.display()
    );
    std::fs::write(&script, body).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    (script.to_string_lossy().into_owned(), log)
}

#[test]
fn zellij_targets_the_client_pane_not_the_first_is_focused_pane() {
    let dir = temp_dir("zellij-client-pane");
    let (program, log) = two_pane_zellij(&dir);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let ok: bool = host
        .lua()
        .load(r#"return require("sttpipe").input.text({ backend = "zellij" }, "hi").ok"#)
        .eval()
        .unwrap();
    assert!(ok);
    let recorded = std::fs::read_to_string(&log).unwrap();
    assert!(
        recorded.contains("--pane-id terminal_1"),
        "client pane must win over raw is_focused: {recorded:?}"
    );
}

#[test]
fn zellij_match_does_not_lock_onto_another_tabs_helix_pane() {
    let dir = temp_dir("zellij-no-lock");
    let (program, log) = two_pane_zellij(&dir);
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&program));
    let (ok, err): (bool, Option<String>) = host
        .lua()
        .load(
            r#"local r = require("sttpipe").input.text({ backend = "zellij", match = "hx|helix" }, "x") return r.ok, r.error"#,
        )
        .eval()
        .unwrap();
    assert!(!ok, "must not paste into the non-helix client pane");
    assert!(
        err.as_deref().is_some_and(|e| e.contains("does not match")),
        "err: {err:?}"
    );
    assert!(
        std::fs::read_to_string(&log).unwrap_or_default().is_empty(),
        "no paste should happen"
    );
}

#[test]
fn zellij_focused_pane_follows_the_window_title_over_is_focused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("zellij-window-title");
    let script = dir.join("zellij.sh");
    // Two panes both report `is_focused`, and `list-clients` points at the
    // helix pane; only the compositor's window title names the fish pane, which
    // must win.
    let panes = "[{\"id\":1,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"~/empty - fish\",\"pane_command\":\"fish\",\"tab_id\":0},{\"id\":2,\"is_plugin\":false,\"is_focused\":true,\"is_selectable\":true,\"title\":\"~/notes/prose: hx free-dolly.md - hx\",\"pane_command\":\"hx\",\"tab_id\":1}]";
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in\n  *list-sessions*) printf '%s\\n' dev ;;\n  *list-panes*) printf '%s' '{panes}' ;;\n  *list-clients*) printf 'CLIENT_ID ZELLIJ_PANE_ID RUNNING_COMMAND\\n1 terminal_2 hx\\n' ;;\n  *) printf '%s\\n' \"$*\" >> {} ;;\nesac\n",
        dir.join("zellij.log").display()
    );
    std::fs::write(&script, body).unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();
    let (logfn, _) = capture_logs();
    let host = LuaHost::new(config_for(&dir), logfn).unwrap();
    host.set_input_service(zellij_service(&script.to_string_lossy()));
    let (ok, err): (bool, Option<String>) = host
        .lua()
        .load(
            r#"local r = require("sttpipe").input.text({ backend = "zellij", match = "hx|helix", context = { title = "dev | ~/empty - fish" } }, "x") return r.ok, r.error"#,
        )
        .eval()
        .unwrap();
    assert!(!ok, "the window title names the fish pane, not helix");
    assert!(
        err.as_deref().is_some_and(|e| e.contains("does not match")),
        "err: {err:?}"
    );
}
