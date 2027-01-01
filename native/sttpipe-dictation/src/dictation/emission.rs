use serde_json::{Map, Value};

use crate::stream::{Action, ErrorSource, Event, OutputOp};
use crate::tokens::Token;

use super::*;

impl Inner {
    pub(crate) fn emit_event(&mut self, name: &str, at_sample: i64, data: Map<String, Value>) {
        let timeline = {
            let mut timeline = self.timeline.lock().unwrap_or_else(|e| e.into_inner());
            timeline.event(name, at_sample, data.clone());
            timeline.payload()
        };
        let mut event = Event::lifecycle(
            name,
            at_sample,
            self.state.clone(),
            self.tag.clone(),
            data,
            timeline,
        );
        event.session = self.session_generation;
        self.last_event_sample = self.last_event_sample.max(at_sample);
        self.sink.event(event);
    }

    pub(crate) fn emit_append(&mut self, segment: Option<u64>, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.config.output_mode.is_draft() && self.state == RECORDING {
            return;
        }
        self.sink.output(OutputOp::Append {
            segment,
            text: text.to_string(),
        });
    }

    pub(crate) fn push_output(&mut self, segment_id: u64, text: &str) {
        if text.is_empty() {
            return;
        }
        if !self.buffering {
            self.emit_append(Some(segment_id), text);
            return;
        }
        match &mut self.pending_output {
            Some((id, buffer)) if *id == segment_id => buffer.push_str(text),
            Some((old_id, buffer)) => {
                let old_id = *old_id;
                let old = std::mem::take(buffer);
                self.emit_append(Some(old_id), &old);
                self.pending_output = Some((segment_id, text.to_string()));
            }
            None => self.pending_output = Some((segment_id, text.to_string())),
        }
    }

    fn flush_pending_output(&mut self) {
        if let Some((id, buffer)) = self.pending_output.take() {
            if !buffer.is_empty() {
                self.emit_append(Some(id), &buffer);
            }
        }
    }

    fn emit_token_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(segment) = self.segment.as_ref() else {
            return;
        };
        let id = segment.id;
        let formatted = self.segment.as_mut().unwrap().output.feed(text);
        if !formatted.is_empty() {
            self.push_output(id, &formatted);
        }
    }

    pub(crate) fn emit_token_text_direct(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let Some(segment) = self.segment.as_ref() else {
            return;
        };
        let id = segment.id;
        let formatted = self.segment.as_mut().unwrap().output.feed(text);
        if !formatted.is_empty() {
            self.emit_append(Some(id), &formatted);
        }
    }

    pub(crate) fn record_timeline_token(&self, token: &Token) {
        if let Some(hub) = &self.hub {
            hub.publish_token(token);
        }
        self.timeline
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .token(token.clone());
    }

    pub(crate) fn handle_pipeline_result(
        &mut self,
        tokens: Vec<Token>,
        actions: Vec<Action>,
    ) -> Result<(), (String, ErrorSource)> {
        for token in tokens {
            self.emit_token_text(&token.text);
        }
        if !actions.is_empty() {
            self.flush_pending_output();
            self.apply_actions_inner(actions)?;
        }
        Ok(())
    }

    pub(crate) fn process_token_through_pipeline(
        &mut self,
        token: Token,
    ) -> Result<(), (String, ErrorSource)> {
        let input_text = token.text.clone();
        let (out, actions) = self.pipeline.feed(token);
        let touched = !actions.is_empty()
            || out.len() != 1
            || out
                .first()
                .map(|token| token.text != input_text)
                .unwrap_or(false);
        if touched {
            if let Some(segment) = self.segment.as_mut() {
                segment.transformer_touched = true;
            }
        }
        self.handle_pipeline_result(out, actions)
    }
}
