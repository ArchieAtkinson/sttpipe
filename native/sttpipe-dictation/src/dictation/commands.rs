use serde_json::{json, Map, Value};

use crate::stream::OutputOp;

use super::*;

impl Daemon {
    pub fn status(&self) -> Value {
        let inner = self.lock();
        inner.reply(true, None, Map::new())
    }

    pub fn timeline(&self) -> Value {
        let mut payload = self.plugin_timeline();
        if let Some(map) = payload.as_object_mut() {
            map.insert("ok".to_string(), Value::Bool(true));
        }
        payload
    }

    pub fn display(&self) -> Value {
        json!({
            "ok": true,
            "items": Value::Object(self.display.payload()),
        })
    }

    /// Session generation readable from plugin callbacks without the daemon
    /// lock (formatter/transformer VMs use it to tag outgoing messages).
    pub fn plugin_session_generation(&self) -> u64 {
        let snapshot = self.status.read().unwrap_or_else(|e| e.into_inner());
        snapshot.session_generation
    }

    /// Lock-free status snapshot for plugin callbacks, which may run while
    /// the daemon lock is already held.
    pub fn plugin_status(&self) -> Value {
        let snapshot = self.status.read().unwrap_or_else(|e| e.into_inner());
        let level = ((snapshot.input_level as f64) * 1000.0).round() / 1000.0;
        let mut status = json!({
            "state": snapshot.state,
            "tag": tag_value(&snapshot.tag),
            "input_level": level,
            "display": Value::Object(self.display.payload()),
        });
        if let Some(error) = &snapshot.error {
            status["error"] = Value::String(error.clone());
        }
        status
    }

    /// Timeline snapshot usable from plugin callbacks without the daemon lock.
    pub fn plugin_timeline(&self) -> Value {
        let timeline = self.timeline.lock().unwrap_or_else(|e| e.into_inner());
        timeline.payload()
    }

    pub fn session_toggle(&self) -> Value {
        enum Plan {
            Start,
            Stop,
            Reply,
        }
        let plan = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            match inner.state.as_str() {
                IDLE => {
                    inner.prepare_start();
                    Plan::Start
                }
                RECORDING if !inner.stopping => {
                    inner.begin_stopping();
                    Plan::Stop
                }
                _ => Plan::Reply,
            }
        };
        match plan {
            Plan::Start => self.do_start_session(),
            Plan::Stop => self.do_stop_session(),
            Plan::Reply => {
                let inner = self.lock();
                inner.reply(true, None, Map::new())
            }
        }
    }

    pub fn tag(&self, name: &str) -> Value {
        let (was_recording, reply) = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            if name.is_empty() {
                // Invalid input is a validation error, not a session failure:
                // keep an active recording (and its tag) undisturbed.
                return inner.reply(false, Some("tag must not be empty"), Map::new());
            }
            match inner.tag_inner(name) {
                Ok(reply) => (false, reply),
                Err((message, source)) => {
                    let was = inner.state == RECORDING;
                    let reply = inner.fail_inner(&message, source, true);
                    (was, reply)
                }
            }
        };
        if was_recording {
            self.engine().cancel_session();
        }
        reply
    }

    pub fn command(&self, name: &str, args: Map<String, Value>) -> Value {
        if name == "session-toggle" {
            return self.session_toggle();
        }
        if name == "tag" {
            let tag_name = match args.get("name") {
                Some(Value::String(name)) => name.clone(),
                Some(Value::Null) | None => String::new(),
                Some(other) => other.to_string(),
            };
            return self.tag(&tag_name);
        }
        if name.starts_with("draft.") {
            return self.draft_command(name, &args);
        }
        let mut inner = self.lock();
        if inner.closed {
            return inner.reply(false, Some("daemon is closed"), Map::new());
        }
        inner.dispatch_command(name, args);
        inner.reply(true, None, Map::new())
    }
}

impl Inner {
    pub(crate) fn dispatch_command(&mut self, name: &str, args: Map<String, Value>) {
        let at = self.sample;
        let data = value_map(vec![
            ("name", json!(name)),
            ("args", Value::Object(args.clone())),
        ]);
        self.emit_event("command", at, data);
        if name.starts_with("draft.") {
            if let Err(error) = self.apply_draft_command(name, &args) {
                (self.log)(&format!("draft command failed: {error}"));
            }
            return;
        }
        if self.config.output_mode.is_draft() && name == "type_marker" {
            let number = args
                .get("number")
                .and_then(|value| match value {
                    Value::Number(number) => number.as_u64(),
                    Value::String(text) => text.parse::<u64>().ok(),
                    _ => None,
                })
                .unwrap_or(0);
            self.draft.push(DraftEntry::Literal {
                text: format!("[M{number}] "),
            });
            return;
        }
        self.sink.output(OutputOp::Command {
            name: name.to_string(),
            args: Value::Object(args),
        });
    }

    pub(crate) fn tag_inner(&mut self, name: &str) -> Result<Value, (String, ErrorSource)> {
        if name.is_empty() {
            return Err(("tag must not be empty".to_string(), ErrorSource::Plugin));
        }
        let new_tag = Tag::new(name);
        if self.state != RECORDING {
            if self.tag.as_ref() != Some(&new_tag) {
                self.tag = Some(new_tag);
                self.publish_status();
                let data = value_map(vec![("name", json!(name))]);
                self.emit_event("tag", 0, data);
            }
            return Ok(self.reply(true, None, Map::new()));
        }
        if self.tag.as_ref() == Some(&new_tag) {
            return Ok(self.reply(true, None, Map::new()));
        }
        let at = self.sample;
        let clean_initial = at == 0
            && self.boundaries.is_empty()
            && self
                .segment
                .as_ref()
                .map(|segment| {
                    segment.start_sample == 0
                        && segment.output.raw().is_empty()
                        && segment.buffered.is_empty()
                })
                .unwrap_or(false);
        if self.stopping && !(self.startup_pending && clean_initial) {
            return Ok(self.reply(true, None, Map::new()));
        }
        self.tag = Some(new_tag.clone());
        self.publish_status();
        if clean_initial {
            if let Some(segment) = self.segment.as_mut() {
                segment.tag = Some(new_tag.clone());
                segment.output.set_tag(Some(new_tag));
            }
            let data = value_map(vec![("name", json!(name))]);
            self.emit_event("tag", at, data);
            return Ok(self.reply(true, None, Map::new()));
        }
        let data = value_map(vec![("name", json!(name))]);
        self.emit_event("tag", at, data);
        if self.segment.is_some() {
            self.boundaries.push_back(Boundary {
                at_sample: at,
                next_tag: Some(new_tag),
                paragraph_end: false,
                after: Vec::new(),
            });
        }
        Ok(self.reply(true, None, Map::new()))
    }
}
