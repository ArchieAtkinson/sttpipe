use crate::tokens::SttToken;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Write};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

fn send_signal(pid: u32, signal: i32) {
    unsafe {
        kill(pid as i32, signal);
    }
}

fn wait_with_timeout(proc: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match proc.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {}
            Err(_) => return false,
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

pub struct SttCallbacks {
    pub on_update: Arc<dyn Fn(u64, String, String, Vec<SttToken>) + Send + Sync>,
    pub on_final: Arc<dyn Fn(u64, String, Vec<SttToken>) + Send + Sync>,
    pub on_error: Arc<dyn Fn(String) + Send + Sync>,
    pub on_ready: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub trait SttBackend: Send {
    fn start(&mut self, callbacks: SttCallbacks) -> io::Result<()>;
    fn begin(&self, stream: u64, spec: Value);
    fn feed(&self, stream: u64, samples: &[u8]);
    fn end(&self, stream: u64);
    fn cancel(&self, stream: u64);
    fn close(&mut self);
}

impl SttBackend for SttProcess {
    fn start(&mut self, callbacks: SttCallbacks) -> io::Result<()> {
        SttProcess::start(self, callbacks)
    }
    fn begin(&self, stream: u64, spec: Value) {
        SttProcess::begin(self, stream, spec)
    }
    fn feed(&self, stream: u64, samples: &[u8]) {
        SttProcess::feed(self, stream, samples)
    }
    fn end(&self, stream: u64) {
        SttProcess::end(self, stream)
    }
    fn cancel(&self, stream: u64) {
        SttProcess::cancel(self, stream)
    }
    fn close(&mut self) {
        SttProcess::close(self)
    }
}

impl Clone for SttCallbacks {
    fn clone(&self) -> Self {
        Self {
            on_update: Arc::clone(&self.on_update),
            on_final: Arc::clone(&self.on_final),
            on_error: Arc::clone(&self.on_error),
            on_ready: self.on_ready.as_ref().map(Arc::clone),
        }
    }
}

enum Outgoing {
    Line(Value),
    Stop,
}

type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct SttProcess {
    command: Vec<String>,
    log: LogFn,
    proc: Option<Child>,
    sender: Option<Sender<Outgoing>>,
    writer: Option<JoinHandle<()>>,
    reader: Option<JoinHandle<()>>,
    stderr: Option<JoinHandle<()>>,
    closing: Arc<AtomicBool>,
}

impl SttProcess {
    pub fn new(command: Vec<String>, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        Self {
            command,
            log,
            proc: None,
            sender: None,
            writer: None,
            reader: None,
            stderr: None,
            closing: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn started(&self) -> bool {
        self.proc.is_some()
    }

    pub fn start(&mut self, callbacks: SttCallbacks) -> io::Result<()> {
        if self.proc.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "stt worker already started",
            ));
        }
        if self.command.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "empty stt worker command",
            ));
        }
        let mut command = Command::new(&self.command[0]);
        command
            .args(&self.command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Other, "stt worker stdin unavailable")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Other, "stt worker stdout unavailable")
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::Other, "stt worker stderr unavailable")
        })?;
        self.closing.store(false, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel::<Outgoing>();
        let writer_closing = Arc::clone(&self.closing);
        let writer_errors = Arc::clone(&callbacks.on_error);
        let writer = thread::spawn(move || {
            write_loop(stdin, rx, writer_closing, writer_errors);
        });
        let reader_callbacks = callbacks.clone();
        let reader_closing = Arc::clone(&self.closing);
        let reader = thread::spawn(move || {
            read_loop(stdout, reader_closing, reader_callbacks);
        });
        let log = Arc::clone(&self.log);
        let stderr_thread = thread::spawn(move || {
            stderr_loop(stderr, log);
        });
        self.proc = Some(child);
        self.sender = Some(tx);
        self.writer = Some(writer);
        self.reader = Some(reader);
        self.stderr = Some(stderr_thread);
        Ok(())
    }

    fn send(&self, message: Value) {
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        if let Some(sender) = &self.sender {
            let _ = sender.send(Outgoing::Line(message));
        }
    }

    pub fn begin(&self, segment: u64, stream: Value) {
        self.send(json!({"cmd": "begin", "segment": segment, "stream": stream}));
    }

    pub fn feed(&self, segment: u64, samples: &[u8]) {
        let pcm = STANDARD.encode(samples);
        self.send(json!({"cmd": "audio", "segment": segment, "pcm": pcm}));
    }

    pub fn end(&self, segment: u64) {
        self.send(json!({"cmd": "end", "segment": segment}));
    }

    pub fn cancel(&self, segment: u64) {
        self.send(json!({"cmd": "cancel", "segment": segment}));
    }

    pub fn close(&mut self) {
        self.closing.store(true, Ordering::SeqCst);
        if let Some(sender) = self.sender.take() {
            let _ = sender.send(Outgoing::Line(json!({"cmd": "shutdown"})));
            let _ = sender.send(Outgoing::Stop);
        }
        if let Some(writer) = self.writer.take() {
            join_with_timeout(writer, Duration::from_secs(1));
        }
        if let Some(mut proc) = self.proc.take() {
            if !wait_with_timeout(&mut proc, Duration::from_secs(1)) {
                send_signal(proc.id(), SIGTERM);
                if !wait_with_timeout(&mut proc, Duration::from_secs(1)) {
                    send_signal(proc.id(), SIGKILL);
                    let _ = proc.wait();
                }
            }
        }
        if let Some(reader) = self.reader.take() {
            join_with_timeout(reader, Duration::from_secs(1));
        }
        if let Some(stderr) = self.stderr.take() {
            join_with_timeout(stderr, Duration::from_secs(1));
        }
    }
}

