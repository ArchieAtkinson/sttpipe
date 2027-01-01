use serde::Deserialize;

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

#[derive(Debug, Clone)]
pub enum Event {
    Type {
        at_ms: u64,
        over_ms: u64,
        text: String,
    },
    Tag {
        at_ms: u64,
        tag: String,
    },
    State {
        at_ms: u64,
        state: RunState,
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
            | Event::Level { at_ms, .. } => *at_ms,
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
#[serde(deny_unknown_fields)]
struct RawEvent {
    kind: String,
    at_ms: u64,
    over_ms: Option<u64>,
    text: Option<String>,
    tag: Option<String>,
    state: Option<RawRunState>,
    level: Option<f32>,
}

/// The editor and overlay inputs at one point in a demo timeline.
#[derive(Debug, Clone, PartialEq)]
pub struct DemoState {
    pub text: String,
    pub tag: Option<String>,
    pub recording: bool,
    pub level: f32,
}

#[derive(Debug, Clone)]
pub struct Timeline {
    scenario: Scenario,
    levels: Vec<(u64, f32)>,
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
        Ok(Self { scenario, levels })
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

        for event in &self.scenario.events {
            match event {
                Event::Type {
                    at_ms,
                    over_ms,
                    text: typed,
                } if time_ms >= *at_ms => {
                    let chars = typed.chars();
                    let count = chars.clone().count();
                    let shown = if time_ms >= at_ms + over_ms {
                        count
                    } else {
                        let elapsed = time_ms - at_ms;
                        (elapsed as u128 * count as u128 / *over_ms as u128) as usize
                    };
                    text.extend(chars.take(shown));
                }
                Event::Tag { at_ms, tag: value } if time_ms >= *at_ms => {
                    tag = Some(value.clone());
                }
                Event::State { at_ms, state } if time_ms >= *at_ms => {
                    recording = *state == RunState::Recording;
                }
                _ => {}
            }
        }

        DemoState {
            text,
            tag,
            recording,
            level: self.level_at(time_ms),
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
        } = self;
        match kind.as_str() {
            "type" => {
                if tag.is_some() || state.is_some() || level.is_some() {
                    return Err(format!(
                        "invalid scenario: type event at {at_ms} ms has an unexpected field"
                    ));
                }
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
                })
            }
            "tag" => {
                if over_ms.is_some() || text.is_some() || state.is_some() || level.is_some() {
                    return Err(format!(
                        "invalid scenario: tag event at {at_ms} ms has an unexpected field"
                    ));
                }
                let tag = tag.ok_or_else(|| {
                    format!("invalid scenario: tag event at {at_ms} ms is missing tag")
                })?;
                Ok(Event::Tag { at_ms, tag })
            }
            "state" => {
                if over_ms.is_some() || text.is_some() || tag.is_some() || level.is_some() {
                    return Err(format!(
                        "invalid scenario: state event at {at_ms} ms has an unexpected field"
                    ));
                }
                let state = state.ok_or_else(|| {
                    format!("invalid scenario: state event at {at_ms} ms is missing state")
                })?;
                Ok(Event::State {
                    at_ms,
                    state: match state {
                        RawRunState::Idle => RunState::Idle,
                        RawRunState::Recording => RunState::Recording,
                    },
                })
            }
            "level" => {
                if over_ms.is_some() || text.is_some() || tag.is_some() || state.is_some() {
                    return Err(format!(
                        "invalid scenario: level event at {at_ms} ms has an unexpected field"
                    ));
                }
                let level = level.ok_or_else(|| {
                    format!("invalid scenario: level event at {at_ms} ms is missing level")
                })?;
                Ok(Event::Level { at_ms, level })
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

        match event {
            Event::Type {
                over_ms,
                text,
                at_ms,
            } => {
                if text.is_empty() {
                    return Err(format!("type event at {at_ms} ms has no text"));
                }
                if *over_ms == 0 {
                    return Err(format!(
                        "type event at {at_ms} ms must have a positive over_ms"
                    ));
                }
                let end = at_ms
                    .checked_add(*over_ms)
                    .ok_or_else(|| format!("type event at {at_ms} ms is too long"))?;
                if end > scenario.duration_ms {
                    return Err(format!(
                        "type event at {at_ms} ms ends after the {} ms duration",
                        scenario.duration_ms
                    ));
                }
                if *at_ms < typing_until {
                    return Err(format!(
                        "type event at {at_ms} ms overlaps the previous type event ending at {typing_until} ms"
                    ));
                }
                typing_until = end;
            }
            Event::Tag { at_ms, tag } => {
                if tag.is_empty() {
                    return Err(format!("tag event at {at_ms} ms has an empty tag"));
                }
            }
            Event::Level { at_ms, level } => {
                if !level.is_finite() || !(0.0..=1.0).contains(level) {
                    return Err(format!("level at {at_ms} ms must be between 0 and 1"));
                }
            }
            Event::State { .. } => {}
        }
    }
    Ok(())
}
