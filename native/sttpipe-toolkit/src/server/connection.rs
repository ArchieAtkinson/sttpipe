use super::broadcaster::{parse_topics, Broadcaster};
use super::{MAX_CONNECTIONS, MAX_REQUEST_LINE_BYTES, SUBSCRIBER_WRITE_TIMEOUT};
use serde_json::{Map, Value};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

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
#[path = "connection_tests.rs"]
mod tests;
