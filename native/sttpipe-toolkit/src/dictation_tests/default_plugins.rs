use super::*;

#[test]
fn default_plugins_real_recording_session_is_prose_without_empty_segments() {
    use crate::config::{load_config, Env};
    use crate::formatting::FormatterChain;
    use crate::plugin::dispatch::{Dispatcher, LuaConsumer};
    use crate::plugin::format::LuaFormatter;
    use crate::plugin::loader::load_plugins;
    use crate::plugin::transform::LuaTransformer;

    let root = std::env::temp_dir().join(format!(
        "sttpipe-default-flow-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(root.join("plugins")).unwrap();
    let wtype_log = root.join("wtype.log");
    let player_log = root.join("player.log");
    let wtype = root.join("wtype");
    write_script(
        &wtype,
        &format!(
            "#!/bin/sh\nlog='{}'\nsep=$(printf '\\037')\n{{\n  for arg in \"$@\"; do printf '%s%s' \"$sep\" \"$arg\"; done\n  printf '\\n'\n}} >> \"$log\"\n",
            wtype_log.display()
        ),
    );
    let player = root.join("player");
    write_script(
        &player,
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\n",
            player_log.display()
        ),
    );
    let home = root.join("home").to_string_lossy().into_owned();
    let runtime = root.join("run").to_string_lossy().into_owned();
    let state = root.join("state").to_string_lossy().into_owned();
    let cache = root.join("cache").to_string_lossy().into_owned();
    let env = Env::from_pairs(&[
        ("HOME", home.as_str()),
        ("XDG_RUNTIME_DIR", runtime.as_str()),
        ("XDG_STATE_HOME", state.as_str()),
        ("XDG_CACHE_HOME", cache.as_str()),
    ]);
    let mut config = load_config(Some(&root.join("missing.toml")), &env).unwrap();
    config.wtype_bin = wtype.to_string_lossy().into_owned();
    config.player_cmd = vec![player.to_string_lossy().into_owned()];
    config.cue_dir = root.join("cues");
    config.markers_path = root.join("markers.md");
    config.plugin_dir = root.join("plugins");
    config.key_delay_ms = 0;
    let view = config.config_view(&env);

    let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let logs_capture = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        logs_capture.lock().unwrap().push(line.to_string());
    });
    let loaded = load_plugins(&view, log.clone()).unwrap();
    let display = Arc::new(DisplayStore::new());
    let actions = Arc::new(PluginActions::new());
    // Late-bound speech provider: hosts are built before the daemon exists, so
    // the provider upgrades a weak reference set after `build`.
    let speech_ref: Arc<Mutex<Option<std::sync::Weak<Daemon>>>> = Arc::new(Mutex::new(None));
    let mut transformers: Vec<Box<dyn Transformer>> = Vec::new();
    let mut formatters: Vec<Arc<dyn Formatter>> = Vec::new();
    let mut consumers: Vec<LuaConsumer> = Vec::new();
    for plugin in loaded {
        plugin.host.set_display_store(Arc::clone(&display));
        let speech_ref = Arc::clone(&speech_ref);
        plugin.host.set_speech_provider(Arc::new(move || {
            speech_ref
                .lock()
                .unwrap()
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
                .map(|daemon| daemon.plugin_speech())
                .unwrap_or_else(|| {
                    json!({
                        "speaking": false,
                        "recording": false,
                        "last_activity_sample": 0,
                        "level": 0.0,
                    })
                })
        }));
        if plugin.roles.transformer {
            transformers.push(Box::new(LuaTransformer::from_plugin(&plugin).unwrap()));
        } else if plugin.roles.formatter {
            formatters.push(Arc::new(LuaFormatter::from_plugin(&plugin).unwrap()));
        } else if plugin.roles.consumer {
            consumers.push(LuaConsumer::from_plugin(plugin));
        }
    }
    let dispatcher = Arc::new(Dispatcher::new(consumers, actions.clone(), log.clone()));
    let capture = FakeCapture::new();
    let stt = FakeStt::new();
    let factory_stts: Arc<Mutex<Vec<FakeStt>>> = Arc::new(Mutex::new(Vec::new()));
    let factory_capture = factory_stts.clone();
    let stt_factory = Box::new(move || -> Box<dyn SttBackend> {
        let fresh = FakeStt::new();
        factory_capture.lock().unwrap().push(fresh.clone());
        Box::new(fresh)
    });
    let core_config = CoreConfig {
        socket_path: root.join("unused.sock"),
        capture_bin: "pw-record".to_string(),
        capture_target: None,
        stt_worker_bin: "sttpipe-worker".to_string(),
        model_path: root.join("model"),
        stt_stream_mode: SttStreamMode::CacheAware,
        stt_att_right: 6,
        stt_feed_ms: 20,
        stt_left_ms: 5600,
        stt_chunk_ms: 1040,
        stt_right_ms: 1040,
        stt_backend: "auto".to_string(),
        stt_perf_log: false,
        output_mode: OutputMode::Stream,
    };
    let pipeline = TextPipeline::new(transformers, log.clone());
    let formatter: Arc<dyn Formatter> = Arc::new(FormatterChain::new(formatters));
    let daemon = Daemon::build(
        core_config,
        display,
        Box::new(capture.clone()),
        Box::new(stt.clone()),
        stt_factory,
        pipeline,
        formatter,
        dispatcher.clone(),
        log.clone(),
    );
    actions.attach(&daemon);
    *speech_ref.lock().unwrap() = Some(Arc::downgrade(&daemon));

    assert_eq!(daemon.session_toggle()["ok"], json!(true));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(daemon.status()["state"], json!("recording"));
    assert_eq!(daemon.status()["tag"], json!("prose"));
    let payload = daemon.timeline();
    let events = payload["events"].as_array().unwrap();
    assert!(!events.iter().any(|event| event["name"] == "segment_final"));
    assert!(events
        .iter()
        .any(|event| event["name"] == "tag" && event["data"]["name"] == json!("prose")));

    capture.emit(8000);
    stt.update("hello");
    assert!(dispatcher.drain(Duration::from_secs(5)));
    let payload = daemon.timeline();
    let events = payload["events"].as_array().unwrap();
    assert!(!events.iter().any(|event| event["name"] == "segment_final"));
    let token = payload["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .find(|token| token["text"].as_str().unwrap_or("").trim() == "hello")
        .expect("first token recorded");
    assert_eq!(token["tag"], json!("prose"));
    assert!(std::fs::read_to_string(&wtype_log)
        .unwrap_or_default()
        .contains("hello"));

    assert_eq!(
        daemon.command("end-paragraph", Map::new())["ok"],
        json!(true)
    );
    assert!(dispatcher.drain(Duration::from_secs(5)));
    capture.emit(1280);
    stt.update("hello world");
    assert!(dispatcher.drain(Duration::from_secs(5)));
    let payload = daemon.timeline();
    let events = payload["events"].as_array().unwrap();
    let finals: Vec<_> = events
        .iter()
        .filter(|event| event["name"] == "segment_final")
        .collect();
    assert_eq!(finals.len(), 1, "{events:?}");
    assert_eq!(finals[0]["at_sample"], json!(8000));
    assert_eq!(finals[0]["data"]["tag"], json!("prose"));
    assert_eq!(finals[0]["data"]["text"], json!("hello"));
    assert_eq!(finals[0]["data"]["paragraph_end"], json!(true));
    assert_eq!(finals[0]["data"]["next_tag"], json!("prose"));

    // Switch tag mid-session, speak, then stop: reset returns to prose
    // without playing another prose cue.
    assert_eq!(daemon.tag("thought")["ok"], json!(true));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    capture.emit(1280);
    stt.update("hello world aside");
    assert!(dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(daemon.session_toggle()["ok"], json!(true));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    stt.final_text("hello world aside");
    assert!(dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(daemon.status()["state"], json!("idle"));
    assert_eq!(daemon.status()["tag"], json!("prose"));
    let payload = daemon.timeline();
    let events = payload["events"].as_array().unwrap();
    let finals: Vec<_> = events
        .iter()
        .filter(|event| event["name"] == "segment_final")
        .collect();
    assert!(finals
        .iter()
        .all(|event| event["data"]["tag"] == json!("prose")
            || event["data"]["tag"] == json!("thought")));
    assert!(finals.iter().all(|event| {
        event["data"]["text"].as_str().unwrap_or("").trim() != ""
            || event["data"]["tag"] != Value::Null
    }));

    let calls = std::fs::read_to_string(&player_log).unwrap_or_default();
    let prose_cues = calls
        .lines()
        .filter(|line| line.ends_with("/prose.wav"))
        .count();
    assert_eq!(prose_cues, 1, "player calls: {calls:?}");
    let thought_cues = calls
        .lines()
        .filter(|line| line.ends_with("/thought.wav"))
        .count();
    assert_eq!(thought_cues, 1, "player calls: {calls:?}");
    let paragraph_cues = calls
        .lines()
        .filter(|line| line.ends_with("/paragraph.wav"))
        .count();
    assert_eq!(paragraph_cues, 1, "player calls: {calls:?}");

    // Marker command still logs and types with the default plugin set.
    assert_eq!(daemon.command("marker", Map::new())["ok"], json!(true));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    let markers = std::fs::read_to_string(&config.markers_path).unwrap_or_default();
    assert!(
        markers.lines().any(|line| {
            line.starts_with("- [M1] ") && line.ends_with(" [prose] \u{2014} (no utterance)")
        }),
        "markers: {markers:?}"
    );

    // Fast stop -> start without draining must still start in prose.
    assert_eq!(daemon.session_toggle()["ok"], json!(true));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(daemon.tag("thought")["ok"], json!(true));
    assert_eq!(daemon.status()["tag"], json!("thought"));
    assert_eq!(daemon.session_toggle()["ok"], json!(true));
    stt.final_text("bye");
    assert_eq!(daemon.status()["state"], json!("idle"));
    // Restart immediately: the queued stop-reset action belongs to the
    // previous generation and is dropped; session_start re-establishes prose.
    assert_eq!(daemon.session_toggle()["ok"], json!(true));
    assert_eq!(daemon.status()["state"], json!("recording"));
    assert_eq!(daemon.status()["tag"], json!("prose"));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    capture.emit(8000);
    stt.update("again");
    assert!(dispatcher.drain(Duration::from_secs(5)));
    let payload = daemon.timeline();
    let token = payload["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|token| token["text"].as_str().unwrap_or("").trim() == "again")
        .expect("restarted session token recorded");
    assert_eq!(token["tag"], json!("prose"));
    let slow_finals: Vec<_> = payload["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|event| {
            event["name"] == "segment_final"
                && event["data"]["tag"] == Value::Null
                && event["data"]["text"] == json!("")
        })
        .collect();
    assert!(
        slow_finals.is_empty(),
        "empty nil segment_final: {slow_finals:?}"
    );

    // End that session, then choose a tag explicitly while idle: the next
    // session must start in that tag and play its cue.
    assert_eq!(daemon.session_toggle()["ok"], json!(true));
    stt.final_text("again");
    assert!(dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(daemon.status()["state"], json!("idle"));
    assert_eq!(daemon.status()["tag"], json!("prose"));
    let calls_before = std::fs::read_to_string(&player_log).unwrap_or_default();
    let thought_before = calls_before
        .lines()
        .filter(|line| line.ends_with("/thought.wav"))
        .count();
    let prose_before = calls_before
        .lines()
        .filter(|line| line.ends_with("/prose.wav"))
        .count();

    assert_eq!(daemon.tag("thought")["ok"], json!(true));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(daemon.status()["tag"], json!("thought"));
    assert_eq!(daemon.session_toggle()["ok"], json!(true));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(daemon.status()["state"], json!("recording"));
    assert_eq!(daemon.status()["tag"], json!("thought"));
    let calls_after = std::fs::read_to_string(&player_log).unwrap_or_default();
    assert_eq!(
        calls_after
            .lines()
            .filter(|line| line.ends_with("/thought.wav"))
            .count(),
        thought_before + 1,
        "player calls: {calls_after:?}"
    );
    assert_eq!(
        calls_after
            .lines()
            .filter(|line| line.ends_with("/prose.wav"))
            .count(),
        prose_before,
        "idle tag must not be reset to prose: {calls_after:?}"
    );
    capture.emit(8000);
    stt.update("chosen");
    assert!(dispatcher.drain(Duration::from_secs(5)));
    let payload = daemon.timeline();
    let token = payload["tokens"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|token| token["text"].as_str().unwrap_or("").trim() == "chosen")
        .expect("idle-tag session token recorded");
    assert_eq!(token["tag"], json!("thought"));

    daemon.close();
    dispatcher.close();
    let _ = std::fs::remove_dir_all(&root);
}
