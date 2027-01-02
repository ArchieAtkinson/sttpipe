use super::*;
use crate::config::WORKER_RELATIVE_PATH;
use serde_json::{json, Value as JsonValue};
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(target_os = "macos")]
const EXPECTED_WTYPE_BIN: &str = "sttpipe-type";
#[cfg(not(target_os = "macos"))]
const EXPECTED_WTYPE_BIN: &str = "wtype";
#[cfg(target_os = "macos")]
const EXPECTED_PLAYER_CMD: &str = "afplay";
#[cfg(not(target_os = "macos"))]
const EXPECTED_PLAYER_CMD: &str = "pw-play";

fn expected_state_dir(root: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        root.join("home")
            .join("Library")
            .join("Application Support")
            .join("sttpipe")
    }
    #[cfg(not(target_os = "macos"))]
    {
        root.join("state").join("sttpipe")
    }
}

fn expected_cue_dir(root: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        root.join("home")
            .join("Library")
            .join("Caches")
            .join("sttpipe")
            .join("cues")
    }
    #[cfg(not(target_os = "macos"))]
    {
        root.join("cache").join("sttpipe").join("cues")
    }
}

fn expected_plugin_dir(root: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        root.join("home")
            .join("Library")
            .join("Application Support")
            .join("sttpipe")
            .join("plugins")
    }
    #[cfg(not(target_os = "macos"))]
    {
        root.join("home")
            .join(".config")
            .join("sttpipe")
            .join("plugins")
    }
}

fn expected_model_path(root: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        root.join("home")
            .join("Library")
            .join("Application Support")
            .join("sttpipe")
            .join("models")
            .join(DEFAULT_MODEL_NAME)
    }
    #[cfg(not(target_os = "macos"))]
    {
        root.join("home")
            .join(".config")
            .join("sttpipe")
            .join("models")
            .join(DEFAULT_MODEL_NAME)
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-config-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn fixture(root: &Path) -> Env {
    Env::from_pairs(&[
        ("HOME", &root.join("home").to_string_lossy()),
        ("XDG_RUNTIME_DIR", &root.join("run").to_string_lossy()),
        ("XDG_STATE_HOME", &root.join("state").to_string_lossy()),
        ("XDG_CACHE_HOME", &root.join("cache").to_string_lossy()),
    ])
}

fn write_config(root: &Path, body: &str) -> PathBuf {
    let path = root.join("config.toml");
    fs::write(&path, body).unwrap();
    path
}

#[test]
fn defaults_without_config_file() {
    let root = temp_dir("defaults");
    let env = fixture(&root);
    let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
    assert_eq!(config.socket_path, root.join("run").join("sttpipe.sock"));
    assert_eq!(config.wtype_bin, EXPECTED_WTYPE_BIN);
    assert_eq!(config.key_delay_ms, 25);
    assert_eq!(config.player_cmd, vec![EXPECTED_PLAYER_CMD.to_string()]);
    assert_eq!(config.cue_dir, expected_cue_dir(&root));
    assert_eq!(
        config.markers_path,
        expected_state_dir(&root).join("markers.md")
    );
    assert_eq!(config.capture_bin, "pw-record");
    assert_eq!(config.capture_target, None);
    assert_eq!(WORKER_RELATIVE_PATH, "native/target/release/sttpipe-worker");
    assert!(config.stt_worker_bin.ends_with("sttpipe-worker"));
    assert_eq!(config.model_path, expected_model_path(&root));
    assert_eq!(config.stt_stream_mode, "cache_aware");
    assert_eq!(config.stt_att_right, 6);
    assert_eq!(config.stt_feed_ms, 160);
    assert_eq!(config.stt_backend, "auto");
    assert!(!config.stt_perf_log);
    assert_eq!(
        (config.stt_left_ms, config.stt_chunk_ms, config.stt_right_ms),
        (5600, 1040, 1040)
    );
    assert_eq!(config.output_mode, OutputMode::Stream);
    assert_eq!(
        config.overlay_items,
        vec![
            "state".to_string(),
            "tag".to_string(),
            "silence.speaking".to_string()
        ]
    );
    assert_eq!(config.hook_timeout_ms, 2000);
    assert_eq!(config.leader_timeout_ms, 2000);
    assert!(config.hooks.is_empty());
}

#[test]
fn toml_overrides_and_tilde() {
    let root = temp_dir("overrides");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "markers_path = \"~/markers.md\"\n\
             model_path = \"~/model.gguf\"\n\
             capture_target = \"alsa_input.usb-mic\"\n\
             player_cmd = [\"paplay\"]\n\
             output_mode = \"draft\"\n\
             stt_stream_mode = \"buffered\"\n\
             stt_att_right = 13\n\
             stt_feed_ms = 80\n\
             stt_backend = \"vulkan\"\n\
             stt_perf_log = true\n\
             stt_chunk_ms = 320\n\
             stt_right_ms = 320\n\
             stt_left_ms = 5600\n\
             ignored = 1\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(config.markers_path, root.join("home").join("markers.md"));
    assert_eq!(config.model_path, root.join("home").join("model.gguf"));
    assert_eq!(config.capture_target.as_deref(), Some("alsa_input.usb-mic"));
    assert_eq!(config.player_cmd, vec!["paplay".to_string()]);
    assert_eq!(config.output_mode, OutputMode::Draft);
    assert_eq!(config.stt_stream_mode, "buffered");
    assert_eq!(config.stt_att_right, 13);
    assert_eq!(config.stt_feed_ms, 80);
    assert_eq!(config.stt_backend, "vulkan");
    assert!(config.stt_perf_log);
    assert_eq!(
        (config.stt_left_ms, config.stt_chunk_ms, config.stt_right_ms),
        (5600, 320, 320)
    );
    assert!(config.stt_worker_bin.ends_with("sttpipe-worker"));
}

#[test]
fn overlay_items_override_in_order() {
    let root = temp_dir("overlay-items");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "overlay_items = [\"tag\", \"cues.active\", \"state\"]\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(
        config.overlay_items,
        vec![
            "tag".to_string(),
            "cues.active".to_string(),
            "state".to_string(),
        ]
    );
    let view = config.config_view(&env);
    assert_eq!(
        view["overlay_items"],
        json!(["tag", "cues.active", "state"])
    );
}

