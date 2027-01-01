use super::*;
use crate::tokens::{SttToken, TokenBuilder};

impl CoreEngine {
    pub(super) fn emit_events(&self, events: Vec<EngineEvent>) {
        for event in events {
            self.sink.event(event);
        }
    }

    pub(super) fn handle_update(
        &self,
        stream: u64,
        committed: String,
        tentative: String,
        tokens: Vec<SttToken>,
    ) {
        let event = {
            let mut inner = lock(&self.inner);
            if inner.closed
                || inner.state != SessionState::Recording
                || stream != inner.stream_id
            {
                return;
            }
            if !committed.starts_with(&inner.raw_fed) {
                (self.log)(&format!(
                    "ignoring non-append committed text for stream {stream}"
                ));
                return;
            }
            let delta = committed[inner.raw_fed.len()..].to_string();
            inner.raw_fed = committed.clone();
            let fed = inner.fed_samples;
            let timings = if delta.is_empty() {
                Vec::new()
            } else {
                inner
                    .token_builder
                    .feed(&delta, &tokens, fed)
                    .into_iter()
                    .map(|token| (token.text, token.t0_sample, token.t1_sample))
                    .collect()
            };
            EngineEvent::Tokens {
                committed,
                tentative,
                timings,
                final_text: None,
                final_timings: Vec::new(),
            }
        };
        self.emit_events(vec![event]);
    }

    pub(super) fn handle_final(&self, stream: u64, text: String, tokens: Vec<SttToken>) {
        let mut events = Vec::new();
        {
            let mut inner = lock(&self.inner);
            if inner.closed
                || inner.state != SessionState::Recording
                || !inner.ending
                || stream != inner.stream_id
            {
                return;
            }
            let raw_fed = inner.raw_fed.clone();
            let fed = inner.fed_samples;
            let mut delta = String::new();
            if raw_fed.is_empty() {
                delta = text.clone();
            } else {
                let stable = raw_fed.trim().to_string();
                if text.starts_with(&stable) {
                    delta = text[stable.len()..].to_string();
                }
            }
            inner.raw_fed = text.clone();
            let timings = if delta.is_empty() {
                Vec::new()
            } else {
                inner
                    .token_builder
                    .feed(&delta, &tokens, fed)
                    .into_iter()
                    .map(|token| (token.text, token.t0_sample, token.t1_sample))
                    .collect()
            };
            let final_timings = {
                let mut builder = TokenBuilder::new(0);
                builder
                    .feed(&text, &tokens, fed)
                    .into_iter()
                    .map(|token| (token.text, token.t0_sample, token.t1_sample))
                    .collect()
            };
            events.push(EngineEvent::Tokens {
                committed: text.clone(),
                tentative: String::new(),
                timings,
                final_text: Some(text),
                final_timings,
            });
            inner.ending = false;
            inner.capturing = false;
            inner.state = SessionState::Idle;
            events.push(EngineEvent::SessionState {
                state: SessionState::Idle,
                reason: None,
            });
        }
        self.emit_events(events);
    }

    pub(super) fn handle_capture_error(&self, message: String) {
        if lock(&self.inner).state != SessionState::Recording {
            return;
        }
        let events = self.fail_session(&message, ErrorSource::Capture);
        self.emit_events(events);
    }

    pub(super) fn handle_stt_error(&self, message: String) {
        let recording = {
            let mut inner = lock(&self.inner);
            inner.stt_error = Some(message.clone());
            inner.state == SessionState::Recording
        };
        if recording {
            let events = self.fail_session(&message, ErrorSource::Stt);
            self.emit_events(events);
        } else {
            self.emit_events(vec![EngineEvent::Error {
                message,
                source: ErrorSource::Stt,
            }]);
        }
    }
}
