use super::*;
use crate::capture::AudioFrame;
use crate::stt::SttCallbacks;
use crate::tokens::SttToken;
use serde_json::Value;
use std::collections::HashMap;
use std::io;

mod session;
mod stream;

struct RecordingSink {
    events: Mutex<Vec<EngineEvent>>,
}

impl RecordingSink {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
        })
    }

    fn events(&self) -> Vec<EngineEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl EngineSink for RecordingSink {
    fn event(&self, event: EngineEvent) {
        self.events.lock().unwrap().push(event);
    }
}

struct CaptureCallbacks {
    on_frame: Option<Box<dyn Fn(AudioFrame) + Send>>,
    on_error: Option<Box<dyn Fn(String) + Send>>,
}

struct CaptureState {
    running: bool,
    cursor: i64,
    starts: usize,
    stops: usize,
    fail_start: Option<String>,
}

#[derive(Clone)]
struct FakeCapture {
    callbacks: Arc<Mutex<CaptureCallbacks>>,
    state: Arc<Mutex<CaptureState>>,
}

impl FakeCapture {
    fn new() -> Self {
        Self {
            callbacks: Arc::new(Mutex::new(CaptureCallbacks {
                on_frame: None,
                on_error: None,
            })),
            state: Arc::new(Mutex::new(CaptureState {
                running: false,
                cursor: 0,
                starts: 0,
                stops: 0,
                fail_start: None,
            })),
        }
    }

    fn fail_start(&self, message: &str) {
        self.state.lock().unwrap().fail_start = Some(message.to_string());
    }

    fn emit_samples(&self, value: f32, samples: usize) {
        let start = {
            let mut state = self.state.lock().unwrap();
            let start = state.cursor;
            state.cursor += samples as i64;
            start
        };
        let mut data = Vec::with_capacity(samples * 4);
        for _ in 0..samples {
            data.extend_from_slice(&value.to_le_bytes());
        }
        self.deliver(AudioFrame::new(start, data));
    }

    fn emit_frame(&self, frame: AudioFrame) {
        let callbacks = self.callbacks.lock().unwrap();
        if let Some(on_frame) = &callbacks.on_frame {
            on_frame(frame);
        } else {
            panic!("capture has no on_frame");
        }
    }

    fn deliver(&self, frame: AudioFrame) {
        let callbacks = self.callbacks.lock().unwrap();
        if let Some(on_frame) = &callbacks.on_frame {
            on_frame(frame);
        } else {
            panic!("capture has no on_frame");
        }
    }

    fn error(&self, message: &str) {
        let callbacks = self.callbacks.lock().unwrap();
        if let Some(on_error) = &callbacks.on_error {
            on_error(message.to_string());
        } else {
            panic!("capture has no on_error");
        }
    }

    fn is_running(&self) -> bool {
        self.state.lock().unwrap().running
    }

    fn starts(&self) -> usize {
        self.state.lock().unwrap().starts
    }
}

impl Capture for FakeCapture {
    fn start(
        &mut self,
        on_frame: Box<dyn Fn(AudioFrame) + Send>,
        on_error: Box<dyn Fn(String) + Send>,
    ) -> io::Result<()> {
        if let Some(message) = self.state.lock().unwrap().fail_start.clone() {
            return Err(io::Error::new(io::ErrorKind::Other, message));
        }
        {
            let mut callbacks = self.callbacks.lock().unwrap();
            callbacks.on_frame = Some(on_frame);
            callbacks.on_error = Some(on_error);
        }
        let mut state = self.state.lock().unwrap();
        state.running = true;
        state.cursor = 0;
        state.starts += 1;
        Ok(())
    }

    fn stop(&mut self) {
        let mut state = self.state.lock().unwrap();
        state.running = false;
        state.stops += 1;
    }
}

struct SttState {
    callbacks: Option<SttCallbacks>,
    calls: Vec<String>,
    fail_start: Option<String>,
    final_on_end: Option<String>,
    samples: HashMap<u64, usize>,
}

#[derive(Clone)]
struct FakeStt {
    state: Arc<Mutex<SttState>>,
}