#[test]
fn draft_mode_enables_draft_overlay_item() {
    let root = temp_dir("overlay-draft-default");
    let env = fixture(&root);
    let path = write_config(&root, "output_mode = \"draft\"\n");
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(
        config.overlay_items,
        vec![
            "state".to_string(),
            "tag".to_string(),
            "silence.speaking".to_string(),
            "draft".to_string(),
        ]
    );
}

#[test]
fn draft_mode_appends_draft_to_explicit_overlay_items() {
    let root = temp_dir("overlay-draft-explicit");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "output_mode = \"draft\"\noverlay_items = [\"state\", \"tag\"]\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(
        config.overlay_items,
        vec!["state".to_string(), "tag".to_string(), "draft".to_string()]
    );
}

#[test]
fn draft_mode_does_not_duplicate_listed_draft_item() {
    let root = temp_dir("overlay-draft-listed");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "output_mode = \"draft\"\noverlay_items = [\"draft\", \"state\"]\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(
        config.overlay_items,
        vec!["draft".to_string(), "state".to_string()]
    );
}

#[test]
fn non_draft_modes_do_not_enable_draft_item() {
    let root = temp_dir("overlay-draft-off");
    let env = fixture(&root);
    for output_mode in [None, Some("stream"), Some("segment")] {
        let content = match output_mode {
            Some(mode) => format!("output_mode = \"{mode}\"\n"),
            None => String::new(),
        };
        let path = write_config(&root, &content);
        let config = load_config(Some(&path), &env).unwrap();
        assert!(
            !config.overlay_items.iter().any(|item| item == "draft"),
            "mode: {output_mode:?}"
        );
    }
}

#[test]
fn invalid_overlay_items_rejected() {
    let root = temp_dir("overlay-invalid");
    let env = fixture(&root);
    let cases = [
        (
            "\"not a list\"",
            "overlay_items must be a list of item names",
        ),
        ("[1]", "overlay_items entries must be non-empty strings"),
        ("[\"\"]", "overlay_items entries must be non-empty strings"),
        (
            "[\"  \"]",
            "overlay_items entries must be non-empty strings",
        ),
    ];
    for (value, expected) in cases {
        let path = write_config(&root, &format!("overlay_items = {value}\n"));
        let err = load_config(Some(&path), &env).unwrap_err();
        assert_eq!(err.0, expected, "value: {value}");
    }
}

#[test]
fn socket_fallback_without_xdg_runtime_dir() {
    let root = temp_dir("socket-fallback");
    let env = Env::from_pairs(&[("HOME", &root.join("home").to_string_lossy())]);
    let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
    let uid = unsafe { libc::getuid() };
    assert_eq!(
        config.socket_path.file_name().unwrap().to_string_lossy(),
        format!("sttpipe-{uid}.sock")
    );
}

