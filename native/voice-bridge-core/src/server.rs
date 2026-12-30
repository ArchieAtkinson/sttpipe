use serde_json::{Map, Value};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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

pub struct Server {
    socket_path: PathBuf,
    listener: UnixListener,
    handler: Arc<dyn Fn(Value) -> Value + Send + Sync>,
    lock: Arc<Mutex<()>>,
    stop: Arc<AtomicBool>,
}

impl Server {
    pub fn bind(
        socket_path: &Path,
        handler: Arc<dyn Fn(Value) -> Value + Send + Sync>,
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
        })
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    pub fn serve_forever(&self) {
        while !self.stop.load(Ordering::SeqCst) {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let handler = Arc::clone(&self.handler);
                    let lock = Arc::clone(&self.lock);
                    thread::spawn(move || handle_connection(stream, handler, lock));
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

fn error_reply(message: String) -> Value {
    let mut map = Map::new();
    map.insert("ok".to_string(), Value::Bool(false));
    map.insert("error".to_string(), Value::String(message));
    Value::Object(map)
}

fn handle_connection(
    mut stream: UnixStream,
    handler: Arc<dyn Fn(Value) -> Value + Send + Sync>,
    lock: Arc<Mutex<()>>,
) {
    let reader_stream = match stream.try_clone() {
        Ok(stream) => stream,
        Err(_) => return,
    };
    let mut reader = BufReader::new(reader_stream);
    let mut line = Vec::new();
    match reader.read_until(b'\n', &mut line) {
        Ok(0) => return,
        Ok(_) => {}
        Err(_) => return,
    }
    if line.is_empty() {
        return;
    }
    let reply = match serde_json::from_slice::<Value>(&line) {
        Ok(request) => {
            let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            handler(request)
        }
        Err(error) => error_reply(error.to_string()),
    };
    let mut output = match serde_json::to_vec(&reply) {
        Ok(bytes) => bytes,
        Err(error) => match serde_json::to_vec(&error_reply(error.to_string())) {
            Ok(bytes) => bytes,
            Err(_) => return,
        },
    };
    output.push(b'\n');
    let _ = stream.write_all(&output).and_then(|_| stream.flush());
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Map, Value};
    use std::fs;
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread;
    use std::time::Duration;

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
        calls: Vec<String>,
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
                Some("status") => state.reply(None),
                Some("session-toggle") => {
                    state.calls.push("toggle".to_string());
                    state.state = if state.state == "idle" {
                        "recording".to_string()
                    } else {
                        "idle".to_string()
                    };
                    state.reply(None)
                }
                Some("end-paragraph") => {
                    state.calls.push("end-paragraph".to_string());
                    state.reply(None)
                }
                Some("tag") => {
                    let name = request
                        .get("tag")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    state.calls.push(format!("tag:{name}"));
                    state.current_tag = name;
                    state.reply(None)
                }
                Some("marker") => {
                    state.calls.push("marker".to_string());
                    state.reply(Some(("marker", json!(1))))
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
        join: Option<thread::JoinHandle<()>>,
    }

    impl Running {
        fn start(handler: Handler) -> Self {
            Self::start_in(temp_dir(), handler)
        }

        fn start_in(dir: PathBuf, handler: Handler) -> Self {
            let sock = dir.join("vb.sock");
            let server = Arc::new(Server::bind(&sock, handler).unwrap());
            let serve = Arc::clone(&server);
            let join = thread::spawn(move || serve.serve_forever());
            Self {
                dir,
                sock,
                server,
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

    #[test]
    fn roundtrip() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state.clone()));
        assert_eq!(
            send(running.sock(), "session-toggle", Map::new()),
            json!({"ok": true, "state": "recording", "tag": "prose"})
        );
        let mut fields = Map::new();
        fields.insert("tag".to_string(), json!("thought"));
        assert_eq!(
            send(running.sock(), "tag", fields),
            json!({"ok": true, "state": "recording", "tag": "thought"})
        );
        assert_eq!(
            send(running.sock(), "marker", Map::new()),
            json!({"ok": true, "state": "recording", "tag": "thought", "marker": 1})
        );
        assert_eq!(
            send(running.sock(), "end-paragraph", Map::new()),
            json!({"ok": true, "state": "recording", "tag": "thought"})
        );
        assert_eq!(
            state.lock().unwrap().calls,
            vec!["toggle", "tag:thought", "marker", "end-paragraph"]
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
                Some("end-paragraph") => {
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
            send_command(&first_sock, "end-paragraph", Duration::from_secs(2), Map::new())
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
            send(running.sock(), "status", Map::new()),
            json!({"ok": true, "state": "idle", "tag": "prose"})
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
        assert_eq!(value, json!({"ok": true, "state": "idle", "tag": "prose"}));
    }

    #[test]
    fn stale_socket_file_is_replaced() {
        let dir = temp_dir();
        let sock = dir.join("vb.sock");
        fs::write(&sock, "stale").unwrap();
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start_in(dir, fake_handler(state));
        assert_eq!(
            send(running.sock(), "status", Map::new()),
            json!({"ok": true, "state": "idle", "tag": "prose"})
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
}
