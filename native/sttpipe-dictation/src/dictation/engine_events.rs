use serde_json::{json, Map, Value};

use sttpipe_core::engine::{
    EngineEvent, ErrorSource as CoreErrorSource, SessionState as CoreSessionState,
};

use super::*;

fn map_core_source(source: CoreErrorSource) -> ErrorSource {
    match source {
        CoreErrorSource::Stt => ErrorSource::Stt,
        CoreErrorSource::Capture => ErrorSource::Capture,
    }
}

impl Daemon {
    pub(crate) fn handle_engine_event(&self, event: EngineEvent) {
        self.handle_engine_event_mode(event, false);
    }

    pub(crate) fn handle_engine_event_mode(&self, event: EngineEvent, draining: bool) {
        let (controls, cancel_engine): (Vec<ControlAction>, bool) = {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            if inner.startup_pending
                && !draining
                && matches!(
                    &event,
                    EngineEvent::Tokens { .. }
                        | EngineEvent::Level { .. }
                        | EngineEvent::SessionState {
                            state: CoreSessionState::Idle,
                            ..
                        }
                )
            {
                inner.deferred_events.push_back(event);
                return;
            }
            let result = match event {
                EngineEvent::SessionState {
                    state: CoreSessionState::Recording,
                    ..
                } => {
                    inner.on_recording();
                    Ok(())
                }
                EngineEvent::SessionState {
                    state: CoreSessionState::Idle,
                    ..
                } => inner.on_idle(),
                EngineEvent::SessionState {
                    state: CoreSessionState::Error,
                    ..
                } => Ok(()),
                EngineEvent::Tokens {
                    committed,
                    tentative,
                    timings,
                    final_text,
                    final_timings,
                    ..
                } => inner.on_tokens(committed, tentative, timings, final_text, final_timings),
                EngineEvent::Level { level, at_sample } => {
                    inner.on_level(level, at_sample);
                    Ok(())
                }
                EngineEvent::Error { message, source } => {
                    inner.on_engine_error(message, map_core_source(source));
                    Ok(())
                }
            };
            let mut cancel_engine = false;
            if let Err((message, source)) = result {
                cancel_engine = inner.state == RECORDING;
                inner.fail_inner(&message, source, true);
            }
            let controls = inner.take_control_actions();
            (controls, cancel_engine)
        };
        if cancel_engine {
            self.engine().cancel_session();
        }
        for control in controls {
            self.dispatch_control_action(control);
        }
    }
}

impl Inner {
    pub(crate) fn on_level(&mut self, level: f32, at_sample: i64) {
        if self.state != RECORDING || self.stopping || self.segment.is_none() {
            return;
        }
        let target = level;
        let alpha = if target > self.input_level {
            LEVEL_ATTACK
        } else {
            LEVEL_RELEASE
        };
        self.input_level += alpha * (target - self.input_level);
        if target == 0.0 && self.input_level < 0.02 {
            self.input_level = 0.0;
        }
        let frame_start = self.last_level_sample;
        let frame_end = at_sample.max(frame_start);
        self.last_level_sample = frame_end;
        self.sample = frame_end;
        self.publish_status();
        self.sink.tick(at_sample);
    }

    pub(crate) fn on_tokens(
        &mut self,
        committed: String,
        tentative: String,
        timings: Vec<(String, i64, i64)>,
        final_text: Option<String>,
        final_timings: Vec<(String, i64, i64)>,
    ) -> Result<(), (String, ErrorSource)> {
        self.tentative = tentative;
        let revised = final_text
            .as_ref()
            .map(|text| !self.committed.is_empty() && !text.starts_with(self.committed.trim()))
            .unwrap_or(false);
        self.committed = committed;
        if let Some(text) = final_text {
            if revised {
                self.final_revised = true;
                if self.config.output_mode.is_stream() {
                    let message = "final text revised the typed prefix; leaving already typed text"
                        .to_string();
                    (self.log)(&message);
                    let at = self.stop_at.unwrap_or(self.sample);
                    self.error = Some(message.clone());
                    self.publish_status();
                    let data = error_data(&message, ErrorSource::SttFinal);
                    self.emit_event("error", at, data);
                }
            }
            self.final_text = Some(text);
            self.final_timings = final_timings;
        }
        if self.state == RECORDING && !self.stopping {
            self.sink.tentative(&self.tentative, self.sample);
            self.publish_status();
        }
        if self.state != RECORDING || timings.is_empty() {
            return Ok(());
        }
        if self.stopping {
            if !(self.final_revised && self.config.output_mode == OutputMode::Segment) {
                self.final_tokens.extend(timings);
            }
            return Ok(());
        }
        for (text, t0, t1) in timings {
            self.process_single_timing(text, t0, t1)?;
        }
        Ok(())
    }