#[test]
fn plugin_defaults() {
    let root = temp_dir("plugin-defaults");
    let env = fixture(&root);
    let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
    assert_eq!(config.plugin_dir, expected_plugin_dir(&root));
    assert_eq!(
        config.plugins,
        vec![
            "dictation".to_string(),
            "markdown".to_string(),
            "helix".to_string(),
            "hooks".to_string(),
            "cues".to_string(),
            "silence".to_string()
        ]
    );
    assert_eq!(config.hook_timeout_ms, 2000);
    assert_eq!(config.leader_timeout_ms, 2000);
    assert!(config.hooks.is_empty());
    let view = config.config_view(&env);
    assert_eq!(
        view["state_dir"],
        json!(expected_state_dir(&root).to_string_lossy())
    );
    assert_eq!(
        view["plugins"],
        json!(["dictation", "markdown", "helix", "hooks", "cues", "silence"])
    );
}

#[test]
fn explicit_empty_plugins_disables_all() {
    let root = temp_dir("plugins-empty");
    let env = fixture(&root);
    let path = write_config(&root, "plugins = []\n");
    let config = load_config(Some(&path), &env).unwrap();
    assert!(config.plugins.is_empty());
    let view = config.config_view(&env);
    assert_eq!(view["plugins"], json!([]));
}

#[test]
fn plugin_and_hook_overrides() {
    let root = temp_dir("plugin-overrides");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "plugin_dir = \"~/plugins\"\n\
             plugins = [\"commands\", \"cleanup\"]\n\
             editor = \"myeditor\"\n\
             hook_timeout_ms = 500\n\
             leader_timeout_ms = 750\n\
             [hooks]\n\
             segment_final = [\"~/bin/notify\"]\n\
             marker = [\"~/bin/mark --flag\"]\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(config.plugin_dir, root.join("home").join("plugins"));
    assert_eq!(
        config.plugins,
        vec!["commands".to_string(), "cleanup".to_string()]
    );
    assert_eq!(config.hook_timeout_ms, 500);
    assert_eq!(config.leader_timeout_ms, 750);
    let mut expected = BTreeMap::new();
    expected.insert(
        "segment_final".to_string(),
        vec!["~/bin/notify".to_string()],
    );
    expected.insert("marker".to_string(), vec!["~/bin/mark --flag".to_string()]);
    assert_eq!(config.hooks, expected);
    let view = config.config_view(&env);
    assert!(view.get("editor").is_none());
}

#[test]
fn commands_table_is_parsed_into_config_view() {
    let root = temp_dir("commands-view");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "[commands]\n\
             guard = \"tango\"\n\
             [commands.phrases]\n\
             marker = [\"mark\", \"mark two\"]\n\
             paragraph = [\"new paragraph\"]\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    let view = config.config_view(&env);
    assert_eq!(view["commands"]["guard"], json!("tango"));
    assert_eq!(
        view["commands"]["phrases"]["marker"],
        json!(["mark", "mark two"])
    );
    assert_eq!(
        view["commands"]["phrases"]["paragraph"],
        json!(["new paragraph"])
    );
    assert!(view["commands"]["phrases"].get("comment").is_none());
}

#[test]
fn commands_defaults_to_an_empty_object_in_view() {
    let root = temp_dir("commands-defaults");
    let env = fixture(&root);
    let config = load_config(None, &env).unwrap();
    let view = config.config_view(&env);
    assert_eq!(view["commands"], json!({}));
}

#[test]
fn commands_invalid_config_is_rejected() {
    let root = temp_dir("commands-invalid");
    let env = fixture(&root);
    let cases = [
        (
            "[commands]\ngurd = \"zulu\"\n",
            "unknown commands key: gurd",
        ),
        ("[commands]\nguard = 7\n", "commands.guard must be a string"),
        (
            "[commands]\nphrases = []\n",
            "commands.phrases must be a table of lists of strings",
        ),
        (
            "[commands.phrases]\nmarker = \"mark\"\n",
            "commands.phrases.marker must be a list of strings",
        ),
        (
            "[commands.phrases]\nmarker = [\"mark\", 2]\n",
            "commands.phrases.marker must be a list of strings",
        ),
    ];
    for (index, (body, needle)) in cases.into_iter().enumerate() {
        let path = write_config(&root, body);
        let error = load_config(Some(&path), &env).unwrap_err();
        assert!(
            error.0.contains(needle),
            "case {index}: expected {needle:?} in {:?}",
            error.0
        );
    }
}

