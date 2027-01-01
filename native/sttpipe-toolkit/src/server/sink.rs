use super::Broadcaster;
use crate::dictation::TokenPublisher;
use crate::stream::{CoreSink, Event, OutputOp};
use crate::tokens::Token;
use std::sync::Arc;

/// Wraps a sink so every output op and event is fanned out to subscribers
/// before being forwarded unchanged to the primary sink.
pub struct BroadcastSink {
    inner: Arc<dyn CoreSink>,
    broadcaster: Arc<Broadcaster>,
}

impl BroadcastSink {
    pub fn new(inner: Arc<dyn CoreSink>, broadcaster: Arc<Broadcaster>) -> Self {
        Self { inner, broadcaster }
    }
}

impl CoreSink for BroadcastSink {
    fn output(&self, op: OutputOp) {
        self.broadcaster.publish_output(&op);
        self.inner.output(op);
    }

    fn event(&self, event: Event) {
        self.broadcaster.publish_event(&event);
        self.inner.event(event);
    }

    fn tick(&self, at_sample: i64) {
        self.inner.tick(at_sample);
    }

    fn token(&self, token: &Token, at_sample: i64) {
        self.inner.token(token, at_sample);
    }

    fn tentative(&self, text: &str, at_sample: i64) {
        self.inner.tentative(text, at_sample);
    }

    fn flush_plugin_events(&self) -> bool {
        self.inner.flush_plugin_events()
    }
}

impl TokenPublisher for Broadcaster {
    fn publish_token(&self, token: &Token) {
        Broadcaster::publish_token(self, token);
    }
}
