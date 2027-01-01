use serde_json::Value;
use std::collections::BTreeMap;
use sttpipe_toolkit::display::DisplayPrimitive;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct DraftView {
    pub text: String,
    pub preview: String,
    pub tentative: String,
}

impl DraftView {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.preview.trim().is_empty()
            && self.tentative.trim().is_empty()
    }
}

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
    pub draft: Option<DraftView>,
    pub error: Option<String>,
}

impl OverlaySnapshot {
    pub fn offline() -> Self {
        Self {
            connected: false,
            state: "idle".to_string(),
            tag: None,
            input_level: 0.0,
            display: BTreeMap::new(),
            draft: None,
            error: None,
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
        draft: parse_draft(object.get("draft")),
        error: object
            .get("error")
            .and_then(Value::as_str)
            .filter(|message| !message.is_empty())
            .map(str::to_string),
    }
}

fn parse_draft(raw: Option<&Value>) -> Option<DraftView> {
    let object = raw?.as_object()?;
    let text = object.get("text")?.as_str()?;
    let preview = object.get("preview").and_then(Value::as_str).unwrap_or("");
    let tentative = object.get("tentative").and_then(Value::as_str).unwrap_or("");
    Some(DraftView {
        text: text.to_string(),
        preview: preview.to_string(),
        tentative: tentative.to_string(),
    })
}

/// Parses a `display` query reply (`{"ok":true,"items":{...}}`).
pub fn display_items_from_reply(reply: &Value) -> Option<BTreeMap<String, DisplayPrimitive>> {
    let object = reply.as_object()?;
    if object.get("ok") != Some(&Value::Bool(true)) {
        return None;
    }
    parse_display_items(object.get("items"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayItem {
    State,
    Tag,
    Draft,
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

/// Resolves configured item names in order. Built-ins are `state`, `tag` and
/// `draft`; any other valid `<plugin>.<item>` name selects a plugin-published item.
/// Unknown names are returned in `skipped` so the overlay can log them once at
/// startup, and they are not rendered.
pub fn parse_overlay_items(names: &[String]) -> SelectedOverlayItems {
    let mut selected = SelectedOverlayItems::default();
    for name in names {
        match name.as_str() {
            "state" => selected.items.push(OverlayItem::State),
            "tag" => selected.items.push(OverlayItem::Tag),
            "draft" => selected.items.push(OverlayItem::Draft),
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
    Plugin { key: String, primitive: DisplayPrimitive },
}

#[derive(Debug, Clone, PartialEq)]
pub struct PanelModel {
    pub style: String,
    pub items: Vec<InlineItem>,
    pub draft: Option<DraftView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayForm {
    Dot,
    Pill,
}

/// Chooses the physical form of the overlay handle. The overlay collapses to a
/// dot only when the daemon is connected and idle with no held error and no
/// non-empty draft; offline, active, error and draft states keep the pill so
/// they remain visible.
pub fn overlay_form(snapshot: &OverlaySnapshot, panel: &PanelModel) -> OverlayForm {
    let has_draft = panel
        .draft
        .as_ref()
        .is_some_and(|draft| !draft.is_empty());
    if !snapshot.connected || snapshot.state != "idle" || snapshot.error.is_some() || has_draft {
        return OverlayForm::Pill;
    }
    OverlayForm::Dot
}

fn state_label(connected: bool, state: &str, has_error: bool) -> &'static str {
    if !connected {
        return "OFF";
    }
    if has_error {
        return "ERR";
    }
    match state {
        "recording" => "REC",
        _ => "IDLE",
    }
}

/// Builds the single panel row from the selected items in order. Missing
/// plugin items (not currently published) and a null tag are skipped without
/// error.
pub fn build_panel(snapshot: &OverlaySnapshot, items: &[OverlayItem]) -> PanelModel {
    let style = if snapshot.connected {
        snapshot.state.clone()
    } else {
        "offline".to_string()
    };
    let idle_pill = snapshot.connected
        && snapshot.state == "idle"
        && (snapshot.error.is_some()
            || snapshot
                .draft
                .as_ref()
                .is_some_and(|draft| !draft.is_empty()));
    let mut row = Vec::new();
    let mut draft = None;
    for item in items {
        match item {
            OverlayItem::State => {
                let label = state_label(
                    snapshot.connected,
                    &snapshot.state,
                    snapshot.error.is_some(),
                );
                let text = if idle_pill && label == "IDLE" {
                    String::new()
                } else {
                    label.to_string()
                };
                row.push(InlineItem::State {
                    text,
                    style: style.clone(),
                });
            }
            OverlayItem::Tag => {
                if !idle_pill {
                    if let Some(tag) = &snapshot.tag {
                        if !tag.is_empty() {
                            row.push(InlineItem::Tag { text: tag.clone() });
                        }
                    }
                }
            }
            OverlayItem::Draft => {
                if let Some(view) = &snapshot.draft {
                    if !view.is_empty() {
                        draft = Some(view.clone());
                    }
                }
            }
            OverlayItem::Plugin(key) => {
                if let Some(primitive) = snapshot.display.get(key) {
                    row.push(InlineItem::Plugin {
                        key: key.clone(),
                        primitive: primitive.clone(),
                    });
                }
            }
        }
    }
    PanelModel {
        style,
        items: row,
        draft,
    }
}

/// Resolves the `keybinds` item from the Niri config, falling back to the
/// bundled default binds when no matching bind is found.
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

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-overlay-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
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
                draft: None,
                error: None,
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
        let items = parse_overlay_items(&["state".to_string(), "tag".to_string()]).items;
        let panel = build_panel(&snapshot, &items);
        assert_eq!(panel.style, "idle");
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "IDLE".to_string(),
                style: "idle".to_string(),
            }]
        );
    }

    #[test]
    fn overlay_error_shows_err_in_idle_and_recording() {
        let items = parse_overlay_items(&["state".to_string()]).items;
        for (state, style) in [("idle", "idle"), ("recording", "recording")] {
            let snapshot = snapshot_from_reply(&json!({
                "ok": true,
                "state": state,
                "tag": null,
                "input_level": 0.0,
                "display": {},
                "error": "no mic"
            }));
            assert!(snapshot.connected);
            assert_eq!(snapshot.error.as_deref(), Some("no mic"));
            let panel = build_panel(&snapshot, &items);
            assert_eq!(
                panel.items,
                vec![InlineItem::State {
                    text: "ERR".to_string(),
                    style: style.to_string(),
                }]
            );
            // An idle error stays visible as a pill instead of collapsing to a dot.
            assert_eq!(overlay_form(&snapshot, &panel), OverlayForm::Pill);
        }
    }

    #[test]
    fn overlay_offline_stays_off_even_with_error() {
        let snapshot = OverlaySnapshot::offline();
        let panel = build_panel(
            &snapshot,
            &parse_overlay_items(&["state".to_string()]).items,
        );
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "OFF".to_string(),
                style: "offline".to_string(),
            }]
        );
        assert_eq!(state_label(false, "recording", true), "OFF");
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
    fn overlay_offline_panel_shows_off_and_selected_items() {
        let snapshot = OverlaySnapshot::offline();
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "silence.speaking".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items);
        assert_eq!(panel.style, "offline");
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "OFF".to_string(),
                style: "offline".to_string(),
            }]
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
            ]
        );
        assert_eq!(
            selected.skipped,
            vec![
                "bogus".to_string(),
                "bad.name.extra".to_string(),
                "keybinds".to_string(),
                "level".to_string(),
            ]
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
        let panel = build_panel(&snapshot, &selected.items);
        assert_eq!(panel.style, "recording");
        assert_eq!(
            panel.items,
            vec![
                InlineItem::Tag {
                    text: "thought".to_string()
                },
                InlineItem::State {
                    text: "REC".to_string(),
                    style: "recording".to_string(),
                },
                InlineItem::Plugin {
                    key: "cues.active".to_string(),
                    primitive: DisplayPrimitive::Badge("thought".to_string()),
                },
            ]
        );

        // A selected plugin item that is not currently published is skipped.
        let missing = parse_overlay_items(&[
            "state".to_string(),
            "cues.missing".to_string(),
            "cues.nope".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &missing);
        assert_eq!(
            panel.items,
            vec![
                InlineItem::State {
                    text: "REC".to_string(),
                    style: "recording".to_string(),
                },
                InlineItem::Plugin {
                    key: "cues.missing".to_string(),
                    primitive: DisplayPrimitive::Text("ignored".to_string()),
                },
            ]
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
                "demo.light": {"type": "light", "on": true},
                "demo.bad": {"type": "meter", "value": 9}
            }
        }));
        let items = parse_overlay_items(&[
            "demo.text".to_string(),
            "demo.value".to_string(),
            "demo.badge".to_string(),
            "demo.meter".to_string(),
            "demo.light".to_string(),
            "demo.bad".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items);
        assert_eq!(
            panel.items,
            vec![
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
                InlineItem::Plugin {
                    key: "demo.light".to_string(),
                    primitive: DisplayPrimitive::Light(true),
                },
            ]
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

    #[test]
    fn overlay_parses_draft_status_field() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.2,
            "display": {},
            "draft": {"text": "hello ", "preview": "world", "tentative": " again"}
        }));
        assert_eq!(
            snapshot.draft,
            Some(DraftView {
                text: "hello ".to_string(),
                preview: "world".to_string(),
                tentative: " again".to_string(),
            })
        );
        let empty = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": ""}
        }));
        assert_eq!(empty.draft, Some(DraftView::default()));
        let without_field = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {}
        }));
        assert_eq!(without_field.draft, None);
        let malformed = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": 3}
        }));
        assert_eq!(malformed.draft, None);
    }

    #[test]
    fn overlay_draft_item_is_selected_and_skipped_when_empty() {
        let selected = parse_overlay_items(&[
            "state".to_string(),
            "draft".to_string(),
            "tag".to_string(),
        ]);
        assert_eq!(
            selected.items,
            vec![OverlayItem::State, OverlayItem::Draft, OverlayItem::Tag]
        );
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.1,
            "display": {},
            "draft": {"text": "draft text ", "preview": "still speaking", "tentative": " more"}
        }));
        let panel = build_panel(&snapshot, &selected.items);
        assert_eq!(
            panel.draft,
            Some(DraftView {
                text: "draft text ".to_string(),
                preview: "still speaking".to_string(),
                tentative: " more".to_string(),
            })
        );
        assert!(panel
            .items
            .iter()
            .all(|item| !matches!(item, InlineItem::Tag { text } if text == "draft")));

        let without_item = build_panel(
            &snapshot,
            &parse_overlay_items(&["state".to_string(), "tag".to_string()]).items,
        );
        assert_eq!(without_item.draft, None);

        let empty = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": ""}
        }));
        assert_eq!(build_panel(&empty, &selected.items).draft, None);

        let empty_recording = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": "", "tentative": " "}
        }));
        assert_eq!(build_panel(&empty_recording, &selected.items).draft, None);
    }

    #[test]
    fn overlay_form_selects_dot_only_when_connected_idle_without_error_or_draft() {
        let state_only = parse_overlay_items(&["state".to_string()]).items;
        let with_tag = parse_overlay_items(&["state".to_string(), "tag".to_string()]).items;
        let with_draft = parse_overlay_items(&["state".to_string(), "draft".to_string()]).items;

        let idle = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {}
        }));
        let panel = build_panel(&idle, &state_only);
        assert_eq!(overlay_form(&idle, &panel), OverlayForm::Dot);

        let offline = OverlaySnapshot::offline();
        let panel = build_panel(&offline, &state_only);
        assert_eq!(overlay_form(&offline, &panel), OverlayForm::Pill);

        let recording = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": null,
            "input_level": 0.2,
            "display": {}
        }));
        let panel = build_panel(&recording, &state_only);
        assert_eq!(overlay_form(&recording, &panel), OverlayForm::Pill);

        // Tags and display items no longer force the idle pill open.
        let idle_tag = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {}
        }));
        let panel = build_panel(&idle_tag, &with_tag);
        assert_eq!(overlay_form(&idle_tag, &panel), OverlayForm::Dot);

        let idle_display = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {"demo.text": {"type": "text", "text": "hi"}}
        }));
        let with_display = parse_overlay_items(&[
            "state".to_string(),
            "demo.text".to_string(),
        ])
        .items;
        let panel = build_panel(&idle_display, &with_display);
        assert_eq!(overlay_form(&idle_display, &panel), OverlayForm::Dot);

        let idle_error = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "error": "no mic"
        }));
        let panel = build_panel(&idle_error, &state_only);
        assert_eq!(overlay_form(&idle_error, &panel), OverlayForm::Pill);

        let idle_draft = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "hello", "preview": ""}
        }));
        let panel = build_panel(&idle_draft, &with_draft);
        assert_eq!(overlay_form(&idle_draft, &panel), OverlayForm::Pill);

        let empty_draft = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": ""}
        }));
        let panel = build_panel(&empty_draft, &with_draft);
        assert_eq!(overlay_form(&empty_draft, &panel), OverlayForm::Dot);
    }

    #[test]
    fn overlay_idle_pill_suppresses_tag_and_idle_text() {
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "draft".to_string(),
        ])
        .items;

        let idle_draft = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "hello", "preview": ""}
        }));
        let panel = build_panel(&idle_draft, &items);
        assert!(panel.draft.is_some());
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: String::new(),
                style: "idle".to_string(),
            }]
        );
        assert!(panel
            .items
            .iter()
            .all(|item| !matches!(item, InlineItem::Tag { .. })));
        assert_eq!(overlay_form(&idle_draft, &panel), OverlayForm::Pill);

        let idle_error = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "error": "no mic"
        }));
        let panel = build_panel(&idle_error, &items);
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "ERR".to_string(),
                style: "idle".to_string(),
            }]
        );
        assert_eq!(overlay_form(&idle_error, &panel), OverlayForm::Pill);

        let idle_tag = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {}
        }));
        let panel = build_panel(&idle_tag, &items);
        assert_eq!(
            panel.items,
            vec![
                InlineItem::State {
                    text: "IDLE".to_string(),
                    style: "idle".to_string(),
                },
                InlineItem::Tag {
                    text: "prose".to_string(),
                },
            ]
        );
    }
}
