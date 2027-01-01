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
        Value::Object(status_fields(
            &snapshot.state,
            &snapshot.tag,
            snapshot.input_level,
            &self.display,
            snapshot.error.as_deref(),
            snapshot.output_mode,
            &snapshot.tentative,
        ))
    }

    /// Timeline snapshot usable from plugin callbacks without the daemon lock.
    pub fn plugin_timeline(&self) -> Value {
        let timeline = self.timeline.lock().unwrap_or_else(|e| e.into_inner());
        timeline.payload()
    }

    /// Lock-free speech snapshot for plugin callbacks: whether the user is
    /// speaking (a committed token within [`SPEECH_WINDOW_SAMPLES`]), the
    /// sample of the last committed token, the recording state and the input
    /// level.
    pub fn plugin_speech(&self) -> Value {
        let snapshot = self.status.read().unwrap_or_else(|e| e.into_inner());
        let recording = snapshot.state == RECORDING;
        let since = snapshot
            .sample
            .saturating_sub(snapshot.last_activity_sample);
        let speaking =
            recording && snapshot.last_activity_sample > 0 && since < SPEECH_WINDOW_SAMPLES;
        let level = ((snapshot.input_level as f64) * 1000.0).round() / 1000.0;
        json!({
            "speaking": speaking,
            "recording": recording,
            "last_activity_sample": snapshot.last_activity_sample,
            "level": level,
        })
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
                return inner.reject_command("tag", "tag must not be empty");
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
        if name == "output_mode" {
            return self.output_mode_command(&args);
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

    /// Built-in `output_mode` command: switch the output mode live. Rejected
    /// while a session is active so the mode never changes under a segment
    /// mid-flight; a rejection emits a `command_error` event so a key bind can
    /// still get the error cue.
    pub fn output_mode_command(&self, args: &Map<String, Value>) -> Value {
        let mut inner = self.lock();
        if inner.closed {
            return inner.reply(false, Some("daemon is closed"), Map::new());
        }
        match inner.set_output_mode(args) {
            Ok(()) => inner.reply(true, None, Map::new()),
            Err(message) => inner.reject_command("output_mode", &message),
        }
    }
}

impl Inner {
    /// Switches the output mode live. Rejected while a session is active so the
    /// mode never changes under a segment mid-flight. Shared by the built-in
    /// `output_mode` command and the plugin `trigger` action.
    pub(crate) fn set_output_mode(&mut self, args: &Map<String, Value>) -> Result<(), String> {
        let requested = match args.get("mode") {
            Some(Value::String(mode)) => mode.clone(),
            Some(Value::Null) | None => return Err("output_mode requires a mode".to_string()),
            Some(other) => {
                return Err(format!("output_mode mode must be a string, got: {other}"));
            }
        };
        let mode = match requested.as_str() {
            "stream" => OutputMode::Stream,
            "segment" => OutputMode::Segment,
            "draft" => OutputMode::Draft,
            _ => return Err("output_mode must be \"stream\", \"segment\" or \"draft\"".to_string()),
        };
        if self.state != IDLE {
            return Err("cannot change output_mode while recording".to_string());
        }
        if self.config.output_mode != mode {
            self.config.output_mode = mode;
            let at = self.sample;
            let data = value_map(vec![("mode", json!(mode.as_str()))]);
            self.emit_event("output_mode", at, data);
            let message = format!("output mode changed to {}", mode.as_str());
            (self.log)(&message);
        }
        Ok(())
    }
}

impl Inner {
    /// Rejects a built-in command: emit a `command_error` event (which the
    /// `cues` plugin can map to a tone) and return the failure reply.
    pub(crate) fn reject_command(&mut self, name: &str, message: &str) -> Value {
        let at = self.sample;
        let data = value_map(vec![("name", json!(name)), ("message", json!(message))]);
        self.emit_event("command_error", at, data);
        self.reply(false, Some(message), Map::new())
    }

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