#[test]
fn editor_key_is_ignored() {
    let root = temp_dir("editor-ignored");
    let env = fixture(&root);
    let path = write_config(&root, "editor = \"x\"\nplugins = [\"cues\"]\n");
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(config.plugins, vec!["cues".to_string()]);
    let view = config.config_view(&env);
    assert!(view.get("editor").is_none());
}

#[test]
fn empty_capture_target_is_none() {
    let root = temp_dir("capture-target-empty");
    let env = fixture(&root);
    let path = write_config(&root, "capture_target = \"\"\n");
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(config.capture_target, None);
    let view = config.config_view(&env);
    assert_eq!(view["capture_target"], JsonValue::Null);
}

#[test]
fn unknown_hook_event_parsed_for_plugin_validation() {
    let root = temp_dir("hook-unknown");
    let env = fixture(&root);
    let path = write_config(&root, "[hooks]\nnope = [\"/bin/true\"]\n");
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(
        config.hooks.get("nope"),
        Some(&vec!["/bin/true".to_string()])
    );
}

#[test]
fn config_view_has_all_contract_fields() {
    let root = temp_dir("view");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "capture_target = \"mic\"\n\
             overlay_items = [\"state\", \"tag\"]\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    let view = config.config_view(&env);
    let keys = [
        "socket_path",
        "wtype_bin",
        "key_delay_ms",
        "player_cmd",
        "cue_dir",
        "markers_path",
        "capture_bin",
        "capture_target",
        "stt_worker_bin",
        "model_path",
        "stt_stream_mode",
        "stt_att_right",
        "stt_feed_ms",
        "stt_backend",
        "stt_perf_log",
        "stt_left_ms",
        "stt_chunk_ms",
        "stt_right_ms",
        "output_mode",
        "overlay_items",
        "plugin_dir",
        "plugins",
        "hook_timeout_ms",
        "leader_timeout_ms",
        "hooks",
        "commands",
        "plugin_config",
        "state_dir",
    ];
    for key in keys {
        assert!(view.get(key).is_some(), "missing config view key {key}");
    }
    assert!(view.get("editor").is_none());
    assert_eq!(view["capture_target"], json!("mic"));
    assert_eq!(view["overlay_items"], json!(["state", "tag"]));
    assert_eq!(
        view["plugins"],
        json!(["dictation", "markdown", "helix", "hooks", "cues", "silence"])
    );
    assert_eq!(view["player_cmd"], json!([EXPECTED_PLAYER_CMD]));
    assert_eq!(view["stt_stream_mode"], json!("cache_aware"));
    assert_eq!(view["output_mode"], json!("stream"));
    assert_eq!(view["leader_timeout_ms"], json!(2000));
}

#[test]
fn malformed_hooks_and_non_string_lists_rejected() {
    let root = temp_dir("config-invalid");
    let env = fixture(&root);
    let cases = [
        (
            "hooks = \"nope\"\n",
            "hooks must be a table of lists of strings",
        ),
        (
            "[hooks]\nsegment_final = [1]\n",
            "hooks.segment_final must be a list of strings",
        ),
        (
            "[hooks]\nsegment_final = \"nope\"\n",
            "hooks.segment_final must be a list of strings",
        ),
        (
            "player_cmd = [\"pw-play\", 1]\n",
            "player_cmd entries must be strings",
        ),
        (
            "plugins = [\"cues\", 2]\n",
            "plugins entries must be strings",
        ),
    ];
    for (body, expected) in cases {
        let path = write_config(&root, body);
        let err = load_config(Some(&path), &env).unwrap_err();
        assert_eq!(err.0, expected, "body: {body}");
    }
}

#[test]
fn invalid_stt_modes_rejected() {
    let root = temp_dir("stt-invalid");
    let env = fixture(&root);
    let path = write_config(&root, "stt_stream_mode = \"nope\"\n");
    let err = load_config(Some(&path), &env).unwrap_err();
    assert!(err.0.starts_with("unknown stt_stream_mode:"), "{err}");
    let path = write_config(&root, "stt_backend = \"rocm\"\n");
    let err = load_config(Some(&path), &env).unwrap_err();
    assert!(err.0.starts_with("unknown stt_backend:"), "{err}");
}

#[test]
fn plugin_config_silence_section_is_passed_through() {
    let root = temp_dir("silence-plugin-config");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "[plugin_config.silence]\ntimeout_ms = 2000\ntick_ms = 500\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    let view = config.config_view(&env);
    assert_eq!(
        view["plugin_config"]["silence"],
        json!({"timeout_ms": 2000, "tick_ms": 500})
    );
    assert!(view.get("silence").is_none());
}

