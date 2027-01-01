use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use sttpipe_toolkit::formatting::Tag;
use sttpipe_toolkit::plugin::dispatch::{ActionSink, Dispatcher, LuaConsumer};
use sttpipe_toolkit::plugin::host::LogFn;
use sttpipe_toolkit::plugin::loader::load_plugin;
use sttpipe_toolkit::stream::{Action, CoreSink, Event, OutputOp};

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("sttpipe-cues-{}-{}-{}", std::process::id(), tag, n));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let captured = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        captured.lock().unwrap().push(line.to_string());
    });
    (log, logs)
}

fn write_player(dir: &Path) -> (PathBuf, PathBuf) {
    let script = dir.join("fake-player.sh");
    let log = dir.join("player.log");
    let body = format!("#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\n", log.display());
    fs::write(&script, body).unwrap();
    let mut perms = fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&script, perms).unwrap();
    (script, log)
}

fn player_calls(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

#[derive(Default)]
struct RecordingSink {
    fatals: Mutex<Vec<String>>,
}

impl RecordingSink {
    fn fatals(&self) -> Vec<String> {
        self.fatals.lock().unwrap().clone()
    }
}

impl ActionSink for RecordingSink {
    fn apply(&self, _actions: Vec<Action>) {}

    fn fatal(&self, message: String) {
        self.fatals.lock().unwrap().push(message);
    }
}

struct Harness {
    dispatcher: Dispatcher,
    sink: Arc<RecordingSink>,
    logs: Arc<Mutex<Vec<String>>>,
    cue_dir: PathBuf,
    player_log: PathBuf,
}

impl Harness {
    fn new(dir: &Path, player_cmd: Vec<String>) -> Self {
        let cue_dir = dir.join("cues");
        let (log, logs) = capture_logs();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["cues"],
            "player_cmd": player_cmd,
            "cue_dir": cue_dir.to_string_lossy(),
        });
        let plugin = load_plugin(&config, "cues", log.clone()).unwrap();
        assert!(plugin.roles.consumer, "cues plugin must be a consumer");
        assert!(
            matches!(
                plugin.table.get::<mlua::Value>("on_ops").unwrap(),
                mlua::Value::Nil
            ),
            "cues plugin must not handle ops"
        );
        let consumer = LuaConsumer::from_plugin(plugin);
        let sink = Arc::new(RecordingSink::default());
        let dispatcher = Dispatcher::new(vec![consumer], sink.clone(), log.clone());
        Self {
            dispatcher,
            sink,
            logs,
            cue_dir,
            player_log: dir.join("player.log"),
        }
    }

    fn with_fake_player(dir: &Path) -> Self {
        let (script, _) = write_player(dir);
        Self::new(dir, vec![script.to_string_lossy().into_owned()])
    }

    fn send(&self, event: Event) {
        self.dispatcher.event(event);
        assert!(self.dispatcher.drain(Duration::from_secs(5)));
    }

    fn calls(&self) -> Vec<String> {
        player_calls(&self.player_log)
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.dispatcher.close();
    }
}

fn event(name: &str, tag: Tag, data: JsonMap<String, JsonValue>) -> Event {
    Event::lifecycle(name, 0, "recording", tag, data, json!({}))
}

fn event_with_state(name: &str, state: &str, tag: Tag, data: JsonMap<String, JsonValue>) -> Event {
    Event::lifecycle(name, 0, state, tag, data, json!({}))
}

fn parse_wav(bytes: &[u8]) -> (u16, u16, u32, u16, u16, usize, i32) {
    assert!(bytes.len() >= 44, "wav too short: {}", bytes.len());
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(&bytes[12..16], b"fmt ");
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    assert_eq!(riff_size, bytes.len() - 8);
    let fmt_size = u32::from_le_bytes(bytes[16..20].try_into().unwrap());
    assert_eq!(fmt_size, 16);
    let format = u16::from_le_bytes(bytes[20..22].try_into().unwrap());
    let channels = u16::from_le_bytes(bytes[22..24].try_into().unwrap());
    let sample_rate = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let byte_rate = u32::from_le_bytes(bytes[28..32].try_into().unwrap());
    let block_align = u16::from_le_bytes(bytes[32..34].try_into().unwrap());
    let bits = u16::from_le_bytes(bytes[34..36].try_into().unwrap());
    assert_eq!(&bytes[36..40], b"data");
    let data_size = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
    assert_eq!(data_size, bytes.len() - 44);
    assert_eq!(format, 1);
    assert_eq!(channels, 1);
    assert_eq!(sample_rate, 44100);
    assert_eq!(byte_rate, 88200);
    assert_eq!(block_align, 2);
    assert_eq!(bits, 16);
    let frames = data_size / 2;
    let mut max_abs = 0i32;
    for chunk in bytes[44..].as_chunks::<2>().0 {
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as i32;
        max_abs = max_abs.max(sample.abs());
    }
    (
        format,
        channels,
        sample_rate,
        bits,
        block_align,
        frames,
        max_abs,
    )
}

