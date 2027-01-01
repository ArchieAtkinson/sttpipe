use serde::Deserialize;

use crate::keybinds::is_standard_keybind;

pub const KEY_HIGHLIGHT_MS: u64 = 450;

#[derive(Debug, Clone)]
pub struct Scenario {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_ms: u64,
    pub editor: EditorStart,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone)]
pub struct EditorStart {
    pub filename: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Idle,
    Recording,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DraftZone {
    Preview,
    Tentative,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DraftState {
    pub text: String,
    pub preview: String,
    pub tentative: String,
}

impl DraftState {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
            && self.preview.trim().is_empty()
            && self.tentative.trim().is_empty()
    }
}

#[derive(Debug, Clone)]
pub enum Event {
    Type {
        at_ms: u64,
        over_ms: u64,
        text: String,
        key: Option<String>,
    },
    Tag {
        at_ms: u64,
        tag: String,
        key: Option<String>,
    },
    State {
        at_ms: u64,
        state: RunState,
        key: Option<String>,
    },
    DraftType {
        at_ms: u64,
        over_ms: u64,
        text: String,
        zone: DraftZone,
    },
    DraftCommit {
        at_ms: u64,
        suffix: String,
        key: Option<String>,
    },
    DraftAccept {
        at_ms: u64,
        key: Option<String>,
    },
    Speaking {
        at_ms: u64,
        on: bool,
    },
    Level {
        at_ms: u64,
        level: f32,
    },
}

impl Event {
    fn at_ms(&self) -> u64 {
        match self {
            Event::Type { at_ms, .. }
            | Event::Tag { at_ms, .. }
            | Event::State { at_ms, .. }
            | Event::DraftType { at_ms, .. }
            | Event::DraftCommit { at_ms, .. }
            | Event::DraftAccept { at_ms, .. }
            | Event::Speaking { at_ms, .. }
            | Event::Level { at_ms, .. } => *at_ms,
        }
    }

