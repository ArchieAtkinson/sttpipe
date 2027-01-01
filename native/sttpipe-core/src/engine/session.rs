use super::*;
use crate::capture::{frame_level, AudioFrame, BYTES_PER_SAMPLE, SAMPLE_RATE};
use crate::tokens::TokenBuilder;

impl CoreEngine {
    pub(super) fn begin_capture(&self) -> Result<(), String> {
        {
            let mut inner = lock(&self.inner);
            if inner.closed {
                return Err(CLOSED_ERROR.to_string());
            }
            if inner.capturing {
                return Ok(());
            }
            inner.sample = 0;
            inner.fed_samples = 0;
            inner.feed_buffer.clear();
            inner.raw_fed.clear();
            inner.token_builder = TokenBuilder::new(0);
            inner.ending = false;
            inner.finalizing = false;
            inner.state = SessionState::Recording;
            inner.capturing = true;
        }
        let weak = lock(&self.self_ref).clone();
        let frame_engine = weak.clone();
        let on_frame = Box::new(move |frame| {
            if let Some(engine) = frame_engine.upgrade() {
                engine.on_frame(frame);
            }
        });
        let error_engine = weak;
        let on_error = Box::new(move |message| {
            if let Some(engine) = error_engine.upgrade() {
                engine.handle_capture_error(message);
            }
        });
        let result = lock(&self.capture).start(on_frame, on_error);
        if let Err(error) = result {
            let mut inner = lock(&self.inner);
            inner.capturing = false;
            inner.ending = false;
            inner.state = SessionState::Idle;
            return Err(error.to_string());
        }
        Ok(())
    }

    pub(super) fn handle_finalizing(&self, stream: u64) {
        {
            let mut inner = lock(&self.inner);
            if inner.closed
                || inner.state != SessionState::Recording
                || !inner.ending
                || inner.finalizing
                || inner.stream_id != stream
            {
                return;
            }
            inner.finalizing = true;
        }
        let weak = lock(&self.self_ref).clone();
        std::thread::spawn(move || {
            std::thread::sleep(STOP_TIMEOUT);
            if let Some(engine) = weak.upgrade() {
                engine.handle_stop_timeout(stream);
            }
        });
    }

    pub(super) fn handle_stop_timeout(&self, stream: u64) {
        let events = {
            let mut inner = lock(&self.inner);
            if inner.closed
                || inner.state != SessionState::Recording
                || !inner.ending
                || !inner.finalizing
                || inner.stream_id != stream
            {
                return;
            }
            let message = "stt final timed out".to_string();
            inner.stt_error = Some(message.clone());
            inner.ending = false;
            inner.finalizing = false;
            inner.capturing = false;
            inner.feed_buffer.clear();
            inner.state = SessionState::Idle;
            let at = inner.sample;
            let committed = inner.raw_fed.clone();
            vec![
                EngineEvent::Error {
                    message: message.clone(),
                    source: ErrorSource::Stt,
                },
                EngineEvent::Tokens {
                    committed,
                    tentative: String::new(),
                    timings: Vec::new(),
                    final_text: None,
                    final_timings: Vec::new(),
                },
                EngineEvent::Level {
                    level: 0.0,
                    at_sample: at,
                },
                EngineEvent::SessionState {
                    state: SessionState::Error,
                    reason: Some(message.clone()),
                },
                EngineEvent::SessionState {
                    state: SessionState::Idle,
                    reason: Some(message),
                },
            ]
        };
        (self.log)("error: stt final timed out");
        self.emit_events(events);
    }

    pub(super) fn on_frame(&self, frame: AudioFrame) {
        let (events, feed) = {
            let mut inner = lock(&self.inner);
            if inner.closed || inner.state != SessionState::Recording || !inner.capturing {
                return;
            }
            inner.sample = inner.sample.max(frame.end_sample());
            let level = frame_level(&frame.samples);
            let at_sample = inner.sample;
            let events = vec![EngineEvent::Level { level, at_sample }];
            let mut feed = None;
            inner.feed_buffer.extend_from_slice(&frame.samples);
            let feed_ms = self.config.feed_ms;
            let feed_bytes = if feed_ms <= 0 {
                0
            } else {
                (feed_ms as usize)
                    .saturating_mul(SAMPLE_RATE as usize)
                    .saturating_mul(BYTES_PER_SAMPLE)
                    / 1000
            };
            if feed_bytes == 0 || inner.feed_buffer.len() >= feed_bytes {
                let data = std::mem::take(&mut inner.feed_buffer);
                if !data.is_empty() {
                    inner.fed_samples = inner.sample;
                    feed = Some((inner.stream_id, data));
                }
            }
            (events, feed)
        };
        self.emit_events(events);
        if let Some((stream, data)) = feed {
            let stt = lock(&self.stt);
            stt.backend.feed(stream, &data);
        }
    }

    pub(super) fn start_failure_events(
        &self,
        message: &str,
        source: ErrorSource,
    ) -> Vec<EngineEvent> {
        let at = {
            let mut inner = lock(&self.inner);
            inner.capturing = false;
            inner.ending = false;
            inner.finalizing = false;
            inner.state = SessionState::Idle;
            inner.sample
        };
        (self.log)(&format!("error: {message}"));
        Self::failure_events(message, source, at)
    }

    fn failure_events(message: &str, source: ErrorSource, at_sample: i64) -> Vec<EngineEvent> {
        vec![
            EngineEvent::Error {
                message: message.to_string(),
                source,
            },
            EngineEvent::SessionState {
                state: SessionState::Error,
                reason: Some(message.to_string()),
            },
            EngineEvent::Level {
                level: 0.0,
                at_sample,
            },
            EngineEvent::SessionState {
                state: SessionState::Idle,
                reason: Some(message.to_string()),
            },
        ]
    }

    pub(super) fn fail_session(&self, message: &str, source: ErrorSource) -> Vec<EngineEvent> {
        let (events, stream) = {
            let mut inner = lock(&self.inner);
            inner.capturing = false;
            inner.ending = false;
            inner.finalizing = false;
            inner.state = SessionState::Idle;
            inner.feed_buffer.clear();
            let at = inner.sample;
            let stream = inner.stream_id;
            (Self::failure_events(message, source, at), stream)
        };
        (self.log)(&format!("error: {message}"));
        lock(&self.capture).stop();
        lock(&self.stt).backend.cancel(stream);
        events
    }
}
