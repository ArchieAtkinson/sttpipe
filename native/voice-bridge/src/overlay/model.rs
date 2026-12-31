use crate::overlay::niri::read_niri_binds;
use serde_json::Value;
use std::collections::BTreeMap;
use voice_bridge_toolkit::config::Config;
use voice_bridge_toolkit::display::DisplayPrimitive;

pub const METER_TIME_CONSTANT_S: f32 = 0.08;
pub const METER_SNAP: f32 = 0.001;

#[derive(Debug, Clone, PartialEq)]
pub struct OverlaySnapshot {
    pub connected: bool,
    pub state: String,
    /// `None` when no tag is active (the protocol sends `null` before the first
    /// tag is set). Rendered by omitting the tag item rather than showing a
    /// placeholder.
    pub tag: Option<String>,
    pub input_level: f32,
    pub display: BTreeMap<String, DisplayPrimitive>,
}

impl OverlaySnapshot {
    pub fn offline() -> Self {
        Self {
            connected: false,
            state: "idle".to_string(),
            tag: None,
            input_level: 0.0,
            display: BTreeMap::new(),
        }
    }
}

fn level(raw: Option<&Value>) -> f32 {
    let Some(raw) = raw else {
        return 0.0;
    };
    let value = match raw {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::String(text) => match text.parse::<f64>() {
            Ok(value) => value,
            Err(_) => return 0.0,
        },
        Value::Bool(value) => {
            if *value {
                1.0
            } else {
                0.0
            }
        }
        Value::Null | Value::Array(_) | Value::Object(_) => return 0.0,
    };
    if !value.is_finite() {
        return 0.0;
    }
    value.clamp(0.0, 1.0) as f32
}

fn parse_display_items(raw: Option<&Value>) -> Option<BTreeMap<String, DisplayPrimitive>> {
    match raw {
        None | Some(Value::Null) => Some(BTreeMap::new()),
        Some(Value::Object(items)) => {
            let mut parsed = BTreeMap::new();
            for (key, value) in items {
                // Invalid individual items are skipped; one malformed plugin
                // item should not blank the rest of the panel.
                if let Ok(primitive) = DisplayPrimitive::parse(value) {
                    parsed.insert(key.clone(), primitive);
                }
            }
            Some(parsed)
        }
        Some(_) => None,
    }
}

pub fn snapshot_from_reply(reply: &Value) -> OverlaySnapshot {
    let Some(object) = reply.as_object() else {
        return OverlaySnapshot::offline();
    };
    if object.get("ok") != Some(&Value::Bool(true)) {
        return OverlaySnapshot::offline();
    }
    let state = object.get("state").and_then(Value::as_str);
    let Some(state) = state else {
        return OverlaySnapshot::offline();
    };
    if !matches!(state, "idle" | "recording") {
        return OverlaySnapshot::offline();
    }
    let tag = match object.get("tag") {
        None => return OverlaySnapshot::offline(),
        Some(Value::Null) => None,
        Some(Value::String(tag)) if tag.is_empty() => None,
        Some(Value::String(tag)) => Some(tag.clone()),
        Some(_) => return OverlaySnapshot::offline(),
    };
    let Some(display) = parse_display_items(object.get("display")) else {
        return OverlaySnapshot::offline();
    };
    OverlaySnapshot {
        connected: true,
        state: state.to_string(),
        tag,
        input_level: level(object.get("input_level")),
        display,
    }
}

/// Parses a `display` query reply (`{"ok":true,"items":{...}}`).
pub fn display_items_from_reply(reply: &Value) -> Option<BTreeMap<String, DisplayPrimitive>> {
    let object = reply.as_object()?;
    if object.get("ok") != Some(&Value::Bool(true)) {
        return None;
    }
    parse_display_items(object.get("items"))
}

