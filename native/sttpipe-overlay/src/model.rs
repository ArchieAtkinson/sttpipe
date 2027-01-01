use serde_json::Value;
use std::collections::BTreeMap;
use sttpipe_protocol::display::DisplayPrimitive;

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
    let tentative = object
        .get("tentative")
        .and_then(Value::as_str)
        .unwrap_or("");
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
            other if is_plugin_key(other) => {
                selected.items.push(OverlayItem::Plugin(other.to_string()))
            }
            other => selected.skipped.push(other.to_string()),
        }
    }
    selected
}

#[derive(Debug, Clone, PartialEq)]
pub enum InlineItem {
    State {
        text: String,
        style: String,
    },
    Tag {
        text: String,
    },
    Plugin {
        key: String,
        primitive: DisplayPrimitive,
    },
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
    let has_draft = panel.draft.as_ref().is_some_and(|draft| !draft.is_empty());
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
    // The draft card follows the daemon status rather than the configured item
    // list, so a live `output_mode` toggle shows it without reconfiguring. The
    // `draft` item name stays accepted as a no-op for compatibility.
    let draft = snapshot
        .draft
        .as_ref()
        .filter(|view| !view.is_empty())
        .cloned();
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
            OverlayItem::Draft => {}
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

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
