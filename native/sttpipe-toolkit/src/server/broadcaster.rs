use super::SUBSCRIBER_QUEUE_CAPACITY;
use crate::stream::{Event, OutputOp};
use crate::tokens::Token;
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Topic {
    Events,
    Tokens,
    Output,
}

impl Topic {
    fn name(self) -> &'static str {
        match self {
            Topic::Events => "events",
            Topic::Tokens => "tokens",
            Topic::Output => "output",
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SubscriptionFilter {
    events: bool,
    tokens: bool,
    output: bool,
}

impl SubscriptionFilter {
    fn accepts(self, topic: Topic) -> bool {
        match topic {
            Topic::Events => self.events,
            Topic::Tokens => self.tokens,
            Topic::Output => self.output,
        }
    }
}

pub(super) fn parse_topics(value: Option<&Value>) -> Result<(SubscriptionFilter, Vec<String>), String> {
    let topics = match value {
        None | Some(Value::Null) => {
            return Ok((
                SubscriptionFilter {
                    events: true,
                    tokens: true,
                    output: true,
                },
                vec![
                    "events".to_string(),
                    "tokens".to_string(),
                    "output".to_string(),
                ],
            ))
        }
        Some(Value::Array(items)) => items,
        Some(_) => return Err("subscribe topics must be a list of strings".to_string()),
    };
    let mut filter = SubscriptionFilter::default();
    for item in topics {
        let Some(topic) = item.as_str() else {
            return Err("subscribe topics must be a list of strings".to_string());
        };
        match topic {
            "events" => filter.events = true,
            "tokens" => filter.tokens = true,
            "output" => filter.output = true,
            other => return Err(format!("unknown subscribe topic: {other}")),
        }
    }
    let mut selected = Vec::new();
    for topic in [Topic::Events, Topic::Tokens, Topic::Output] {
        if filter.accepts(topic) {
            selected.push(topic.name().to_string());
        }
    }
    Ok((filter, selected))
}

struct SubscriberState {
    queue: VecDeque<Arc<Value>>,
    closed: bool,
}

pub(super) struct Subscriber {
    id: u64,
    filter: SubscriptionFilter,
    state: Mutex<SubscriberState>,
    cv: Condvar,
}

impl Subscriber {
    fn new(id: u64, filter: SubscriptionFilter) -> Self {
        Self {
            id,
            filter,
            state: Mutex::new(SubscriberState {
                queue: VecDeque::new(),
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn push(&self, message: Arc<Value>, capacity: usize) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return false;
        }
        if state.queue.len() >= capacity {
            state.closed = true;
            state.queue.clear();
            self.cv.notify_all();
            return false;
        }
        state.queue.push_back(message);
        self.cv.notify_one();
        true
    }

    pub(super) fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.queue.clear();
        self.cv.notify_all();
    }

    pub(super) fn is_closed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
    }

    pub(super) fn next_message(&self) -> Option<Arc<Value>> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if state.closed {
                return None;
            }
            if let Some(message) = state.queue.pop_front() {
                return Some(message);
            }
            state = self
                .cv
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

struct BroadcasterState {
    subscribers: Vec<Arc<Subscriber>>,
}

/// Non-blocking fan-out for socket subscribers.
///
/// Publishing never waits on a subscriber's socket or queue: each subscriber
/// has a bounded queue and a slow subscriber is disconnected when it overflows.
pub struct Broadcaster {
    state: Mutex<BroadcasterState>,
    next_id: AtomicU64,
    capacity: usize,
}

impl Default for Broadcaster {
    fn default() -> Self {
        Self::new()
    }
}

impl Broadcaster {
    pub fn new() -> Self {
        Self::with_capacity(SUBSCRIBER_QUEUE_CAPACITY)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            state: Mutex::new(BroadcasterState {
                subscribers: Vec::new(),
            }),
            next_id: AtomicU64::new(1),
            capacity: capacity.max(1),
        }
    }

    pub(super) fn register(&self, filter: SubscriptionFilter) -> (u64, Arc<Subscriber>) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let subscriber = Arc::new(Subscriber::new(id, filter));
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .push(Arc::clone(&subscriber));
        (id, subscriber)
    }

    pub(super) fn unregister(&self, id: u64) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .retain(|subscriber| subscriber.id != id);
    }