#[test]
fn cues_writes_expected_wav_shape() {
    let dir = temp_dir("wav");
    let harness = Harness::with_fake_player(&dir);
    let mut data = JsonMap::new();
    data.insert("name".to_string(), json!("thought"));
    harness.send(event("tag", Tag::prose(), data.clone()));

    let path = harness.cue_dir.join("thought.wav");
    let bytes = fs::read(&path).unwrap();
    let (_, _, _, _, _, frames, max_abs) = parse_wav(&bytes);
    assert_eq!(frames, 44100 * 120 / 1000);
    assert!(max_abs > 6000 && max_abs <= 6553, "max_abs={max_abs}");
    assert_eq!(harness.calls(), vec![path.to_string_lossy().into_owned()]);

    // Existing cue files are kept as-is.
    fs::write(&path, b"keep").unwrap();
    harness.send(event("tag", Tag::prose(), data));
    assert_eq!(fs::read(&path).unwrap(), b"keep");
    assert_eq!(harness.calls().len(), 2);
}

#[test]
fn cues_plays_on_tag_marker_session_start_error() {
    let dir = temp_dir("events");
    let harness = Harness::with_fake_player(&dir);

    let mut start_data = JsonMap::new();
    start_data.insert("tag".to_string(), json!("thought"));
    harness.send(event("session_start", Tag::new("thought"), start_data));
    let mut tag_data = JsonMap::new();
    tag_data.insert("name".to_string(), json!("comment"));
    harness.send(event("tag", Tag::prose(), tag_data));
    harness.dispatcher.command("marker", json!({}));
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));
    harness.send(event("error", Tag::prose(), JsonMap::new()));

    let p = |name: &str| harness.cue_dir.join(name).to_string_lossy().into_owned();
    assert_eq!(
        harness.calls(),
        vec![
            p("thought.wav"),
            p("comment.wav"),
            p("marker.wav"),
            p("error.wav"),
        ]
    );
    for name in ["thought.wav", "comment.wav", "marker.wav", "error.wav"] {
        assert!(harness.cue_dir.join(name).is_file(), "missing {name}");
    }
    let marker_bytes = fs::read(harness.cue_dir.join("marker.wav")).unwrap();
    let (_, _, _, _, _, marker_frames, _) = parse_wav(&marker_bytes);
    assert_eq!(marker_frames, 44100 * 60 / 1000);

    // Unknown tag names are not played.
    let mut unknown = JsonMap::new();
    unknown.insert("name".to_string(), json!("nope"));
    harness.send(event("tag", Tag::prose(), unknown));
    assert_eq!(harness.calls().len(), 4);
    assert!(!harness.cue_dir.join("nope.wav").exists());
    // Legacy marker/end_paragraph events are no longer cue triggers.
    harness.send(event("marker", Tag::prose(), JsonMap::new()));
    harness.send(event("end_paragraph", Tag::prose(), JsonMap::new()));
    assert_eq!(harness.calls().len(), 4);
    assert!(harness.sink.fatals().is_empty());
    assert!(harness.logs.lock().unwrap().is_empty());
}

#[test]
fn cues_plays_paragraph_tone_on_end_paragraph_command() {
    let dir = temp_dir("paragraph");
    let harness = Harness::with_fake_player(&dir);
    let mut start_data = JsonMap::new();
    start_data.insert("action".to_string(), json!("start"));
    harness.send(event("session_toggle", Tag::prose(), start_data));
    harness.dispatcher.command("end-paragraph", json!({}));
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));
    let path = harness.cue_dir.join("paragraph.wav");
    assert_eq!(harness.calls(), vec![path.to_string_lossy().into_owned()]);
    let bytes = fs::read(&path).unwrap();
    let (_, _, _, _, _, frames, max_abs) = parse_wav(&bytes);
    assert_eq!(frames, 44100 * 100 / 1000);
    assert!(max_abs > 6000 && max_abs <= 6553, "max_abs={max_abs}");

    // The command lifecycle event must not double-play the paragraph tone.
    let mut command_data = JsonMap::new();
    command_data.insert("name".to_string(), json!("end-paragraph"));
    harness.send(event("command", Tag::prose(), command_data));
    assert_eq!(harness.calls().len(), 1);
}