    fn key(&self) -> Option<&str> {
        match self {
            Event::Type { key, .. }
            | Event::Tag { key, .. }
            | Event::State { key, .. }
            | Event::DraftCommit { key, .. }
            | Event::DraftAccept { key, .. } => key.as_deref(),
            Event::DraftType { .. } | Event::Speaking { .. } | Event::Level { .. } => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawScenario {
    width: u32,
    height: u32,
    fps: u32,
    duration_ms: u64,
    editor: RawEditorStart,
    #[serde(default)]
    events: Vec<RawEvent>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEditorStart {
    filename: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawRunState {
    Idle,
    Recording,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RawDraftZone {
    Preview,
    Tentative,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEvent {
    kind: String,
    at_ms: u64,
    over_ms: Option<u64>,
    text: Option<String>,
    tag: Option<String>,
    state: Option<RawRunState>,
    level: Option<f32>,
    key: Option<String>,
    suffix: Option<String>,
    zone: Option<RawDraftZone>,
    on: Option<bool>,
}

/// The editor and overlay inputs at one point in a demo timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct DemoState {
    pub text: String,
    pub tag: Option<String>,
    pub recording: bool,
    pub level: f32,
    pub draft: DraftState,
    pub speaking: bool,
    pub pressed_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Timeline {
    scenario: Scenario,
    levels: Vec<(u64, f32)>,
    uses_draft: bool,
}

impl Timeline {
    pub fn from_json(json: &str) -> Result<Self, String> {
        let raw: RawScenario =
            serde_json::from_str(json).map_err(|error| format!("invalid scenario: {error}"))?;
        let events = raw
            .events
            .into_iter()
            .map(RawEvent::into_event)
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(Scenario {
            width: raw.width,
            height: raw.height,
            fps: raw.fps,
            duration_ms: raw.duration_ms,
            editor: EditorStart {
                filename: raw.editor.filename,
                text: raw.editor.text,
            },
            events,
        })
    }

    pub fn new(scenario: Scenario) -> Result<Self, String> {
        validate(&scenario)?;
        let levels = scenario
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Level { at_ms, level } => Some((*at_ms, *level)),
                _ => None,
            })
            .collect();
        let uses_draft = scenario.events.iter().any(|event| {
            matches!(
                event,
                Event::DraftType { .. } | Event::DraftCommit { .. } | Event::DraftAccept { .. }
            )
        });
        Ok(Self {
            scenario,
            levels,
            uses_draft,
        })
    }

    pub fn with_dimensions(
        mut self,
        width: Option<u32>,
        height: Option<u32>,
    ) -> Result<Self, String> {
        if let Some(width) = width {
            self.scenario.width = width;
        }
        if let Some(height) = height {
            self.scenario.height = height;
        }
        validate(&self.scenario)?;
        Ok(self)
    }

    pub fn scenario(&self) -> &Scenario {
        &self.scenario
    }

    pub fn uses_draft(&self) -> bool {
        self.uses_draft
    }

    pub fn frame_count(&self) -> usize {
        let total = self.scenario.duration_ms as u128 * self.scenario.fps as u128;
        total.div_ceil(1000) as usize
    }

    pub fn frame_time_ms(&self, frame: usize) -> u64 {
        frame as u64 * 1000 / self.scenario.fps as u64
    }

    pub fn state_at(&self, time_ms: u64) -> DemoState {
        let mut text = self.scenario.editor.text.clone();
        let mut recording = false;
        let mut tag = None;
        let mut draft = DraftState::default();
        let mut speaking = false;
        let mut pressed_key = None;

        for event in &self.scenario.events {
            let at_ms = event.at_ms();
            if let Some(key) = event.key() {
                if time_ms >= at_ms && time_ms < at_ms.saturating_add(KEY_HIGHLIGHT_MS) {
                    pressed_key = Some(key.to_string());
                }
            }
            if time_ms < at_ms {
                continue;
            }
            match event {
                Event::Type {
                    at_ms,
                    over_ms,
                    text: typed,
                    ..
                } => {
                    text.push_str(&typed_prefix(typed, *at_ms, *over_ms, time_ms));
                }
                Event::Tag { tag: value, .. } => {
                    tag = Some(value.clone());
                }
                Event::State { state, .. } => {
                    recording = *state == RunState::Recording;
                }
                Event::DraftType {
                    at_ms,
                    over_ms,
                    text: typed,
                    zone,
                } => {
                    let prefix = typed_prefix(typed, *at_ms, *over_ms, time_ms);
                    match zone {
                        DraftZone::Preview => draft.preview.push_str(&prefix),
                        DraftZone::Tentative => draft.tentative.push_str(&prefix),
                    }
                }
                Event::DraftCommit { suffix, .. } => {
                    let preview = std::mem::take(&mut draft.preview);
                    append_draft_run(&mut draft.text, &preview);
                    let tentative = std::mem::take(&mut draft.tentative);
                    append_draft_run(&mut draft.text, &tentative);
                    draft.text.push_str(suffix);
                }
                Event::Speaking { on, .. } => {
                    speaking = *on;
                }
                Event::DraftAccept { .. } => {
                    let parts = [
                        std::mem::take(&mut draft.text),
                        std::mem::take(&mut draft.preview),
                        std::mem::take(&mut draft.tentative),
                    ];
                    for part in &parts {
                        append_draft_run(&mut text, part);
                    }
                    draft = DraftState::default();
                }
                Event::Level { .. } => {}
            }
        }

        DemoState {
            text,
            tag,
            recording,
            level: self.level_at(time_ms),
            draft,
            speaking,
            pressed_key,
        }
    }

    fn level_at(&self, time_ms: u64) -> f32 {
        let Some(&(first_at, first_level)) = self.levels.first() else {
            return 0.0;
        };
        if time_ms <= first_at {
            return first_level;
        }
        for pair in self.levels.windows(2) {
            let (from_at, from_level) = pair[0];
            let (to_at, to_level) = pair[1];
            if time_ms < to_at {
                if to_at == from_at {
                    return to_level;
                }
                let progress = (time_ms - from_at) as f32 / (to_at - from_at) as f32;
                return from_level + (to_level - from_level) * progress;
            }
        }
        self.levels.last().map_or(0.0, |&(_, level)| level)
    }
}

/// Mirrors the boundary space the overlay and daemon insert between draft runs
/// when neither side already has whitespace.
fn append_draft_run(target: &mut String, part: &str) {
    if part.is_empty() {
        return;
    }
    if let (Some(previous), Some(next)) = (target.chars().last(), part.chars().next()) {
        if !previous.is_whitespace() && !next.is_whitespace() {
            target.push(' ');
        }
    }
    target.push_str(part);
}

fn typed_prefix(text: &str, at_ms: u64, over_ms: u64, time_ms: u64) -> String {
    let chars = text.chars();
    let count = chars.clone().count();
    let shown = if time_ms >= at_ms + over_ms {
        count
    } else {
        let elapsed = time_ms.saturating_sub(at_ms);
        (elapsed as u128 * count as u128 / over_ms as u128) as usize
    };
    chars.take(shown).collect()
}

fn unexpected(at_ms: u64, kind: &str, fields: &[(&str, bool)]) -> Result<(), String> {
    if let Some((name, _)) = fields.iter().find(|(_, present)| *present) {
        Err(format!(
            "invalid scenario: {kind} event at {at_ms} ms has an unexpected field `{name}`"
        ))
    } else {
        Ok(())
    }
}

impl RawEvent {
    fn into_event(self) -> Result<Event, String> {
        let RawEvent {
            kind,
            at_ms,
            over_ms,
            text,
            tag,
            state,
            level,
            key,
            suffix,
            zone,
            on,
        } = self;
        match kind.as_str() {
            "type" => {
                unexpected(
                    at_ms,
                    "type",
                    &[
                        ("tag", tag.is_some()),
                        ("state", state.is_some()),
                        ("level", level.is_some()),
                        ("suffix", suffix.is_some()),
                        ("zone", zone.is_some()),
                        ("on", on.is_some()),
                    ],
                )?;
                let over_ms = over_ms.ok_or_else(|| {
                    format!("invalid scenario: type event at {at_ms} ms is missing over_ms")
                })?;
                let text = text.ok_or_else(|| {
                    format!("invalid scenario: type event at {at_ms} ms is missing text")
                })?;
                Ok(Event::Type {
                    at_ms,
                    over_ms,
                    text,
                    key,
                })
            }
            "tag" => {
                unexpected(
                    at_ms,
                    "tag",
                    &[
                        ("over_ms", over_ms.is_some()),
                        ("text", text.is_some()),
                        ("state", state.is_some()),
                        ("level", level.is_some()),
                        ("suffix", suffix.is_some()),
                        ("zone", zone.is_some()),
                        ("on", on.is_some()),
                    ],
                )?;
                let tag = tag.ok_or_else(|| {
                    format!("invalid scenario: tag event at {at_ms} ms is missing tag")
                })?;
                Ok(Event::Tag { at_ms, tag, key })
            }
            "state" => {
                unexpected(
                    at_ms,
                    "state",
                    &[
                        ("over_ms", over_ms.is_some()),
                        ("text", text.is_some()),
                        ("tag", tag.is_some()),
                        ("level", level.is_some()),
                        ("suffix", suffix.is_some()),
                        ("zone", zone.is_some()),
                        ("on", on.is_some()),
                    ],
                )?;
                let state = state.ok_or_else(|| {
                    format!("invalid scenario: state event at {at_ms} ms is missing state")
                })?;
                Ok(Event::State {
                    at_ms,
                    state: match state {
                        RawRunState::Idle => RunState::Idle,
                        RawRunState::Recording => RunState::Recording,
                    },
                    key,
                })
            }
            "level" => {
                unexpected(
                    at_ms,
                    "level",
                    &[
                        ("over_ms", over_ms.is_some()),
                        ("text", text.is_some()),
                        ("tag", tag.is_some()),
                        ("state", state.is_some()),
                        ("key", key.is_some()),
                        ("suffix", suffix.is_some()),
                        ("zone", zone.is_some()),
                        ("on", on.is_some()),
                    ],
                )?;
                let level = level.ok_or_else(|| {
                    format!("invalid scenario: level event at {at_ms} ms is missing level")
                })?;
                Ok(Event::Level { at_ms, level })
            }
            "draft_type" => {
                unexpected(
                    at_ms,
                    "draft_type",
                    &[
                        ("tag", tag.is_some()),
                        ("state", state.is_some()),
                        ("level", level.is_some()),
                        ("key", key.is_some()),
                        ("suffix", suffix.is_some()),
                        ("on", on.is_some()),
                    ],
                )?;
                let over_ms = over_ms.ok_or_else(|| {
                    format!("invalid scenario: draft_type event at {at_ms} ms is missing over_ms")
                })?;
                let text = text.ok_or_else(|| {
                    format!("invalid scenario: draft_type event at {at_ms} ms is missing text")
                })?;
                let zone = zone.ok_or_else(|| {
                    format!("invalid scenario: draft_type event at {at_ms} ms is missing zone")
                })?;
                Ok(Event::DraftType {
                    at_ms,
                    over_ms,
                    text,
                    zone: match zone {
                        RawDraftZone::Preview => DraftZone::Preview,
                        RawDraftZone::Tentative => DraftZone::Tentative,
                    },
                })
            }
            "draft_commit" => {
                unexpected(
                    at_ms,
                    "draft_commit",
                    &[
                        ("over_ms", over_ms.is_some()),
                        ("text", text.is_some()),
                        ("tag", tag.is_some()),
                        ("state", state.is_some()),
                        ("level", level.is_some()),
                        ("zone", zone.is_some()),
                        ("on", on.is_some()),
                    ],
                )?;
                Ok(Event::DraftCommit {
                    at_ms,
                    suffix: suffix.unwrap_or_default(),
                    key,
                })
            }
            "draft_accept" => {
                unexpected(
                    at_ms,
                    "draft_accept",
                    &[
                        ("over_ms", over_ms.is_some()),
                        ("text", text.is_some()),
                        ("tag", tag.is_some()),
                        ("state", state.is_some()),
                        ("level", level.is_some()),
                        ("suffix", suffix.is_some()),
                        ("zone", zone.is_some()),
                        ("on", on.is_some()),
                    ],
                )?;
                Ok(Event::DraftAccept { at_ms, key })
            }
            "speaking" => {
                unexpected(
                    at_ms,
                    "speaking",
                    &[
                        ("over_ms", over_ms.is_some()),
                        ("text", text.is_some()),
                        ("tag", tag.is_some()),
                        ("state", state.is_some()),
                        ("level", level.is_some()),
                        ("key", key.is_some()),
                        ("suffix", suffix.is_some()),
                        ("zone", zone.is_some()),
                    ],
                )?;
                let on = on.ok_or_else(|| {
                    format!("invalid scenario: speaking event at {at_ms} ms is missing on")
                })?;
                Ok(Event::Speaking { at_ms, on })
            }
            other => Err(format!(
                "invalid scenario: unknown event kind `{other}` at {at_ms} ms"
            )),
        }
    }
}

fn validate(scenario: &Scenario) -> Result<(), String> {
    if scenario.width == 0 || scenario.height == 0 {
        return Err("width and height must be positive".to_string());
    }
    if scenario.fps == 0 || scenario.fps > 60 {
        return Err("fps must be between 1 and 60".to_string());
    }
    if scenario.duration_ms == 0 {
        return Err("duration_ms must be positive".to_string());
    }
    let frames = scenario.duration_ms as u128 * scenario.fps as u128;
    if frames.div_ceil(1000) > 10_000 {
        return Err("scenario is too long: more than 10000 frames".to_string());
    }

    let mut previous_at = None;
    let mut typing_until = 0_u64;
    for event in &scenario.events {
        let at = event.at_ms();
        if at >= scenario.duration_ms {
            return Err(format!(
                "event at {at} ms is outside the {} ms duration",
                scenario.duration_ms
            ));
        }
        if let Some(previous) = previous_at {
            if at < previous {
                return Err(format!(
                    "events must be in time order: {at} ms comes after {previous} ms"
                ));
            }
        }
        previous_at = Some(at);

        if let Some(key) = event.key() {
            if !is_standard_keybind(key) {
                return Err(format!(
                    "unknown keybind `{key}` at {at} ms; expected one of Mod+1, Mod+2, Mod+3, Mod+A, Mod+Return or Mod+M"
                ));
            }
        }

        match event {
            Event::Type {
                over_ms,
                text,
                at_ms,
                ..
            }
            | Event::DraftType {
                over_ms,
                text,
                at_ms,
                ..
            } => {
                let kind = if matches!(event, Event::Type { .. }) {
                    "type"
                } else {
                    "draft_type"
                };
                validate_typing(
                    kind,
                    *at_ms,
                    *over_ms,
                    text,
                    &mut typing_until,
                    scenario.duration_ms,
                )?;
            }
            Event::DraftCommit { at_ms, .. } | Event::DraftAccept { at_ms, .. } => {
                if *at_ms < typing_until {
                    return Err(format!(
                        "draft event at {at_ms} ms overlaps typing that ends at {typing_until} ms"
                    ));
                }
            }
            Event::Tag { at_ms, tag, .. } => {
                if tag.is_empty() {
                    return Err(format!("tag event at {at_ms} ms has an empty tag"));
                }
            }
            Event::Level { at_ms, level } => {
                if !level.is_finite() || !(0.0..=1.0).contains(level) {
                    return Err(format!("level at {at_ms} ms must be between 0 and 1"));
                }
            }
            Event::State { .. } | Event::Speaking { .. } => {}
        }
    }
    Ok(())
}

fn validate_typing(
    kind: &str,
    at_ms: u64,
    over_ms: u64,
    text: &str,
    typing_until: &mut u64,
    duration_ms: u64,
) -> Result<(), String> {
    if text.is_empty() {
        return Err(format!("{kind} event at {at_ms} ms has no text"));
    }
    if over_ms == 0 {
        return Err(format!(
            "{kind} event at {at_ms} ms must have a positive over_ms"
        ));
    }
    let end = at_ms
        .checked_add(over_ms)
        .ok_or_else(|| format!("{kind} event at {at_ms} ms is too long"))?;
    if end > duration_ms {
        return Err(format!(
            "{kind} event at {at_ms} ms ends after the {duration_ms} ms duration"
        ));
    }
    if at_ms < *typing_until {
        return Err(format!(
            "{kind} event at {at_ms} ms overlaps typing that ends at {} ms",
            *typing_until
        ));
    }
    *typing_until = end;
    Ok(())
}