pub fn effective_level(snapshot: &OverlaySnapshot) -> f32 {
    if snapshot.connected && snapshot.state == "recording" {
        snapshot.input_level.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayItem {
    State,
    Tag,
    Level,
    Keybinds,
    Plugin(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SelectedOverlayItems {
    pub items: Vec<OverlayItem>,
    pub skipped: Vec<String>,
}

fn is_plugin_key(name: &str) -> bool {
    let Some((plugin, item)) = name.split_once('.') else {
        return false;
    };
    if plugin.is_empty() || item.is_empty() || item.contains('.') {
        return false;
    }
    // Match DisplayStore's per-segment identifier limit so selectors for items
    // the store cannot publish are rejected/skipped consistently.
    if plugin.len() > 64 || item.len() > 64 {
        return false;
    }
    plugin
        .chars()
        .chain(item.chars())
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Resolves configured item names in order. Built-ins are `state`, `tag`,
/// `level` and `keybinds`; any other valid `<plugin>.<item>` name selects a
/// plugin-published item. Unknown names are returned in `skipped` so the
/// overlay can log them once at startup, and they are not rendered.
pub fn parse_overlay_items(names: &[String]) -> SelectedOverlayItems {
    let mut selected = SelectedOverlayItems::default();
    for name in names {
        match name.as_str() {
            "state" => selected.items.push(OverlayItem::State),
            "tag" => selected.items.push(OverlayItem::Tag),
            "level" => selected.items.push(OverlayItem::Level),
            "keybinds" => selected.items.push(OverlayItem::Keybinds),
            other if is_plugin_key(other) => selected
                .items
                .push(OverlayItem::Plugin(other.to_string())),
            other => selected.skipped.push(other.to_string()),
        }
    }
    selected
}

#[derive(Debug, Clone, PartialEq)]
pub enum InlineItem {
    State { text: String, style: String },
    Tag { text: String },
    Level { value: f32 },
    Plugin { key: String, primitive: DisplayPrimitive },
}

#[derive(Debug, Clone, PartialEq)]
pub enum PanelRow {
    Inline(Vec<InlineItem>),
    Keybinds(Vec<(String, String)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PanelModel {
    pub style: String,
    pub rows: Vec<PanelRow>,
}

/// Builds the panel rows from the selected items in order. Consecutive inline
/// items share a row; `keybinds` always starts its own row. Missing plugin
/// items (not currently published) and a null tag are skipped without error.
pub fn build_panel(
    snapshot: &OverlaySnapshot,
    items: &[OverlayItem],
    binds: &[(String, String)],
) -> PanelModel {
    let style = if snapshot.connected {
        snapshot.state.clone()
    } else {
        "offline".to_string()
    };
    let mut rows = Vec::new();
    let mut inline = Vec::new();
    let flush = |rows: &mut Vec<PanelRow>, inline: &mut Vec<InlineItem>| {
        if !inline.is_empty() {
            rows.push(PanelRow::Inline(std::mem::take(inline)));
        }
    };
    for item in items {
        match item {
            OverlayItem::State => inline.push(InlineItem::State {
                text: if snapshot.connected {
                    snapshot.state.to_uppercase()
                } else {
                    "OFFLINE".to_string()
                },
                style: style.clone(),
            }),
            OverlayItem::Tag => {
                if let Some(tag) = &snapshot.tag {
                    if !tag.is_empty() {
                        inline.push(InlineItem::Tag { text: tag.clone() });
                    }
                }
            }
            OverlayItem::Level => inline.push(InlineItem::Level {
                value: effective_level(snapshot),
            }),
            OverlayItem::Keybinds => {
                flush(&mut rows, &mut inline);
                rows.push(PanelRow::Keybinds(binds.to_vec()));
            }
            OverlayItem::Plugin(key) => {
                if let Some(primitive) = snapshot.display.get(key) {
                    inline.push(InlineItem::Plugin {
                        key: key.clone(),
                        primitive: primitive.clone(),
                    });
                }
            }
        }
    }
    flush(&mut rows, &mut inline);
    PanelModel { style, rows }
}

pub fn smooth_meter(current: f32, target: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        return current;
    }
    let alpha = 1.0 - (-dt / METER_TIME_CONSTANT_S).exp();
    let value = (current + (target - current) * alpha).clamp(0.0, 1.0);
    if (value - target).abs() < METER_SNAP {
        return target;
    }
    value
}

/// Resolves the `keybinds` item from the Niri config, falling back to the
/// bundled default binds when no matching bind is found.
pub fn resolve_overlay_binds(config: &Config) -> Vec<(String, String)> {
    let binds = read_niri_binds(&config.niri_config_path);
    if !binds.is_empty() {
        return binds;
    }
    voice_bridge_toolkit::config::DEFAULT_OVERLAY_BINDS
        .iter()
        .map(|(keys, label)| (keys.to_string(), label.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};
    use voice_bridge_toolkit::config::{load_config, Env};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-overlay-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(keys, label)| (keys.to_string(), label.to_string()))
            .collect()
    }

    #[test]
    fn overlay_reply_recording_and_idle() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "thought",
            "input_level": 0.5,
            "display": {}
        }));
        assert_eq!(
            snapshot,
            OverlaySnapshot {
                connected: true,
                state: "recording".to_string(),
                tag: Some("thought".to_string()),
                input_level: 0.5,
                display: BTreeMap::new(),
            }
        );

        let idle = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "comment",
            "input_level": 0.8
        }));
        assert!(idle.connected);
        assert_eq!(idle.tag.as_deref(), Some("comment"));
        assert_eq!(effective_level(&idle), 0.0);

        let custom = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "note",
            "input_level": 0.0
        }));
        assert!(custom.connected);
        assert_eq!(custom.tag.as_deref(), Some("note"));
    }

    #[test]
    fn overlay_null_tag_is_connected_and_omits_tag_item() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {}
        }));
        assert!(snapshot.connected);
        assert_eq!(snapshot.tag, None);
        let binds = pairs(&[("Mod+Alt+V", "talk")]);
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "level".to_string(),
            "keybinds".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items, &binds);
        assert_eq!(panel.style, "idle");
        assert_eq!(
            panel.rows,
            vec![
                PanelRow::Inline(vec![
                    InlineItem::State {
                        text: "IDLE".to_string(),
                        style: "idle".to_string(),
                    },
                    InlineItem::Level { value: 0.0 },
                ]),
                PanelRow::Keybinds(binds),
            ]
        );
    }

    #[test]
    fn overlay_malformed_reply_offline() {
        let replies = [
            json!(null),
            json!([]),
            json!({}),
            json!({"ok": false, "state": "recording", "tag": "prose", "input_level": 0.5}),
            json!({"state": "recording", "tag": "prose", "input_level": 0.5}),
            json!({"ok": "true", "state": "recording", "tag": "prose", "input_level": 0.5}),
            json!({"ok": true, "state": "weird", "tag": "prose", "input_level": 0.5}),
            json!({"ok": true, "state": "recording", "tag": 7, "input_level": 0.5}),
            json!({"ok": true, "state": "recording", "input_level": 0.5}),
            json!({"ok": true, "state": "recording", "tag": "prose", "display": []}),
        ];
        for reply in replies {
            assert_eq!(
                snapshot_from_reply(&reply),
                OverlaySnapshot::offline(),
                "reply: {reply}"
            );
        }
    }

    #[test]
    fn overlay_offline_panel_shows_offline_and_selected_items() {
        let snapshot = OverlaySnapshot::offline();
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "level".to_string(),
            "keybinds".to_string(),
        ])
        .items;
        let binds = pairs(&[("Mod+Alt+V", "talk")]);
        let panel = build_panel(&snapshot, &items, &binds);
        assert_eq!(panel.style, "offline");
        assert_eq!(
            panel.rows,
            vec![
                PanelRow::Inline(vec![
                    InlineItem::State {
                        text: "OFFLINE".to_string(),
                        style: "offline".to_string(),
                    },
                    InlineItem::Level { value: 0.0 },
                ]),
                PanelRow::Keybinds(binds),
            ]
        );
    }

    #[test]
    fn overlay_bad_levels_clamped_or_zeroed() {
        let cases: [(Value, f32); 7] = [
            (json!("bad"), 0.0),
            (json!("NaN"), 0.0),
            (json!("inf"), 0.0),
            (json!(-1.0), 0.0),
            (json!(2.0), 1.0),
            (json!(null), 0.0),
            (Value::String("0.5".to_string()), 0.5),
        ];
        for (raw, expected) in cases {
            let snapshot = snapshot_from_reply(&json!({
                "ok": true,
                "state": "recording",
                "tag": "prose",
                "input_level": raw
            }));
            assert_eq!(snapshot.input_level, expected, "raw: {raw}");
        }
    }

    #[test]
    fn overlay_item_selection_order_and_unknown_skipped() {
        let selected = parse_overlay_items(&[
            "tag".to_string(),
            "state".to_string(),
            "bogus".to_string(),
            "bad.name.extra".to_string(),
            "cues.active".to_string(),
            "keybinds".to_string(),
            "level".to_string(),
        ]);
        assert_eq!(
            selected.items,
            vec![
                OverlayItem::Tag,
                OverlayItem::State,
                OverlayItem::Plugin("cues.active".to_string()),
                OverlayItem::Keybinds,
                OverlayItem::Level,
            ]
        );
        assert_eq!(
            selected.skipped,
            vec!["bogus".to_string(), "bad.name.extra".to_string()]
        );

        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "thought",
            "input_level": 0.4,
            "display": {
                "cues.active": {"type": "badge", "text": "thought"},
                "cues.missing": {"type": "text", "text": "ignored"}
            }
        }));
        let binds = pairs(&[("Mod+Alt+V", "talk")]);
        let panel = build_panel(&snapshot, &selected.items, &binds);
        assert_eq!(panel.style, "recording");
        assert_eq!(
            panel.rows,
            vec![
                PanelRow::Inline(vec![
                    InlineItem::Tag {
                        text: "thought".to_string()
                    },
                    InlineItem::State {
                        text: "RECORDING".to_string(),
                        style: "recording".to_string(),
                    },
                    InlineItem::Plugin {
                        key: "cues.active".to_string(),
                        primitive: DisplayPrimitive::Badge("thought".to_string()),
                    },
                ]),
                PanelRow::Keybinds(binds.clone()),
                PanelRow::Inline(vec![InlineItem::Level { value: 0.4 }]),
            ]
        );

        // A selected plugin item that is not currently published is skipped.
        let missing = parse_overlay_items(&[
            "state".to_string(),
            "cues.missing".to_string(),
            "cues.nope".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &missing, &binds);
        assert_eq!(
            panel.rows,
            vec![PanelRow::Inline(vec![
                InlineItem::State {
                    text: "RECORDING".to_string(),
                    style: "recording".to_string(),
                },
                InlineItem::Plugin {
                    key: "cues.missing".to_string(),
                    primitive: DisplayPrimitive::Text("ignored".to_string()),
                },
            ])]
        );
    }

    #[test]
    fn overlay_oversized_plugin_selectors_are_skipped() {
        let long_plugin = format!("{}.item", "p".repeat(65));
        let long_item = format!("plugin.{}", "i".repeat(65));
        let max_plugin = format!("{}.item", "p".repeat(64));
        let max_item = format!("plugin.{}", "i".repeat(64));
        let selected = parse_overlay_items(&[
            long_plugin.clone(),
            long_item.clone(),
            max_plugin.clone(),
            max_item.clone(),
        ]);
        assert_eq!(
            selected.items,
            vec![
                OverlayItem::Plugin(max_plugin),
                OverlayItem::Plugin(max_item),
            ]
        );
        assert_eq!(selected.skipped, vec![long_plugin, long_item]);
    }

    #[test]
    fn overlay_renders_plugin_display_primitives() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {
                "demo.text": {"type": "text", "text": "hello"},
                "demo.value": {"type": "value", "value": 3},
                "demo.badge": {"type": "badge", "text": "on"},
                "demo.meter": {"type": "meter", "value": 0.25},
                "demo.bad": {"type": "meter", "value": 9}
            }
        }));
        let items = parse_overlay_items(&[
            "demo.text".to_string(),
            "demo.value".to_string(),
            "demo.badge".to_string(),
            "demo.meter".to_string(),
            "demo.bad".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items, &[]);
        assert_eq!(
            panel.rows,
            vec![PanelRow::Inline(vec![
                InlineItem::Plugin {
                    key: "demo.text".to_string(),
                    primitive: DisplayPrimitive::Text("hello".to_string()),
                },
                InlineItem::Plugin {
                    key: "demo.value".to_string(),
                    primitive: DisplayPrimitive::Value(json!(3)),
                },
                InlineItem::Plugin {
                    key: "demo.badge".to_string(),
                    primitive: DisplayPrimitive::Badge("on".to_string()),
                },
                InlineItem::Plugin {
                    key: "demo.meter".to_string(),
                    primitive: DisplayPrimitive::Meter(0.25),
                },
            ])]
        );
    }

    #[test]
    fn overlay_smooth_meter_approaches_without_overshoot() {
        let mut value = 0.0_f32;
        let mut values = Vec::new();
        for _ in 0..40 {
            value = smooth_meter(value, 0.8, 0.016);
            values.push(value);
            assert!((0.0..=0.8).contains(&value), "value: {value}");
        }
        assert!(values[0] > 0.0);
        assert!(values.windows(2).all(|pair| pair[1] >= pair[0]));
        assert_eq!(value, 0.8);
    }

    #[test]
    fn overlay_smooth_meter_decays_and_snaps() {
        let mut value = 0.6_f32;
        for _ in 0..40 {
            value = smooth_meter(value, 0.0, 0.016);
            assert!((0.0..=0.6).contains(&value), "value: {value}");
        }
        assert_eq!(value, 0.0);
        assert_eq!(smooth_meter(0.9995, 1.0, 0.016), 1.0);
        assert_eq!(smooth_meter(0.800, 0.8, 0.016), 0.8);
    }

    #[test]
    fn overlay_binds_from_niri_vs_default() {
        let dir = temp_dir("binds");
        let env = Env::from_pairs(&[("HOME", &dir.to_string_lossy())]);
        let mut config = load_config(Some(&dir.join("missing.toml")), &env).unwrap();

        config.niri_config_path = dir.join("missing.kdl");
        let defaults: Vec<(String, String)> = voice_bridge_toolkit::config::DEFAULT_OVERLAY_BINDS
            .iter()
            .map(|(keys, label)| (keys.to_string(), label.to_string()))
            .collect();
        assert_eq!(resolve_overlay_binds(&config), defaults);
        assert_eq!(
            defaults,
            pairs(&[
                ("Mod+Alt+V", "talk"),
                ("Mod+Alt+1", "prose"),
                ("Mod+Alt+2", "comment"),
                ("Mod+Alt+3", "thought"),
                ("Mod+Alt+Return", "paragraph"),
                ("Mod+Alt+M", "marker"),
            ])
        );

        let niri = dir.join("config.kdl");
        fs::write(
            &niri,
            "binds {\n    Ctrl+D { spawn \"voice-bridge\" \"session-toggle\"; }\n\
             Ctrl+M { spawn \"voice-bridge\" \"command\" \"marker\"; }\n}\n",
        )
        .unwrap();
        config.niri_config_path = niri.clone();
        assert_eq!(
            resolve_overlay_binds(&config),
            pairs(&[("Ctrl+D", "talk"), ("Ctrl+M", "marker")])
        );
    }

    #[test]
    fn overlay_fetch_without_daemon_offline() {
        let dir = temp_dir("fetch");
        let start = Instant::now();
        let snapshot = crate::overlay::client::fetch_snapshot(
            &dir.join("missing.sock"),
            Duration::from_secs(1),
        );
        assert_eq!(snapshot, OverlaySnapshot::offline());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    fn serve_once(socket: &PathBuf, status: Value, display: Value) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            // Each send_command call opens its own connection.
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    continue;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                let reply = match request["cmd"].as_str() {
                    Some("status") => status.clone(),
                    Some("display") => display.clone(),
                    other => json!({"ok": false, "error": format!("unknown command: {:?}", other)}),
                };
                writeln!(writer, "{reply}").unwrap();
                writer.flush().unwrap();
            }
        })
    }

    #[test]
    fn overlay_fetch_reads_status_and_display_and_reconnects() {
        let dir = temp_dir("reconnect");
        let socket = dir.join("vb.sock");
        let status = json!({
            "ok": true,
            "state": "recording",
            "tag": null,
            "input_level": 0.5,
            "display": {"stale.item": {"type": "text", "text": "old"}}
        });
        let display = json!({
            "ok": true,
            "items": {"cues.active": {"type": "badge", "text": "prose"}}
        });
        let server = serve_once(&socket, status, display);
        let snapshot = crate::overlay::client::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert!(snapshot.connected);
        assert_eq!(snapshot.tag, None);
        assert_eq!(snapshot.input_level, 0.5);
        assert_eq!(
            snapshot.display.get("cues.active"),
            Some(&DisplayPrimitive::Badge("prose".to_string()))
        );
        assert!(!snapshot.display.contains_key("stale.item"));

        // Daemon gone: offline rather than stale data.
        let offline = crate::overlay::client::fetch_snapshot(&socket, Duration::from_secs(1));
        assert_eq!(offline, OverlaySnapshot::offline());

        // Daemon returns: next poll reconnects.
        fs::remove_file(&socket).unwrap();
        let status = json!({
            "ok": true,
            "state": "idle",
            "tag": "thought",
            "input_level": 0.0,
            "display": {}
        });
        let display = json!({"ok": true, "items": {}});
        let server = serve_once(&socket, status, display);
        let snapshot = crate::overlay::client::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert!(snapshot.connected);
        assert_eq!(snapshot.tag.as_deref(), Some("thought"));
    }

    #[test]
    fn overlay_fetch_malformed_display_is_offline_then_reconnects() {
        let dir = temp_dir("malformed-display");
        let socket = dir.join("vb.sock");
        let status = json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.4,
            "display": {}
        });
        let malformed_display = json!({"ok": false, "error": "bad display reply"});
        let server = serve_once(&socket, status.clone(), malformed_display);
        let snapshot = crate::overlay::client::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert_eq!(snapshot, OverlaySnapshot::offline());

        // A later poll against a healthy daemon recovers.
        fs::remove_file(&socket).unwrap();
        let valid_display = json!({
            "ok": true,
            "items": {"cues.active": {"type": "badge", "text": "prose"}}
        });
        let server = serve_once(&socket, status, valid_display);
        let snapshot = crate::overlay::client::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert!(snapshot.connected);
        assert_eq!(
            snapshot.display.get("cues.active"),
            Some(&DisplayPrimitive::Badge("prose".to_string()))
        );
    }

    #[test]
    fn overlay_fetch_sequential_polls() {
        // Guard that the fetch helper does not retain a connection across polls:
        // two sequential calls against a server accepting two connections work.
        let dir = temp_dir("sequential");
        let socket = dir.join("vb.sock");
        let status = json!({"ok": true, "state": "idle", "tag": null, "input_level": 0.0});
        let display = json!({"ok": true, "items": {}});
        let first = serve_once(&socket, status.clone(), display.clone());
        let _ = crate::overlay::client::fetch_snapshot(&socket, Duration::from_secs(1));
        first.join().unwrap();
        fs::remove_file(&socket).unwrap();
        let second = serve_once(&socket, status, display);
        let snapshot = crate::overlay::client::fetch_snapshot(&socket, Duration::from_secs(1));
        second.join().unwrap();
        assert!(snapshot.connected);
    }
}