    pub fn subscriber_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .len()
    }

    fn publish(&self, topic: Topic, message: Value) {
        let message = Arc::new(message);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let capacity = self.capacity;
        state.subscribers.retain(|subscriber| {
            if subscriber.is_closed() {
                return false;
            }
            if !subscriber.filter.accepts(topic) {
                return true;
            }
            subscriber.push(Arc::clone(&message), capacity)
        });
    }

    pub fn publish_event(&self, event: &Event) {
        let mut map = Map::new();
        map.insert("type".to_string(), Value::String("event".to_string()));
        map.insert("name".to_string(), Value::String(event.name.clone()));
        map.insert("at_sample".to_string(), Value::from(event.at_sample));
        map.insert(
            "at_ms".to_string(),
            Value::from(event.at_sample as f64 / 16.0),
        );
        map.insert("state".to_string(), Value::String(event.state.clone()));
        map.insert(
            "tag".to_string(),
            serde_json::to_value(&event.tag).unwrap_or(Value::Null),
        );
        map.insert("data".to_string(), Value::Object(event.data.clone()));
        self.publish(Topic::Events, Value::Object(map));
    }

    pub fn publish_token(&self, token: &Token) {
        self.publish(Topic::Tokens, token_message(token));
    }

    pub fn publish_output(&self, op: &OutputOp) {
        let Ok(Value::Object(mut map)) = serde_json::to_value(op) else {
            return;
        };
        map.insert("type".to_string(), Value::String("output".to_string()));
        self.publish(Topic::Output, Value::Object(map));
    }

    pub fn close(&self) {
        let subscribers: Vec<Arc<Subscriber>> = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut state.subscribers)
        };
        for subscriber in subscribers {
            subscriber.close();
        }
    }
}

pub fn token_message(token: &Token) -> Value {
    let t0_ms = token.t0_sample.map(|s| s as f64 / 16.0);
    let t1_ms = token.t1_sample.map(|s| s as f64 / 16.0);
    let mut map = Map::new();
    map.insert("type".to_string(), Value::String("token".to_string()));
    map.insert("text".to_string(), Value::String(token.text.clone()));
    map.insert("segment".to_string(), Value::from(token.segment));
    map.insert(
        "tag".to_string(),
        serde_json::to_value(&token.tag).unwrap_or(Value::Null),
    );
    map.insert(
        "t0_sample".to_string(),
        token.t0_sample.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "t1_sample".to_string(),
        token.t1_sample.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "t0_ms".to_string(),
        t0_ms.map(Value::from).unwrap_or(Value::Null),
    );
    map.insert(
        "t1_ms".to_string(),
        t1_ms.map(Value::from).unwrap_or(Value::Null),
    );
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::{Duration, Instant};

    #[test]
    fn stalled_subscriber_is_dropped_without_blocking_publish() {
        let hub = Broadcaster::with_capacity(2);
        let (id, subscriber) = hub.register(SubscriptionFilter {
            events: true,
            tokens: false,
            output: false,
        });
        let event = Event::lifecycle(
            "tag",
            0,
            "recording",
            None,
            Map::new(),
            json!({}),
        );
        let started = Instant::now();
        for _ in 0..3 {
            hub.publish_event(&event);
        }
        assert!(started.elapsed() < Duration::from_millis(100));
        assert!(subscriber.is_closed());
        assert!(subscriber.next_message().is_none());
        assert_eq!(hub.subscriber_count(), 0);
        let _ = id;
    }
}