    pub(crate) fn process_single_timing(
        &mut self,
        text: String,
        t0: i64,
        t1: i64,
    ) -> Result<(), (String, ErrorSource)> {
        if self.segment.is_none() {
            return Ok(());
        }
        while let Some(boundary) = self.boundaries.front().cloned() {
            if boundary.at_sample <= t0 {
                self.boundaries.pop_front();
                self.complete_segment(&boundary, false)?;
            } else {
                break;
            }
        }
        let Some(segment) = self.segment.as_ref() else {
            return Ok(());
        };
        let token = Token {
            text,
            segment: segment.id,
            tag: segment.tag.clone(),
            t0_sample: Some(t0),
            t1_sample: Some(t1),
        };
        self.last_activity_sample = self.sample;
        self.sink.token(&token, self.sample);
        self.publish_status();
        if self.config.output_mode == OutputMode::Segment {
            self.segment.as_mut().unwrap().buffered.push(token);
            return Ok(());
        }
        self.record_timeline_token(&token);
        self.process_token_through_pipeline(token)
    }

    pub(crate) fn on_idle(&mut self) -> Result<(), (String, ErrorSource)> {
        if self.state != RECORDING {
            return Ok(());
        }
        if !self.stopping {
            self.stopping = true;
            self.stop_at = Some(self.sample);
        }
        let mut final_tokens = std::mem::take(&mut self.final_tokens);
        if self.config.output_mode == OutputMode::Segment && self.final_revised {
            let timings = std::mem::take(&mut self.final_timings);
            if let Some(segment) = self.segment.as_mut() {
                let start = segment.start_sample;
                let segment_id = segment.id;
                let segment_tag = segment.tag.clone();
                let mut replacement = Vec::new();
                for (text, t0, t1) in timings {
                    if start == 0 || t0 >= start {
                        replacement.push(Token {
                            text,
                            segment: segment_id,
                            tag: segment_tag.clone(),
                            t0_sample: Some(t0),
                            t1_sample: Some(t1),
                        });
                    }
                }
                segment.buffered = replacement;
            }
            final_tokens.clear();
        }
        if !final_tokens.is_empty() || self.final_text.is_some() {
            self.discard_pending_whitespace();
        }
        self.buffering = true;
        for (text, t0, t1) in final_tokens {
            self.process_single_timing(text, t0, t1)?;
        }
        if self.config.output_mode.is_draft() && self.final_revised {
            self.draft_apply_final_revision();
        }
        while let Some(boundary) = self.boundaries.pop_front() {
            self.complete_segment(&boundary, false)?;
        }
        if self.segment.is_some() {
            let at = self.stop_at.unwrap_or(self.sample);
            let stop_boundary = Boundary {
                at_sample: at,
                next_tag: None,
                paragraph_end: true,
                after: Vec::new(),
            };
            self.complete_segment(&stop_boundary, true)?;
        }
        self.buffering = false;
        self.pending_output = None;
        if self.config.output_mode.is_draft() && self.draft_write_out() {
            (self.log)("draft written on session stop");
        }
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        Ok(())
    }