#[test]
fn cues_plays_marker_once_for_command_message_not_command_event() {
    let dir = temp_dir("command-marker");
    let harness = Harness::with_fake_player(&dir);

    harness.dispatcher.command("marker", json!({}));
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));

    let path = harness.cue_dir.join("marker.wav");
    assert_eq!(harness.calls(), vec![path.to_string_lossy().into_owned()]);

    // A CLI marker command also emits a command event; it must not double-play.
    let mut data = JsonMap::new();
    data.insert("name".to_string(), json!("marker"));
    harness.send(event("command", Tag::prose(), data));
    assert_eq!(harness.calls().len(), 1);

    // Other plugin commands routed through the dispatcher stay silent.
    harness
        .dispatcher
        .command("type_marker", json!({"number": 1}));
    assert!(harness.dispatcher.drain(Duration::from_secs(3)));
    assert_eq!(harness.calls().len(), 1);
}

#[test]
fn cues_unknown_player_failure_swallowed() {
    let dir = temp_dir("unknown-player");
    let harness = Harness::new(&dir, vec!["/definitely/missing/sttpipe-player".to_string()]);
    let mut prose = JsonMap::new();
    prose.insert("name".to_string(), json!("prose"));
    harness.send(event("tag", Tag::prose(), prose));
    assert!(harness.cue_dir.join("prose.wav").is_file());

    // The plugin stays enabled: the next event still writes its cue and runs.
    let mut comment = JsonMap::new();
    comment.insert("name".to_string(), json!("comment"));
    harness.send(event("tag", Tag::prose(), comment));
    assert!(harness.cue_dir.join("comment.wav").is_file());
    assert!(harness.sink.fatals().is_empty());
    assert!(!harness
        .logs
        .lock()
        .unwrap()
        .iter()
        .any(|line| line.contains("disabled")));
}

#[test]
fn cues_reads_tag_cues_from_plugin_config() {
    let dir = temp_dir("tag-cues");
    let (script, player_log) = write_player(&dir);
    let cue_dir = dir.join("cues");
    let (log, _) = capture_logs();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["cues"],
        "player_cmd": [script.to_string_lossy()],
        "cue_dir": cue_dir.to_string_lossy(),
        "plugin_config": {
            "cues": {
                "tones": {
                    "note": { "freq": 600, "duration_ms": 80 }
                },
                "tag_cues": {
                    "note": "note"
                }
            }
        },
    });
    let plugin = load_plugin(&config, "cues", log.clone()).unwrap();
    let consumer = LuaConsumer::from_plugin(plugin);
    let sink = Arc::new(RecordingSink::default());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log);
    let mut data = JsonMap::new();
    data.insert("name".to_string(), json!("note"));
    dispatcher.event(event("tag", Tag::prose(), data));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    dispatcher.close();
    assert!(cue_dir.join("note.wav").is_file());
    assert_eq!(
        player_calls(&player_log),
        vec![cue_dir.join("note.wav").to_string_lossy().into_owned()]
    );
}

#[test]
fn cues_plays_command_error_event_and_cue_command() {
    let dir = temp_dir("command-error");
    let harness = Harness::with_fake_player(&dir);

    // A rejected toolkit command emits a `command_error` lifecycle event and
    // the default event map plays the error tone.
    harness.send(event("command_error", Tag::prose(), JsonMap::new()));

    // An explicit `cue` command plays the requested tone.
    harness.dispatcher.command("cue", json!({"name": "error"}));
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));

    // An unknown cue name is a silent no-op.
    harness.dispatcher.command("cue", json!({"name": "nope"}));
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));

    let error = harness
        .cue_dir
        .join("error.wav")
        .to_string_lossy()
        .into_owned();
    assert_eq!(harness.calls(), vec![error.clone(), error]);
    assert!(harness.sink.fatals().is_empty());
}

#[test]
fn cues_plays_custom_tag_command_and_event_cues() {
    let dir = temp_dir("custom-triggers");
    let (script, player_log) = write_player(&dir);
    let cue_dir = dir.join("cues");
    let (log, _) = capture_logs();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["cues"],
        "player_cmd": [script.to_string_lossy()],
        "cue_dir": cue_dir.to_string_lossy(),
        "plugin_config": {
            "cues": {
                "tones": {
                    "note": { "freq": 600, "duration_ms": 80 }
                },
                "tag_cues": {
                    "note": "note"
                },
                "command_cues": {
                    "foo": "marker"
                },
                "event_cues": {
                    "bar": "thought"
                }
            }
        },
    });
    let plugin = load_plugin(&config, "cues", log.clone()).unwrap();
    let consumer = LuaConsumer::from_plugin(plugin);
    let sink = Arc::new(RecordingSink::default());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log);

    let mut start_data = JsonMap::new();
    start_data.insert("tag".to_string(), json!("note"));
    dispatcher.event(event("session_start", Tag::new("note"), start_data));
    let mut tag_data = JsonMap::new();
    tag_data.insert("name".to_string(), json!("note"));
    dispatcher.event(event("tag", Tag::prose(), tag_data));
    dispatcher.command("foo", json!({}));
    dispatcher.event(event("bar", Tag::prose(), JsonMap::new()));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    dispatcher.close();

    let p = |name: &str| cue_dir.join(name).to_string_lossy().into_owned();
    assert_eq!(
        player_calls(&player_log),
        vec![
            p("note.wav"),
            p("note.wav"),
            p("marker.wav"),
            p("thought.wav")
        ]
    );
    assert!(cue_dir.join("note.wav").is_file());
    assert!(!cue_dir.join("bar.wav").exists());
}

