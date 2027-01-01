use crate::tokens::Token;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimelineEvent {
    pub name: String,
    pub at_sample: i64,
    pub data: Map<String, Value>,
}

#[derive(Debug, Default)]
pub struct Timeline {
    pub events: Vec<TimelineEvent>,
    pub tokens: Vec<Token>,
}

impl Timeline {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn event(&mut self, name: &str, at_sample: i64, data: Map<String, Value>) {
        self.events.push(TimelineEvent {
            name: name.to_string(),
            at_sample,
            data,
        });
    }

    pub fn token(&mut self, token: Token) {
        self.tokens.push(token);
    }

    pub fn payload(&self) -> Value {
        let events: Vec<Value> = self
            .events
            .iter()
            .map(|e| {
                serde_json::json!({
                    "name": e.name,
                    "at_sample": e.at_sample,
                    "at_ms": e.at_sample as f64 / 16.0,
                    "data": Value::Object(e.data.clone()),
                })
            })
            .collect();
        let tokens: Vec<Value> = self
            .tokens
            .iter()
            .map(|t| {
                let t0_ms = t.t0_sample.map(|s| s as f64 / 16.0);
                let t1_ms = t.t1_sample.map(|s| s as f64 / 16.0);
                serde_json::json!({
                    "text": t.text,
                    "segment": t.segment,
                    "tag": t.tag,
                    "t0_sample": t.t0_sample,
                    "t1_sample": t.t1_sample,
                    "t0_ms": t0_ms,
                    "t1_ms": t1_ms,
                })
            })
            .collect();
        serde_json::json!({
            "events": events,
            "tokens": tokens,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatting::Tag;
    use crate::tokens::Token;
    use serde_json::json;

    #[test]
    fn timeline_payload_converts_samples_to_ms() {
        let mut timeline = Timeline::new();
        let mut data = serde_json::Map::new();
        data.insert("name".to_string(), json!("thought"));
        timeline.event("tag", 16000, data);
        timeline.token(Token {
            text: "hi ".to_string(),
            segment: 2,
            tag: Some(Tag::new("thought")),
            t0_sample: Some(8000),
            t1_sample: Some(16000),
        });
        timeline.token(Token {
            text: "there".to_string(),
            segment: 2,
            tag: Some(Tag::new("thought")),
            t0_sample: None,
            t1_sample: None,
        });
        let payload = timeline.payload();
        assert_eq!(
            payload["events"],
            json!([{"name": "tag", "at_sample": 16000, "at_ms": 1000.0, "data": {"name": "thought"}}])
        );
        assert_eq!(
            payload["tokens"][0],
            json!({
                "text": "hi ",
                "segment": 2,
                "tag": "thought",
                "t0_sample": 8000,
                "t1_sample": 16000,
                "t0_ms": 500.0,
                "t1_ms": 1000.0,
            })
        );
        assert!(payload["tokens"][1]["t0_ms"].is_null());
        assert!(payload["tokens"][1]["t1_ms"].is_null());
        let mut mutated = payload.clone();
        mutated["events"][0]["data"]["name"] = json!("changed");
        assert_eq!(
            timeline.payload()["events"][0]["data"],
            json!({"name": "thought"})
        );
    }
}
