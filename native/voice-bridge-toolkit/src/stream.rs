use crate::tag::Tag;
use crate::tokens::Token;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OutputOp {
    Append {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        segment: Option<u64>,
        text: String,
    },
    Replace {
        segment: u64,
        count: usize,
        text: String,
    },
    Command {
        name: String,
        args: Value,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCommand {
    Tag(String),
    SessionToggle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorSource {
    Stt,
    Capture,
    Plugin,
    SttFinal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorEvent {
    pub message: String,
    pub source: ErrorSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub name: String,
    pub at_sample: i64,
    pub state: String,
    pub tag: Option<Tag>,
    pub data: Map<String, Value>,
    pub timeline: Value,
    /// Toolkit session generation; used to drop stale plugin actions.
    pub session: u64,
}

impl Event {
    pub fn lifecycle(
        name: impl Into<String>,
        at_sample: i64,
        state: impl Into<String>,
        tag: impl Into<Option<Tag>>,
        data: Map<String, Value>,
        timeline: Value,
    ) -> Self {
        Self {
            name: name.into(),
            at_sample,
            state: state.into(),
            tag: tag.into(),
            data,
            timeline,
            session: 0,
        }
    }

    pub fn input(
        name: impl Into<String>,
        at_sample: i64,
        state: impl Into<String>,
        tag: impl Into<Option<Tag>>,
        data: Map<String, Value>,
        timeline: Value,
    ) -> Self {
        Self::lifecycle(name, at_sample, state, tag, data, timeline)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Append {
        text: String,
    },
    Remove {
        count: usize,
    },
    Replace {
        count: usize,
        text: String,
    },
    Trigger {
        command: String,
        args: Map<String, Value>,
    },
    Command {
        name: String,
        args: Map<String, Value>,
    },
    Boundary {
        paragraph_end: bool,
        next_tag: Option<String>,
        after: Vec<Action>,
    },
    Event {
        name: String,
        data: Map<String, Value>,
        at_sample: Option<i64>,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TransformResult {
    pub tokens: Vec<Token>,
    pub actions: Vec<Action>,
}

pub trait Transformer: Send {
    fn name(&self) -> &str;
    fn feed(&mut self, token: Token) -> Result<TransformResult, String>;
    fn flush(&mut self) -> Result<TransformResult, String>;
}

pub trait CoreSink: Send + Sync {
    fn output(&self, op: OutputOp);
    fn event(&self, event: Event);
    /// Raw audio level updates while recording, delivered to consumer plugins
    /// that opt in with `on_level(level, at_sample)`.
    fn level(&self, _level: f32, _at_sample: i64) {}
    /// Waits for plugins to apply session-start event actions. Default sinks
    /// (tests and synchronous embedders) complete immediately.
    fn flush_plugin_events(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn output_op_json_field_names() {
        assert_eq!(
            serde_json::to_value(OutputOp::Append {
                segment: Some(0),
                text: "x".to_string(),
            })
            .unwrap(),
            json!({"op": "append", "segment": 0, "text": "x"})
        );
        assert_eq!(
            serde_json::to_value(OutputOp::Append {
                segment: None,
                text: "x".to_string(),
            })
            .unwrap(),
            json!({"op": "append", "text": "x"})
        );
        assert_eq!(
            serde_json::to_value(OutputOp::Replace {
                segment: 0,
                count: 1,
                text: "x".to_string(),
            })
            .unwrap(),
            json!({"op": "replace", "segment": 0, "count": 1, "text": "x"})
        );
        assert_eq!(
            serde_json::to_value(OutputOp::Command {
                name: "jumplist".to_string(),
                args: json!({}),
            })
            .unwrap(),
            json!({"op": "command", "name": "jumplist", "args": {}})
        );
    }

    #[test]
    fn output_op_roundtrips_and_error_source_names() {
        let op: OutputOp =
            serde_json::from_value(json!({"op": "append", "segment": null, "text": "x"}))
                .unwrap();
        assert_eq!(
            op,
            OutputOp::Append {
                segment: None,
                text: "x".to_string()
            }
        );
        let op: OutputOp =
            serde_json::from_value(json!({"op": "append", "text": "x"})).unwrap();
        assert_eq!(
            op,
            OutputOp::Append {
                segment: None,
                text: "x".to_string()
            }
        );
        assert_eq!(
            serde_json::to_value(ErrorSource::SttFinal).unwrap(),
            json!("stt-final")
        );
        assert_eq!(
            serde_json::to_value(ErrorSource::Capture).unwrap(),
            json!("capture")
        );
    }

    #[test]
    fn event_constructors_fill_fields() {
        let mut data = serde_json::Map::new();
        data.insert("action".to_string(), json!("start"));
        let timeline = json!({"events": [], "tokens": []});
        let event = Event::input(
            "session_toggle",
            16,
            "recording",
            crate::tag::Tag::prose(),
            data.clone(),
            timeline.clone(),
        );
        assert_eq!(event.name, "session_toggle");
        assert_eq!(event.at_sample, 16);
        assert_eq!(event.state, "recording");
        assert_eq!(event.tag, Some(crate::tag::Tag::prose()));
        assert_eq!(event.data, data);
        assert_eq!(event.timeline, timeline);

        let lifecycle = Event::lifecycle(
            "session_start",
            0,
            "recording",
            crate::tag::Tag::prose(),
            data,
            timeline,
        );
        assert_eq!(lifecycle.name, "session_start");
        assert_eq!(lifecycle.at_sample, 0);
    }
}