#[test]
fn cues_invalid_plugin_config_fails_loading() {
    let dir = temp_dir("tag-cues-invalid");
    let (log, _) = capture_logs();
    let cases = [
        (
            json!({"tones": {"note": {"freq": 0, "duration_ms": 80}}}),
            ".freq must be a positive number",
        ),
        (
            json!({"tones": {"note": {"freq": 600, "duration_ms": 80, "wat": 1}}}),
            "unknown plugin_config.cues.tones.note key: wat",
        ),
        (
            json!({"tag_cues": {"note": "missing"}}),
            "unknown cue tone: missing",
        ),
        (
            json!({"tag_cues": {"note": {"freq": 600, "duration_ms": 80}}}),
            "plugin_config.cues.tag_cues.note must be a tone name",
        ),
        (json!({"wat": 1}), "unknown plugin_config.cues key: wat"),
    ];
    for (cues_config, expected) in cases {
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["cues"],
            "cue_dir": dir.join("cues").to_string_lossy(),
            "plugin_config": { "cues": cues_config },
        });
        let err = match load_plugin(&config, "cues", log.clone()) {
            Ok(_) => panic!("invalid cues config should fail loading: {cues_config}"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains(expected), "expected {expected:?}, got {err:?}");
    }
}

#[test]
fn cues_ignores_ops() {
    let dir = temp_dir("ops");
    let harness = Harness::with_fake_player(&dir);
    harness.dispatcher.output(OutputOp::Append {
        segment: Some(0),
        text: "x".to_string(),
    });
    assert!(harness.dispatcher.drain(Duration::from_secs(3)));
    assert!(harness.calls().is_empty());
    assert!(!harness.cue_dir.join("marker.wav").exists());

    // A marker command plays exactly one marker tone; legacy marker events do not.
    harness.dispatcher.command("marker", json!({}));
    assert!(harness.dispatcher.drain(Duration::from_secs(5)));
    assert_eq!(
        harness.calls(),
        vec![harness
            .cue_dir
            .join("marker.wav")
            .to_string_lossy()
            .into_owned()]
    );
    assert!(harness.cue_dir.join("marker.wav").is_file());
    harness.send(event("marker", Tag::prose(), JsonMap::new()));
    assert_eq!(harness.calls().len(), 1);
}

#[test]
fn cues_ignores_legacy_top_level_tag_cues() {
    let dir = temp_dir("legacy-tag-cues");
    let (script, player_log) = write_player(&dir);
    let cue_dir = dir.join("cues");
    let (log, _) = capture_logs();
    let config = json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["cues"],
        "player_cmd": [script.to_string_lossy()],
        "cue_dir": cue_dir.to_string_lossy(),
        "tag_cues": {
            "note": { "freq": 600, "duration_ms": 80 }
        },
    });
    let plugin = load_plugin(&config, "cues", log.clone()).unwrap();
    let consumer = LuaConsumer::from_plugin(plugin);
    let sink = Arc::new(RecordingSink::default());
    let dispatcher = Dispatcher::new(vec![consumer], sink, log);
    let mut data = JsonMap::new();
    data.insert("name".to_string(), json!("note"));
    dispatcher.event(event("tag", Tag::prose(), data));
    assert!(dispatcher.drain(Duration::from_secs(5)));
    dispatcher.close();
    assert!(!cue_dir.join("note.wav").exists());
    assert!(player_calls(&player_log).is_empty());
}

#[test]
fn cues_ignores_idle_tag_events_for_silent_resets() {
    let dir = temp_dir("idle-tag");
    let harness = Harness::with_fake_player(&dir);
    let mut data = JsonMap::new();
    data.insert("name".to_string(), json!("prose"));
    harness.send(event("tag", Tag::prose(), data.clone()));
    assert_eq!(harness.calls().len(), 1, "recording tag cue still plays");

    let mut stop = JsonMap::new();
    stop.insert("action".to_string(), json!("stop"));
    harness.send(event_with_state(
        "session_toggle",
        "recording",
        Tag::prose(),
        stop,
    ));
    harness.send(event_with_state(
        "session_stop",
        "idle",
        Tag::prose(),
        JsonMap::new(),
    ));
    harness.send(event_with_state("tag", "idle", Tag::prose(), data));
    assert_eq!(
        harness.calls().len(),
        1,
        "idle tag reset must not play another cue"
    );
}