    pub(crate) fn complete_segment(
        &mut self,
        boundary: &Boundary,
        stop: bool,
    ) -> Result<(), (String, ErrorSource)> {
        if self.segment.is_none() {
            return Ok(());
        }
        let seg_id = self.segment.as_ref().unwrap().id;
        let prev_buffering = self.buffering;
        if !self.config.output_mode.is_stream() && !prev_buffering {
            self.buffering = true;
        }
        let buffered = std::mem::take(&mut self.segment.as_mut().unwrap().buffered);
        for token in buffered {
            self.record_timeline_token(&token);
            self.process_token_through_pipeline(token)?;
        }
        let (flushed, flush_actions) = self.pipeline.flush();
        self.handle_pipeline_result(flushed, flush_actions)?;
        let closing = self.segment.as_mut().unwrap().output.finish();
        let content = self.segment.as_ref().unwrap().output.content();
        let mut pending = if self.buffering {
            self.pending_output
                .take()
                .map(|(_, buffer)| buffer)
                .unwrap_or_default()
        } else {
            String::new()
        };
        pending.push_str(&closing);
        if content {
            pending.push_str(if boundary.paragraph_end { "\n\n" } else { " " });
        }
        if self.config.output_mode.is_draft() {
            let (seg_tag, seg_raw) = {
                let segment = self.segment.as_ref().unwrap();
                (segment.tag.clone(), segment.output.raw().trim().to_string())
            };
            if content && !seg_raw.is_empty() {
                let separator = if boundary.paragraph_end { "\n\n" } else { " " };
                self.draft.push(DraftEntry::Text {
                    tag: seg_tag.clone(),
                    raw: seg_raw.clone(),
                    separator: separator.to_string(),
                });
                self.session_draft_finalized += 1;
            }
            let streamed = self.committed.trim().to_string();
            (self.log)(&format!(
                "draft final pass: segment {seg_id} streamed={streamed:?} final={seg_raw:?} changed={}",
                streamed != seg_raw
            ));
            self.pending_output = None;
        } else if !pending.is_empty() {
            self.emit_append(Some(seg_id), &pending);
        }
        let (seg_tag, seg_text) = {
            let segment = self.segment.as_ref().unwrap();
            (segment.tag.clone(), segment.output.raw().trim().to_string())
        };
        let data = value_map(vec![
            ("segment", json!(seg_id)),
            ("tag", tag_value(&seg_tag)),
            ("text", json!(seg_text)),
            ("paragraph_end", json!(boundary.paragraph_end)),
            ("next_tag", tag_value(&boundary.next_tag)),
        ]);
        self.emit_event("segment_final", boundary.at_sample, data);
        if stop {
            self.segment = None;
            self.boundaries.clear();
            self.final_tokens.clear();
            self.committed.clear();
            self.tentative.clear();
            self.final_text = None;
            self.final_timings.clear();
            self.final_revised = false;
            self.stopping = false;
            self.stop_at = None;
            self.state = IDLE.to_string();
            self.input_level = 0.0;
            self.buffering = false;
            self.pending_output = None;
            self.session_generation = self.session_generation.wrapping_add(1);
            self.last_event_sample = 0;
            self.startup_pending = false;
            self.deferred_events.clear();
            self.display.clear_all();
            self.publish_status();
            let data = value_map(vec![("tag", tag_value(&seg_tag))]);
            self.emit_event("session_stop", boundary.at_sample, data);
            (self.log)(&format!("segment {seg_id} committed; session stopped"));
            if !boundary.after.is_empty() {
                self.apply_actions_inner(boundary.after.clone())?;
            }
            return Ok(());
        }
        let next_tag = boundary.next_tag.clone();
        self.tag = next_tag.clone();
        self.publish_status();
        let new_id = self.next_segment_id;
        self.next_segment_id += 1;
        self.segment = Some(Segment {
            id: new_id,
            tag: next_tag.clone(),
            start_sample: boundary.at_sample,
            output: SegmentOutput::new(next_tag.clone(), self.formatter.clone()),
            buffered: Vec::new(),
            transformer_touched: false,
        });
        self.buffering = prev_buffering;
        self.pending_output = None;
        (self.log)(&format!(
            "segment {seg_id} committed under tag={}; next tag={}",
            tag_label(&seg_tag),
            tag_label(&next_tag)
        ));
        if !boundary.after.is_empty() {
            self.apply_actions_inner(boundary.after.clone())?;
        }
        Ok(())
    }

    pub(crate) fn discard_pending_whitespace(&mut self) {
        let stream_output = self.config.output_mode.is_stream();
        let Some(segment) = self.segment.as_mut() else {
            return;
        };
        if stream_output {
            segment.output.discard_pending_whitespace();
        } else if let Some(last) = segment.buffered.last_mut() {
            let trimmed = last.text.trim_end().to_string();
            last.text = trimmed;
        }
    }

    pub(crate) fn on_engine_error(&mut self, message: String, source: ErrorSource) {
        if source == ErrorSource::SttFinal && self.state == RECORDING {
            let at = self.stop_at.unwrap_or(self.sample);
            self.error = Some(message.clone());
            self.publish_status();
            let data = error_data(&message, source);
            self.emit_event("error", at, data);
            return;
        }
        if self.state == RECORDING {
            self.fail_inner(&message, source, false);
        } else {
            match source {
                ErrorSource::Capture => (self.log)(&format!("capture error: {message}")),
                ErrorSource::Stt => (self.log)(&format!("stt worker error: {message}")),
                ErrorSource::SttFinal => (self.log)(&format!("stt final error: {message}")),
                ErrorSource::Plugin => (self.log)(&format!("plugin error: {message}")),
            }
            let at = self.sample;
            self.error = Some(message.clone());
            self.publish_status();
            let data = error_data(&message, source);
            self.emit_event("error", at, data);
        }
    }

    pub(crate) fn fail_inner(
        &mut self,
        message: &str,
        source: ErrorSource,
        log_error: bool,
    ) -> Value {
        let segment = self.segment.take();
        if let Some(mut segment) = segment {
            let closing = segment.output.finish();
            if !closing.is_empty() {
                self.emit_append(Some(segment.id), &closing);
            }
        }
        self.pending_output = None;
        self.buffering = false;
        self.boundaries.clear();
        self.final_tokens.clear();
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        self.stop_at = None;
        self.stopping = false;
        self.state = IDLE.to_string();
        self.input_level = 0.0;
        self.session_generation = self.session_generation.wrapping_add(1);
        self.last_event_sample = 0;
        self.startup_pending = false;
        self.deferred_events.clear();
        self.display.clear_all();
        self.error = Some(message.to_string());
        self.publish_status();
        if log_error {
            (self.log)(&format!("error: {message}"));
        }
        let at = self.sample;
        let data = error_data(message, source);
        self.emit_event("error", at, data);
        self.reply(false, Some(message), Map::new())
    }
}