impl Drop for SttProcess {
    fn drop(&mut self) {
        self.close();
    }
}

fn join_with_timeout(handle: JoinHandle<()>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
    let _ = handle.join();
}

fn write_loop(
    mut stdin: ChildStdin,
    rx: Receiver<Outgoing>,
    closing: Arc<AtomicBool>,
    on_error: Arc<dyn Fn(String) + Send + Sync>,
) {
    while let Ok(message) = rx.recv() {
        match message {
            Outgoing::Stop => break,
            Outgoing::Line(value) => {
                let line = match serde_json::to_string(&value) {
                    Ok(line) => line,
                    Err(error) => {
                        if !closing.load(Ordering::SeqCst) {
                            on_error(error.to_string());
                        }
                        break;
                    }
                };
                if let Err(error) = stdin
                    .write_all(line.as_bytes())
                    .and_then(|_| stdin.write_all(b"\n"))
                    .and_then(|_| stdin.flush())
                {
                    if !closing.load(Ordering::SeqCst) {
                        on_error(error.to_string());
                    }
                    break;
                }
            }
        }
    }
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map(|i| i + 1)
        .unwrap_or(start);
    &bytes[start..end]
}

fn stderr_loop(stderr: ChildStderr, log: LogFn) {
    let mut reader = BufReader::new(stderr);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) => break,
            Ok(_) => {
                let text = String::from_utf8_lossy(&raw);
                let line = text.trim_end();
                if !line.is_empty() {
                    log(line);
                }
            }
            Err(_) => break,
        }
    }
}

fn read_loop(stdout: ChildStdout, closing: Arc<AtomicBool>, callbacks: SttCallbacks) {
    let mut reader = BufReader::new(stdout);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        match reader.read_until(b'\n', &mut raw) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) => {
                if !closing.load(Ordering::SeqCst) {
                    (callbacks.on_error)(error.to_string());
                }
                return;
            }
        }
        let trimmed = trim_ascii(&raw);
        if trimmed.is_empty() {
            continue;
        }
        let event: Value = match serde_json::from_slice(trimmed) {
            Ok(event) => event,
            Err(error) => {
                let preview = String::from_utf8_lossy(&trimmed[..trimmed.len().min(200)]);
                (callbacks.on_error)(format!("bad stt event: {preview:?}: {error}"));
                return;
            }
        };
        match dispatch_event(&event, &callbacks) {
            Ok(Some(message)) => {
                (callbacks.on_error)(message);
                return;
            }
            Ok(None) => {}
            Err(message) => {
                (callbacks.on_error)(message);
                return;
            }
        }
    }
    if !closing.load(Ordering::SeqCst) {
        (callbacks.on_error)("stt worker exited".to_string());
    }
}

fn dispatch_event(event: &Value, callbacks: &SttCallbacks) -> Result<Option<String>, String> {
    if !event.is_object() {
        return Err(format!("bad stt event: expected object, got {event}"));
    }
    match event.get("event").and_then(Value::as_str) {
        Some("ready") => {
            if let Some(on_ready) = &callbacks.on_ready {
                on_ready();
            }
        }
        Some("update") => {
            let segment = event
                .get("segment")
                .and_then(Value::as_u64)
                .ok_or_else(|| "bad stt event: update missing segment".to_string())?;
            let committed = json_text(event.get("committed"), "");
            let tentative = json_text(event.get("tentative"), "");
            let tokens = parse_tokens(event)?;
            (callbacks.on_update)(segment, committed, tentative, tokens);
        }
        Some("final") => {
            let segment = event
                .get("segment")
                .and_then(Value::as_u64)
                .ok_or_else(|| "bad stt event: final missing segment".to_string())?;
            let text = json_text(event.get("text"), "");
            let tokens = parse_tokens(event)?;
            (callbacks.on_final)(segment, text, tokens);
        }
        Some("error") => {
            let message = event
                .get("message")
                .map(|value| match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_else(|| "stt worker error".to_string());
            return Ok(Some(message));
        }
        _ => {}
    }
    Ok(None)
}

fn json_text(value: Option<&Value>, default: &str) -> String {
    match value {
        None => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn parse_tokens(event: &Value) -> Result<Vec<SttToken>, String> {
    let mut tokens = Vec::new();
    let rows = match event.get("tokens") {
        None | Some(Value::Null) => return Ok(tokens),
        Some(Value::Array(rows)) => rows,
        Some(_) => return Err("bad stt event: tokens must be a list".to_string()),
    };
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| "bad stt event: token row must be an object".to_string())?;
        let text = match object.get("text") {
            None => String::new(),
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        };
        tokens.push(SttToken {
            text,
            t0_ms: parse_optional_int(object.get("t0_ms"))?,
            t1_ms: parse_optional_int(object.get("t1_ms"))?,
        });
    }
    Ok(tokens)
}

fn parse_optional_int(value: Option<&Value>) -> Result<Option<i64>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|f| f as i64))
            .map(Some)
            .ok_or_else(|| "bad stt event: invalid token timestamp".to_string()),
        Some(Value::String(text)) => text
            .parse::<i64>()
            .map(Some)
            .map_err(|_| "bad stt event: invalid token timestamp".to_string()),
        Some(_) => Err("bad stt event: invalid token timestamp".to_string()),
    }
}

#[cfg(test)]
#[path = "stt_tests.rs"]
mod tests;