impl FakeStt {
    fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(SttState {
                callbacks: None,
                calls: Vec::new(),
                fail_start: None,
                final_on_end: None,
                samples: HashMap::new(),
            })),
        }
    }

    fn fail_start(&self, message: &str) {
        self.state.lock().unwrap().fail_start = Some(message.to_string());
    }

    fn final_on_end(&self, text: &str) {
        self.state.lock().unwrap().final_on_end = Some(text.to_string());
    }

    fn calls(&self) -> Vec<String> {
        self.state.lock().unwrap().calls.clone()
    }

    fn samples(&self, stream: u64) -> usize {
        *self.state.lock().unwrap().samples.get(&stream).unwrap_or(&0)
    }

    fn callbacks(&self) -> SttCallbacks {
        self.state
            .lock()
            .unwrap()
            .callbacks
            .clone()
            .expect("stt has no callbacks")
    }

    fn update(&self, committed: &str, tentative: &str, tokens: Vec<SttToken>) {
        self.update_stream(0, committed, tentative, tokens);
    }

    fn update_stream(
        &self,
        stream: u64,
        committed: &str,
        tentative: &str,
        tokens: Vec<SttToken>,
    ) {
        (self.callbacks().on_update)(
            stream,
            committed.to_string(),
            tentative.to_string(),
            tokens,
        );
    }

    fn final_stream(&self, stream: u64, text: &str, tokens: Vec<SttToken>) {
        (self.callbacks().on_final)(stream, text.to_string(), tokens);
    }

    fn error(&self, message: &str) {
        (self.callbacks().on_error)(message.to_string());
    }
}

impl SttBackend for FakeStt {
    fn start(&mut self, callbacks: SttCallbacks) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        if let Some(message) = state.fail_start.clone() {
            return Err(io::Error::new(io::ErrorKind::Other, message));
        }
        state.callbacks = Some(callbacks);
        Ok(())
    }

    fn begin(&self, stream: u64, spec: Value) {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("begin:{stream}:{spec}"));
        state.samples.insert(stream, 0);
    }

    fn feed(&self, stream: u64, samples: &[u8]) {
        let mut state = self.state.lock().unwrap();
        state.calls.push(format!("feed:{stream}"));
        *state.samples.entry(stream).or_insert(0) += samples.len() / 4;
    }

    fn end(&self, stream: u64) {
        let final_text = {
            let mut state = self.state.lock().unwrap();
            state.calls.push(format!("end:{stream}"));
            state.final_on_end.take()
        };
        if let Some(text) = final_text {
            let callbacks = self.callbacks();
            (callbacks.on_final)(stream, text, Vec::new());
        }
    }

    fn cancel(&self, stream: u64) {
        self.state.lock().unwrap().calls.push(format!("cancel:{stream}"));
    }

    fn close(&mut self) {
        self.state.lock().unwrap().calls.push("close".to_string());
    }
}

struct Harness {
    engine: Arc<CoreEngine>,
    capture: FakeCapture,
    stt: FakeStt,
    sink: Arc<RecordingSink>,
}

fn harness_with<F>(configure: F) -> Harness
where
    F: FnOnce(&FakeCapture, &FakeStt),
{
    harness_with_feed(0, configure)
}

fn harness_with_feed<F>(feed_ms: i64, configure: F) -> Harness
where
    F: FnOnce(&FakeCapture, &FakeStt),
{
    let capture = FakeCapture::new();
    let stt = FakeStt::new();
    configure(&capture, &stt);
    let sink = RecordingSink::new();
    let log: LogFn = Arc::new(|_| {});
    let config = EngineConfig {
        stream: serde_json::json!({"mode": "buffered"}),
        feed_ms,
    };
    let stt_clone = stt.clone();
    let factory: Box<dyn Fn() -> Box<dyn SttBackend> + Send> =
        Box::new(move || Box::new(stt_clone.clone()));
    let engine = CoreEngine::new(
        config,
        Box::new(capture.clone()),
        Box::new(stt.clone()),
        factory,
        sink.clone(),
        log,
    );
    Harness {
        engine,
        capture,
        stt,
        sink,
    }
}

fn harness() -> Harness {
    harness_with(|_, _| {})
}

fn stt_token(text: &str, t0_ms: i64, t1_ms: i64) -> SttToken {
    SttToken {
        text: text.to_string(),
        t0_ms: Some(t0_ms),
        t1_ms: Some(t1_ms),
    }
}