#[test]
fn plugin_config_is_parsed_into_config_view() {
    let root = temp_dir("plugin-config");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "[plugin_config.pause]\n\
             pause_ms = 1200\n\
             action = \"marker\"\n\
             [plugin_config.cues]\n\
             tag_cues = { note = { freq = 600, duration_ms = 80 } }\n\
             [plugin_config.unused]\n\
             value = true\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    let view = config.config_view(&env);
    assert_eq!(
        view["plugin_config"]["pause"],
        json!({"pause_ms": 1200, "action": "marker"})
    );
    assert_eq!(
        view["plugin_config"]["cues"]["tag_cues"]["note"],
        json!({"freq": 600, "duration_ms": 80})
    );
    assert_eq!(view["plugin_config"]["unused"]["value"], json!(true));

    let empty_root = temp_dir("plugin-config-empty");
    let empty_env = fixture(&empty_root);
    let empty = load_config(Some(&empty_root.join("missing.toml")), &empty_env).unwrap();
    assert_eq!(empty.config_view(&empty_env)["plugin_config"], json!({}));
}

#[test]
fn invalid_output_mode_rejected() {
    let root = temp_dir("output-mode-invalid");
    let env = fixture(&root);
    let path = write_config(&root, "output_mode = \"nope\"\n");
    let err = load_config(Some(&path), &env).unwrap_err();
    assert!(err.0.contains("output_mode"), "{err}");
}

#[test]
fn invalid_plugin_config_rejected() {
    let root = temp_dir("plugin-config-invalid");
    let env = fixture(&root);
    let cases = [
        (
            "plugin_config = \"nope\"\n",
            "plugin_config must be a table of plugin sections",
        ),
        (
            "[plugin_config]\npause = 1\n",
            "plugin_config.pause must be a table",
        ),
    ];
    for (body, expected) in cases {
        let path = write_config(&root, body);
        let err = load_config(Some(&path), &env).unwrap_err();
        assert_eq!(err.0, expected, "body: {body}");
    }
}

#[test]
fn defaults_are_generic_and_wtype() {
    let root = temp_dir("input-defaults");
    let env = fixture(&root);
    let config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
    assert_eq!(config.focus.provider, "none");
    assert_eq!(config.focus.query, None);
    assert_eq!(config.input.backend, "wtype");
    assert_eq!(config.input.text, None);
    assert_eq!(config.input.key, None);
    assert!(config.routes.is_empty());
}

#[test]
fn parses_focus_input_and_routes() {
    let root = temp_dir("input-parse");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "[focus]\n\
         provider = \"niri\"\n\
         [input]\n\
         backend = \"zellij\"\n\
         text = [\"my-send\", \"--\"]\n\
         [[route]]\n\
         when = { title = \"hx\" }\n\
         backend = \"zellij\"\n\
         session = \"dev\"\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(config.focus.provider, "niri");
    assert_eq!(config.input.backend, "zellij");
    assert_eq!(
        config.input.text,
        Some(vec!["my-send".to_string(), "--".to_string()])
    );
    assert_eq!(config.routes.len(), 1);
    let route = &config.routes[0];
    assert_eq!(route.when.get("title").map(String::as_str), Some("hx"));
    assert_eq!(route.backend, "zellij");
    assert_eq!(route.session.as_deref(), Some("dev"));
    assert_eq!(route.pane, None);

    let view = config.config_view(&env);
    assert_eq!(view["focus"]["provider"], json!("niri"));
    assert_eq!(view["input"]["backend"], json!("zellij"));
    assert_eq!(view["routes"][0]["backend"], json!("zellij"));
    assert_eq!(view["routes"][0]["session"], json!("dev"));
}

#[test]
fn custom_provider_and_backend_names_are_accepted() {
    let root = temp_dir("input-custom-names");
    let env = fixture(&root);
    let path = write_config(
        &root,
        "[focus]\nprovider = \"sway\"\n[input]\nbackend = \"tmux\"\n",
    );
    let config = load_config(Some(&path), &env).unwrap();
    assert_eq!(config.focus.provider, "sway");
    assert_eq!(config.input.backend, "tmux");
}

#[test]
fn empty_provider_and_backend_are_rejected() {
    let root = temp_dir("input-empty-names");
    let env = fixture(&root);
    let cases = [
        (
            "[focus]\nprovider = \"\"\n",
            "focus.provider must not be empty",
        ),
        (
            "[input]\nbackend = \"\"\n",
            "input.backend must not be empty",
        ),
    ];
    for (body, expected) in cases {
        let path = write_config(&root, body);
        let err = load_config(Some(&path), &env).unwrap_err();
        assert_eq!(err.0, expected, "body: {body}");
    }
}
