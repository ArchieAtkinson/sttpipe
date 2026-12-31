use crate::stream::{CoreSink, Event, OutputOp};
use crate::tokens::Token;
use serde_json::{Map, Value};
use std::collections::VecDeque;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

/// Default capacity of one subscriber's outbound queue, in stream messages.
pub const SUBSCRIBER_QUEUE_CAPACITY: usize = 256;
/// Maximum accepted length of one request line, including its newline.
pub const MAX_REQUEST_LINE_BYTES: usize = 64 * 1024;
/// Maximum concurrent socket connections accepted before new ones are closed.
pub const MAX_CONNECTIONS: usize = 64;
const SUBSCRIBER_WRITE_TIMEOUT: Duration = Duration::from_millis(250);

pub fn send_command(
    socket_path: &Path,
    command: &str,
    timeout: Duration,
    fields: Map<String, Value>,
) -> Result<Value, String> {
    let mut request = Map::new();
    request.insert("cmd".to_string(), Value::String(command.to_string()));
    for (key, value) in fields {
        request.insert(key, value);
    }
    let mut payload = serde_json::to_vec(&Value::Object(request)).map_err(|e| e.to_string())?;
    payload.push(b'\n');

    let mut stream = UnixStream::connect(socket_path).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream.write_all(&payload).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut chunks = Vec::new();
    let mut buffer = [0u8; 65536];
    while !chunks.ends_with(b"\n") {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => chunks.extend_from_slice(&buffer[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    let text = String::from_utf8_lossy(&chunks).trim().to_string();
    if text.is_empty() {
        return Err("daemon closed the connection without a reply".to_string());
    }
    let line = text.lines().next().unwrap_or("");
    serde_json::from_str::<Value>(line).map_err(|e| e.to_string())
}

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
struct SubscriptionFilter {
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

fn parse_topics(value: Option<&Value>) -> Result<(SubscriptionFilter, Vec<String>), String> {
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

struct Subscriber {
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

    fn close(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        state.queue.clear();
        self.cv.notify_all();
    }

    fn is_closed(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
    }

    fn next_message(&self) -> Option<Arc<Value>> {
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

    fn register(&self, filter: SubscriptionFilter) -> (u64, Arc<Subscriber>) {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let subscriber = Arc::new(Subscriber::new(id, filter));
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .subscribers
            .push(Arc::clone(&subscriber));
        (id, subscriber)
    }

    fn unregister(&self, id: u64) {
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

fn token_message(token: &Token) -> Value {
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

    fn level(&self, level: f32, at_sample: i64) {
        self.inner.level(level, at_sample);
    }

    fn flush_plugin_events(&self) -> bool {
        self.inner.flush_plugin_events()
    }
}

pub struct Server {
    socket_path: PathBuf,
    listener: UnixListener,
    handler: Arc<dyn Fn(Value) -> Value + Send + Sync>,
    lock: Arc<Mutex<()>>,
    stop: Arc<AtomicBool>,
    broadcaster: Arc<Broadcaster>,
    connections: Arc<AtomicUsize>,
}

impl Server {
    pub fn bind(
        socket_path: &Path,
        handler: Arc<dyn Fn(Value) -> Value + Send + Sync>,
    ) -> io::Result<Self> {
        Self::bind_with_broadcaster(socket_path, handler, Arc::new(Broadcaster::new()))
    }

    pub fn bind_with_broadcaster(
        socket_path: &Path,
        handler: Arc<dyn Fn(Value) -> Value + Send + Sync>,
        broadcaster: Arc<Broadcaster>,
    ) -> io::Result<Self> {
        match fs::remove_file(socket_path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = UnixListener::bind(socket_path)?;
        fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            socket_path: socket_path.to_path_buf(),
            listener,
            handler,
            lock: Arc::new(Mutex::new(())),
            stop: Arc::new(AtomicBool::new(false)),
            broadcaster,
            connections: Arc::new(AtomicUsize::new(0)),
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn broadcaster(&self) -> Arc<Broadcaster> {
        Arc::clone(&self.broadcaster)
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.broadcaster.close();
    }

    pub fn serve_forever(&self) {
        while !self.stop.load(Ordering::SeqCst) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    if self.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
                        self.connections.fetch_sub(1, Ordering::SeqCst);
                        drop(stream);
                        continue;
                    }
                    let handler = Arc::clone(&self.handler);
                    let lock = Arc::clone(&self.lock);
                    let broadcaster = Arc::clone(&self.broadcaster);
                    let connections = Arc::clone(&self.connections);
                    thread::spawn(move || {
                        let _guard = ConnectionGuard(connections);
                        handle_connection(stream, handler, lock, broadcaster);
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    if self.stop.load(Ordering::SeqCst) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
}

struct ConnectionGuard(Arc<AtomicUsize>);

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

enum LineRead {
    Line(Vec<u8>),
    TooLong,
    Eof,
}

fn read_bounded_line<R: BufRead>(reader: &mut R, max: usize) -> io::Result<LineRead> {
    let mut line = Vec::new();
    loop {
        let available = loop {
            match reader.fill_buf() {
                Ok(available) => break available,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        };
        if available.is_empty() {
            return Ok(if line.is_empty() {
                LineRead::Eof
            } else {
                LineRead::Line(line)
            });
        }
        if let Some(position) = available.iter().position(|&byte| byte == b'\n') {
            if line.len() + position + 1 > max {
                reader.consume(position + 1);
                return Ok(LineRead::TooLong);
            }
            line.extend_from_slice(&available[..=position]);
            reader.consume(position + 1);
            return Ok(LineRead::Line(line));
        }
        let length = available.len();
        if line.len() + length >= max {
            reader.consume(length);
            return Ok(LineRead::TooLong);
        }
        line.extend_from_slice(available);
        reader.consume(length);
    }
}

fn error_reply(message: String) -> Value {
    let mut map = Map::new();
    map.insert("ok".to_string(), Value::Bool(false));
    map.insert("error".to_string(), Value::String(message));
    Value::Object(map)
}

fn write_line(stream: &mut UnixStream, value: &Value) -> io::Result<()> {
    let mut output = serde_json::to_vec(value)
        .unwrap_or_else(|error| serde_json::to_vec(&error_reply(error.to_string())).unwrap());
    output.push(b'\n');
    stream.write_all(&output)?;
    stream.flush()
}

fn handle_connection(
    mut stream: UnixStream,
    handler: Arc<dyn Fn(Value) -> Value + Send + Sync>,
    lock: Arc<Mutex<()>>,
    broadcaster: Arc<Broadcaster>,
) {
    let reader_stream = match stream.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    };
    let mut reader = BufReader::new(reader_stream);
    loop {
        let line = match read_bounded_line(&mut reader, MAX_REQUEST_LINE_BYTES) {
            Ok(LineRead::Line(line)) => line,
            Ok(LineRead::Eof) => return,
            Ok(LineRead::TooLong) => {
                let _ = stream.set_write_timeout(Some(SUBSCRIBER_WRITE_TIMEOUT));
                let _ = write_line(
                    &mut stream,
                    &error_reply("request line exceeds maximum size".to_string()),
                );
                return;
            }
            Err(_) => return,
        };
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            continue;
        }
        let request = match serde_json::from_slice::<Value>(&line) {
            Ok(request) => request,
            Err(error) => {
                if write_line(&mut stream, &error_reply(error.to_string())).is_err() {
                    return;
                }
                continue;
            }
        };
        if request.get("cmd").and_then(Value::as_str) == Some("subscribe") {
            let topics = match parse_topics(request.get("topics")) {
                Ok((filter, topic_names)) => (filter, topic_names),
                Err(error) => {
                    let _ = write_line(&mut stream, &error_reply(error));
                    continue;
                }
            };
            let (filter, topic_names) = topics;
            let (id, subscriber) = broadcaster.register(filter);
            let ack = serde_json::json!({"ok": true, "topics": topic_names});
            if write_line(&mut stream, &ack).is_err() {
                subscriber.close();
                broadcaster.unregister(id);
                return;
            }
            if stream
                .set_write_timeout(Some(SUBSCRIBER_WRITE_TIMEOUT))
                .is_err()
            {
                subscriber.close();
                broadcaster.unregister(id);
                return;
            }
            let monitor_subscriber = Arc::clone(&subscriber);
            thread::spawn(move || {
                let mut buffer = [0u8; 64];
                loop {
                    match reader.get_mut().read(&mut buffer) {
                        Ok(0) => break,
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
                monitor_subscriber.close();
            });
            while let Some(message) = subscriber.next_message() {
                if write_line(&mut stream, &message).is_err() {
                    break;
                }
            }
            subscriber.close();
            broadcaster.unregister(id);
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return;
        }
        let reply = {
            let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            handler(request)
        };
        if write_line(&mut stream, &reply).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatting::Tag;
    use crate::stream::{Event, OutputOp};
    use crate::tokens::Token;
    use serde_json::{json, Map, Value};
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-server-test-{}-{}",
            std::process::id(),
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    type Handler = Arc<dyn Fn(Value) -> Value + Send + Sync>;

    #[derive(Default)]
    struct FakeState {
        state: String,
        current_tag: String,
        calls: Vec<(String, String)>,
    }

    impl FakeState {
        fn new() -> Self {
            Self {
                state: "idle".to_string(),
                current_tag: "prose".to_string(),
                calls: Vec::new(),
            }
        }

        fn reply(&self, extra: Option<(&str, Value)>) -> Value {
            let mut map = Map::new();
            map.insert("ok".to_string(), Value::Bool(true));
            map.insert("state".to_string(), Value::String(self.state.clone()));
            map.insert("tag".to_string(), Value::String(self.current_tag.clone()));
            map.insert("input_level".to_string(), json!(0.0));
            map.insert(
                "display".to_string(),
                json!({"demo.mode": {"type": "badge", "text": "idle"}}),
            );
            if let Some((key, value)) = extra {
                map.insert(key.to_string(), value);
            }
            Value::Object(map)
        }
    }

    fn fake_handler(state: Arc<Mutex<FakeState>>) -> Handler {
        Arc::new(move |request: Value| {
            let mut state = state.lock().unwrap();
            let cmd = request.get("cmd").and_then(Value::as_str);
            match cmd {
                Some("status") => {
                    state.calls.push(("status".to_string(), String::new()));
                    state.reply(None)
                }
                Some("timeline") => {
                    state.calls.push(("timeline".to_string(), String::new()));
                    state.reply(Some((
                        "events",
                        json!([{"name": "tag", "at_sample": 16000, "at_ms": 1000.0, "data": {"name": "thought"}}]),
                    )))
                }
                Some("display") => {
                    state.calls.push(("display".to_string(), String::new()));
                    json!({"ok": true, "items": {"demo.mode": {"type": "badge", "text": "idle"}}})
                }
                Some("session-toggle") => {
                    state.calls.push(("toggle".to_string(), String::new()));
                    state.state = if state.state == "idle" {
                        "recording".to_string()
                    } else {
                        "idle".to_string()
                    };
                    state.reply(None)
                }
                Some("tag") => {
                    let name = request
                        .get("tag")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    state.calls.push(("tag".to_string(), name.clone()));
                    state.current_tag = name;
                    state.reply(None)
                }
                Some("command") => {
                    let name = request
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = request
                        .get("args")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    state.calls.push(("command".to_string(), name));
                    state.reply(Some(("args", args)))
                }
                other => {
                    let mut map = Map::new();
                    map.insert("ok".to_string(), Value::Bool(false));
                    map.insert(
                        "error".to_string(),
                        Value::String(format!("unknown command: {}", other.unwrap_or(""))),
                    );
                    Value::Object(map)
                }
            }
        })
    }

    struct Running {
        dir: PathBuf,
        sock: PathBuf,
        server: Arc<Server>,
        broadcaster: Arc<Broadcaster>,
        join: Option<thread::JoinHandle<()>>,
    }

    impl Running {
        fn start(handler: Handler) -> Self {
            Self::start_with(handler, Arc::new(Broadcaster::new()))
        }

        fn start_with(handler: Handler, broadcaster: Arc<Broadcaster>) -> Self {
            Self::start_in(temp_dir(), handler, broadcaster)
        }

        fn start_in(dir: PathBuf, handler: Handler, broadcaster: Arc<Broadcaster>) -> Self {
            let sock = dir.join("vb.sock");
            let server = Arc::new(
                Server::bind_with_broadcaster(&sock, handler, Arc::clone(&broadcaster)).unwrap(),
            );
            let serve = Arc::clone(&server);
            let join = thread::spawn(move || serve.serve_forever());
            Self {
                dir,
                sock,
                server,
                broadcaster,
                join: Some(join),
            }
        }

        fn sock(&self) -> &Path {
            &self.sock
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.server.shutdown();
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn send(sock: &Path, command: &str, fields: Map<String, Value>) -> Value {
        send_command(sock, command, Duration::from_secs(2), fields).unwrap()
    }

    fn read_line(reader: &mut BufReader<UnixStream>) -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(!line.trim().is_empty(), "connection closed without a line");
        serde_json::from_str(line.trim()).unwrap()
    }

    fn assert_closed_without_reply(reader: &mut BufReader<UnixStream>) {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {}
            Ok(_) => panic!("expected closed connection, got reply: {line:?}"),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(error) => panic!("unexpected read error: {error}"),
        }
    }

    #[test]
    fn roundtrip_control_and_queries() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state.clone()));
        assert_eq!(
            send(running.sock(), "status", Map::new()),
            json!({
                "ok": true,
                "state": "idle",
                "tag": "prose",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
            })
        );
        assert_eq!(
            send(running.sock(), "timeline", Map::new()),
            json!({
                "ok": true,
                "state": "idle",
                "tag": "prose",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
                "events": [{"name": "tag", "at_sample": 16000, "at_ms": 1000.0, "data": {"name": "thought"}}],
            })
        );
        assert_eq!(
            send(running.sock(), "display", Map::new()),
            json!({"ok": true, "items": {"demo.mode": {"type": "badge", "text": "idle"}}})
        );
        assert_eq!(
            send(running.sock(), "session-toggle", Map::new()),
            json!({
                "ok": true,
                "state": "recording",
                "tag": "prose",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
            })
        );
        let mut fields = Map::new();
        fields.insert("tag".to_string(), json!("thought"));
        assert_eq!(
            send(running.sock(), "tag", fields),
            json!({
                "ok": true,
                "state": "recording",
                "tag": "thought",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
            })
        );
        let mut fields = Map::new();
        fields.insert("name".to_string(), json!("end-paragraph"));
        fields.insert("args".to_string(), json!({"force": true}));
        assert_eq!(
            send(running.sock(), "command", fields),
            json!({
                "ok": true,
                "state": "recording",
                "tag": "thought",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
                "args": {"force": true},
            })
        );
        assert_eq!(
            state.lock().unwrap().calls,
            vec![
                ("status".to_string(), String::new()),
                ("timeline".to_string(), String::new()),
                ("display".to_string(), String::new()),
                ("toggle".to_string(), String::new()),
                ("tag".to_string(), "thought".to_string()),
                ("command".to_string(), "end-paragraph".to_string()),
            ]
        );
    }

    #[test]
    fn unknown_command() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        assert_eq!(
            send(running.sock(), "bogus", Map::new()),
            json!({"ok": false, "error": "unknown command: bogus"})
        );
    }

    #[test]
    fn requests_are_serialized() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let done = Arc::new(AtomicBool::new(false));
        let done_handler = done.clone();
        let handler: Handler = Arc::new(move |request: Value| {
            let cmd = request.get("cmd").and_then(Value::as_str);
            match cmd {
                Some("command") => {
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    done_handler.store(true, Ordering::SeqCst);
                    json!({"ok": true, "state": "idle", "tag": "prose"})
                }
                Some("status") => json!({"ok": true, "state": "idle", "tag": "prose"}),
                other => json!({"ok": false, "error": format!("unknown command: {}", other.unwrap_or(""))}),
            }
        });
        let running = Running::start(handler);
        let sock = running.sock().to_path_buf();

        let first_sock = sock.clone();
        let first = thread::spawn(move || {
            let mut fields = Map::new();
            fields.insert("name".to_string(), json!("blocking"));
            send_command(&first_sock, "command", Duration::from_secs(2), fields)
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second_sock = sock.clone();
        let second = thread::spawn(move || {
            send_command(&second_sock, "status", Duration::from_secs(2), Map::new())
        });
        thread::sleep(Duration::from_millis(200));
        assert!(!done.load(Ordering::SeqCst));
        assert!(!second.is_finished());
        release_tx.send(()).unwrap();
        let first_result = first.join().unwrap().unwrap();
        let second_result = second.join().unwrap().unwrap();
        assert!(done.load(Ordering::SeqCst));
        assert_eq!(first_result, json!({"ok": true, "state": "idle", "tag": "prose"}));
        assert_eq!(second_result, json!({"ok": true, "state": "idle", "tag": "prose"}));
    }

    #[test]
    fn client_disconnect_is_ignored() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client.write_all(b"{\"cmd\": \"status\"}\n").unwrap();
        drop(client);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            send(running.sock(), "status", Map::new())["state"],
            json!("idle")
        );
    }

    #[test]
    fn request_without_newline_replies_once() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client.write_all(b"{\"cmd\": \"status\"}").unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        let text = String::from_utf8(response).unwrap();
        assert_eq!(text.lines().count(), 1, "response: {text:?}");
        let value: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(value["state"], json!("idle"));
    }

    #[test]
    fn multiple_requests_on_one_connection() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"{\"cmd\":\"status\"}\n{\"cmd\":\"display\"}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        assert_eq!(read_line(&mut reader)["state"], json!("idle"));
        assert_eq!(
            read_line(&mut reader)["items"]["demo.mode"]["type"],
            json!("badge")
        );
    }

    #[test]
    fn subscribe_streams_selected_topics() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let broadcaster = Arc::clone(&running.broadcaster);
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"{\"cmd\":\"subscribe\",\"topics\":[\"events\",\"tokens\"]}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        assert_eq!(
            read_line(&mut reader),
            json!({"ok": true, "topics": ["events", "tokens"]})
        );

        broadcaster.publish_output(&OutputOp::Append {
            segment: Some(0),
            text: "not-selected".to_string(),
        });
        let mut data = Map::new();
        data.insert("name".to_string(), json!("thought"));
        let event = Event::lifecycle(
            "tag",
            16000,
            "recording",
            Some(Tag::new("thought")),
            data,
            json!({}),
        );
        broadcaster.publish_event(&event);
        broadcaster.publish_token(&Token {
            text: "hi".to_string(),
            segment: 1,
            tag: Some(Tag::new("thought")),
            t0_sample: Some(8000),
            t1_sample: Some(16000),
        });
        assert_eq!(
            read_line(&mut reader),
            json!({
                "type": "event",
                "name": "tag",
                "at_sample": 16000,
                "at_ms": 1000.0,
                "state": "recording",
                "tag": "thought",
                "data": {"name": "thought"},
            })
        );
        assert_eq!(
            read_line(&mut reader),
            json!({
                "type": "token",
                "text": "hi",
                "segment": 1,
                "tag": "thought",
                "t0_sample": 8000,
                "t1_sample": 16000,
                "t0_ms": 500.0,
                "t1_ms": 1000.0,
            })
        );
    }

    #[test]
    fn subscribe_defaults_to_all_topics_and_streams_output() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let broadcaster = Arc::clone(&running.broadcaster);
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client.write_all(b"{\"cmd\":\"subscribe\"}\n").unwrap();
        let mut reader = BufReader::new(client);
        assert_eq!(
            read_line(&mut reader),
            json!({"ok": true, "topics": ["events", "tokens", "output"]})
        );
        broadcaster.publish_output(&OutputOp::Append {
            segment: Some(2),
            text: "hello".to_string(),
        });
        assert_eq!(
            read_line(&mut reader),
            json!({"type": "output", "op": "append", "segment": 2, "text": "hello"})
        );
    }

    #[test]
    fn subscribe_rejects_unknown_topic() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"{\"cmd\":\"subscribe\",\"topics\":[\"bogus\"]}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        let reply = read_line(&mut reader);
        assert_eq!(reply["ok"], json!(false));
        assert!(reply["error"]
            .as_str()
            .unwrap()
            .contains("unknown subscribe topic: bogus"));
    }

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

    #[test]
    fn stale_socket_file_is_replaced() {
        let dir = temp_dir();
        let sock = dir.join("vb.sock");
        fs::write(&sock, "stale").unwrap();
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start_in(dir, fake_handler(state), Arc::new(Broadcaster::new()));
        assert_eq!(
            send(running.sock(), "status", Map::new())["state"],
            json!("idle")
        );
    }

    #[test]
    fn socket_mode_is_0600() {
        let dir = temp_dir();
        let sock = dir.join("vb.sock");
        let state = Arc::new(Mutex::new(FakeState::new()));
        let server = Server::bind(&sock, fake_handler(state)).unwrap();
        let mode = fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_json_reply_keeps_connection_usable() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"not json\n{\"cmd\":\"status\"}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        let error = read_line(&mut reader);
        assert_eq!(error["ok"], json!(false));
        assert!(error["error"].as_str().unwrap().contains("expected"));
        let status = read_line(&mut reader);
        assert_eq!(status["ok"], json!(true));
        assert_eq!(status["state"], json!("idle"));
    }

    #[test]
    fn subscribe_rejects_non_array_and_non_string_topics() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(
                b"{\"cmd\":\"subscribe\",\"topics\":\"events\"}\n\
                  {\"cmd\":\"subscribe\",\"topics\":[\"events\",7]}\n\
                  {\"cmd\":\"status\"}\n",
            )
            .unwrap();
        let mut reader = BufReader::new(client);
        for _ in 0..2 {
            let reply = read_line(&mut reader);
            assert_eq!(reply["ok"], json!(false));
            assert_eq!(
                reply["error"],
                json!("subscribe topics must be a list of strings")
            );
        }
        assert_eq!(read_line(&mut reader)["state"], json!("idle"));
    }

    #[test]
    fn oversized_request_line_errors_and_server_remains_usable() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        for terminate in [true, false] {
            let mut client = UnixStream::connect(running.sock()).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            client
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut payload = format!(
                "{{\"cmd\":\"status\",\"pad\":\"{}\"",
                "x".repeat(MAX_REQUEST_LINE_BYTES + 1024)
            );
            if terminate {
                payload.push_str("}\n");
            }
            let _ = client.write_all(payload.as_bytes());
            let mut reader = BufReader::new(client);
            let reply = read_line(&mut reader);
            assert_eq!(reply["ok"], json!(false));
            assert_eq!(
                reply["error"],
                json!("request line exceeds maximum size")
            );
            assert_closed_without_reply(&mut reader);
        }
        assert_eq!(
            send(running.sock(), "status", Map::new())["state"],
            json!("idle")
        );
    }

    struct ChunkReader<'a> {
        data: &'a [u8],
        pos: usize,
        chunk: usize,
    }

    impl Read for ChunkReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = self.fill_buf()?;
            let count = available.len().min(buf.len());
            buf[..count].copy_from_slice(&available[..count]);
            self.consume(count);
            Ok(count)
        }
    }

    impl BufRead for ChunkReader<'_> {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            let end = (self.pos + self.chunk).min(self.data.len());
            Ok(&self.data[self.pos..end])
        }

        fn consume(&mut self, amount: usize) {
            self.pos = (self.pos + amount).min(self.data.len());
        }
    }

    #[test]
    fn read_bounded_line_boundaries_and_chunks() {
        // Exact fit including newline is accepted even when split across chunks.
        let mut reader = ChunkReader {
            data: b"abcdefg\n",
            pos: 0,
            chunk: 3,
        };
        match read_bounded_line(&mut reader, 8).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"abcdefg\n"),
            _ => panic!("expected exact-fit line"),
        }
        assert!(matches!(
            read_bounded_line(&mut reader, 8).unwrap(),
            LineRead::Eof
        ));

        // One byte over the including-newline limit is rejected.
        let mut reader = ChunkReader {
            data: b"abcdefgh\n",
            pos: 0,
            chunk: 3,
        };
        assert!(matches!(
            read_bounded_line(&mut reader, 8).unwrap(),
            LineRead::TooLong
        ));

        // Without a newline, max-1 bytes is accepted at EOF; max bytes is too long.
        let mut reader = ChunkReader {
            data: b"abcd",
            pos: 0,
            chunk: 2,
        };
        match read_bounded_line(&mut reader, 5).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"abcd"),
            _ => panic!("expected partial line at EOF"),
        }
        let mut reader = ChunkReader {
            data: b"abcde",
            pos: 0,
            chunk: 2,
        };
        assert!(matches!(
            read_bounded_line(&mut reader, 5).unwrap(),
            LineRead::TooLong
        ));

        // Overflow triggered mid-chunk consumes that chunk and leaves the
        // remaining bytes for the next read.
        let mut reader = ChunkReader {
            data: b"123456\nok\n",
            pos: 0,
            chunk: 2,
        };
        assert!(matches!(
            read_bounded_line(&mut reader, 5).unwrap(),
            LineRead::TooLong
        ));
        match read_bounded_line(&mut reader, 5).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"\n"),
            _ => panic!("expected leftover newline line"),
        }
        match read_bounded_line(&mut reader, 5).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"ok\n"),
            _ => panic!("expected following line"),
        }
    }

    #[test]
    fn connection_cap_rejects_extra_and_recovers() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut clients = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            let mut client = UnixStream::connect(running.sock()).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            client.write_all(b"{\"cmd\":\"status\"}\n").unwrap();
            {
                let mut reader = BufReader::new(client.try_clone().unwrap());
                assert_eq!(read_line(&mut reader)["state"], json!("idle"));
            }
            clients.push(client);
        }

        // One more connection is accepted then closed without a reply.
        let mut extra = UnixStream::connect(running.sock()).unwrap();
        extra
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let _ = extra.write_all(b"{\"cmd\":\"status\"}\n");
        let mut extra_reader = BufReader::new(extra.try_clone().unwrap());
        assert_closed_without_reply(&mut extra_reader);
        drop(extra_reader);
        drop(extra);

        // Existing connections remain usable.
        {
            let mut reader = BufReader::new(clients[0].try_clone().unwrap());
            clients[0].write_all(b"{\"cmd\":\"status\"}\n").unwrap();
            assert_eq!(read_line(&mut reader)["state"], json!("idle"));
        }

        // After closing existing connections, a new one is accepted.
        drop(clients);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut recovered = false;
        while Instant::now() < deadline {
            if let Ok(reply) =
                send_command(running.sock(), "status", Duration::from_millis(500), Map::new())
            {
                assert_eq!(reply["state"], json!("idle"));
                recovered = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(recovered, "connection slot should free after clients close");
    }
}
