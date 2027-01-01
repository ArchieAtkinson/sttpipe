use super::{AudioFrame, Capture, BYTES_PER_SAMPLE, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, I24, SampleFormat, SizedSample, StreamConfig, U24};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

struct Resampler {
    ratio: f64,
    next_out: f64,
    base: i64,
    buf: Vec<f32>,
}

impl Resampler {
    fn new(input_rate: u32) -> Self {
        Self {
            ratio: input_rate as f64 / SAMPLE_RATE as f64,
            next_out: 0.0,
            base: 0,
            buf: Vec::new(),
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.ratio == 1.0 {
            out.extend_from_slice(input);
            return;
        }
        if self.ratio <= 0.0 {
            return;
        }
        self.buf.extend_from_slice(input);
        let end = self.base + self.buf.len() as i64;
        loop {
            let i = self.next_out.floor() as i64;
            if i + 1 >= end {
                break;
            }
            let idx = (i - self.base) as usize;
            let frac = (self.next_out - i as f64) as f32;
            let a = self.buf[idx];
            let b = self.buf[idx + 1];
            out.push(a + (b - a) * frac);
            self.next_out += self.ratio;
        }
        let keep_from = self.next_out.floor() as i64;
        let drop = (keep_from - self.base).clamp(0, self.buf.len() as i64) as usize;
        if drop > 0 {
            self.buf.drain(..drop);
            self.base += drop as i64;
        }
    }
}

struct Processor {
    resampler: Resampler,
    pending: Vec<f32>,
    frame_samples: usize,
    start_sample: i64,
    on_frame: Box<dyn Fn(AudioFrame) + Send>,
}

impl Processor {
    fn new(input_rate: u32, chunk_ms: u32, on_frame: Box<dyn Fn(AudioFrame) + Send>) -> Self {
        let frame_samples = (SAMPLE_RATE as usize * chunk_ms as usize / 1000).max(1);
        Self {
            resampler: Resampler::new(input_rate),
            pending: Vec::new(),
            frame_samples,
            start_sample: 0,
            on_frame,
        }
    }

    fn process(&mut self, data: &[f32], channels: usize) {
        let channels = channels.max(1);
        let mut mono = Vec::with_capacity(data.len() / channels + 1);
        for frame in data.chunks(channels) {
            if frame.is_empty() {
                continue;
            }
            let mut sum = 0.0f32;
            for sample in frame {
                sum += *sample;
            }
            mono.push(sum / frame.len() as f32);
        }
        let mut resampled = Vec::with_capacity(mono.len());
        self.resampler.process(&mono, &mut resampled);
        self.pending.extend_from_slice(&resampled);
        self.emit_frames();
    }

    fn emit_frames(&mut self) {
        while self.pending.len() >= self.frame_samples {
            let mut bytes = Vec::with_capacity(self.frame_samples * BYTES_PER_SAMPLE);
            for sample in self.pending.drain(..self.frame_samples) {
                bytes.extend_from_slice(&sample.to_le_bytes());
            }
            let frame = AudioFrame::new(self.start_sample, bytes);
            self.start_sample += self.frame_samples as i64;
            (self.on_frame)(frame);
        }
    }
}

/// Fixed-capacity ring of interleaved input samples. The audio callback only
/// copies into it; all downmixing, resampling, chunking and callbacks happen on
/// the capture worker thread.
struct Ring {
    buf: Vec<f32>,
    head: usize,
    len: usize,
    dropped: u64,
}

impl Ring {
    fn new(capacity: usize) -> Self {
        Self {
            buf: vec![0.0; capacity.max(1)],
            head: 0,
            len: 0,
            dropped: 0,
        }
    }

    fn push(&mut self, sample: f32) {
        let cap = self.buf.len();
        if self.len == cap {
            // Drop the oldest sample to keep the queue bounded; the worker
            // tolerates a small discontinuity better than unbounded memory.
            self.head = (self.head + 1) % cap;
            self.len -= 1;
            self.dropped += 1;
        }
        let tail = (self.head + self.len) % cap;
        self.buf[tail] = sample;
        self.len += 1;
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) {
        out.clear();
        let cap = self.buf.len();
        let mut remaining = self.len;
        let mut pos = self.head;
        while remaining > 0 {
            let chunk = remaining.min(cap - pos);
            out.extend_from_slice(&self.buf[pos..pos + chunk]);
            pos = (pos + chunk) % cap;
            remaining -= chunk;
        }
        self.head = (self.head + self.len) % cap;
        self.len = 0;
    }
}

struct Shared {
    ring: Mutex<Ring>,
    ready: Condvar,
    stop: AtomicBool,
    error: Mutex<Option<String>>,
}

impl Shared {
    fn new() -> Self {
        Self {
            ring: Mutex::new(Ring::new(1)),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
        }
    }
}

struct Running {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

pub struct MacCapture {
    pub chunk_ms: u32,
    running: Option<Running>,
}

impl MacCapture {
    pub fn new(chunk_ms: u32) -> Self {
        Self {
            chunk_ms,
            running: None,
        }
    }

    pub fn start(
        &mut self,
        on_frame: Box<dyn Fn(AudioFrame) + Send>,
        on_error: Box<dyn Fn(String) + Send>,
    ) -> io::Result<()> {
        if self.running.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "capture already started",
            ));
        }
        let (init_tx, init_rx) = mpsc::channel::<Result<(), String>>();
        let shared = Arc::new(Shared::new());
        let thread_shared = Arc::clone(&shared);
        let chunk_ms = self.chunk_ms;
        let thread = thread::spawn(move || {
            run_capture(chunk_ms, thread_shared, init_tx, on_frame, on_error);
        });
        match init_rx.recv() {
            Ok(Ok(())) => {
                self.running = Some(Running {
                    shared,
                    thread: Some(thread),
                });
                Ok(())
            }
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(io::Error::other(message))
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other(
                    "audio capture thread stopped during startup",
                ))
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            running.shared.stop.store(true, Ordering::SeqCst);
            running.shared.ready.notify_all();
            // Never join the capture thread here: stop() can be called from
            // inside on_error, which runs on the capture thread itself, and
            // waiting here would self-deadlock. Detach it; the stop flag wakes
            // the worker, which drops the cpal stream.
            drop(running.thread.take());
        }
    }
}

impl Capture for MacCapture {
    fn start(
        &mut self,
        on_frame: Box<dyn Fn(AudioFrame) + Send>,
        on_error: Box<dyn Fn(String) + Send>,
    ) -> io::Result<()> {
        self.start(on_frame, on_error)
    }

    fn stop(&mut self) {
        self.stop();
    }
}

impl Drop for MacCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run_capture(
    chunk_ms: u32,
    shared: Arc<Shared>,
    init_tx: mpsc::Sender<Result<(), String>>,
    on_frame: Box<dyn Fn(AudioFrame) + Send>,
    on_error: Box<dyn Fn(String) + Send>,
) {
    let host = cpal::default_host();
    let Some(device) = host.default_input_device() else {
        let _ = init_tx.send(Err("no default audio input device".to_string()));
        return;
    };
    let supported = match device.default_input_config() {
        Ok(config) => config,
        Err(error) => {
            let _ = init_tx.send(Err(format!(
                "failed to query default input config: {error}"
            )));
            return;
        }
    };
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let channels = config.channels as usize;
    let input_rate = config.sample_rate;
    let ring_capacity = (input_rate as usize)
        .saturating_mul(channels.max(1))
        .max(8192);
    if let Ok(mut ring) = shared.ring.lock() {
        *ring = Ring::new(ring_capacity);
    }
    let built = match sample_format {
        SampleFormat::F32 => build_stream::<f32>(&device, config, &shared),
        SampleFormat::F64 => build_stream::<f64>(&device, config, &shared),
        SampleFormat::I8 => build_stream::<i8>(&device, config, &shared),
        SampleFormat::I16 => build_stream::<i16>(&device, config, &shared),
        SampleFormat::I24 => build_stream::<I24>(&device, config, &shared),
        SampleFormat::I32 => build_stream::<i32>(&device, config, &shared),
        SampleFormat::I64 => build_stream::<i64>(&device, config, &shared),
        SampleFormat::U8 => build_stream::<u8>(&device, config, &shared),
        SampleFormat::U16 => build_stream::<u16>(&device, config, &shared),
        SampleFormat::U24 => build_stream::<U24>(&device, config, &shared),
        SampleFormat::U32 => build_stream::<u32>(&device, config, &shared),
        SampleFormat::U64 => build_stream::<u64>(&device, config, &shared),
        other => Err(format!("unsupported audio input sample format: {other}")),
    };
    let stream = match built {
        Ok(stream) => stream,
        Err(message) => {
            let _ = init_tx.send(Err(message));
            return;
        }
    };
    if init_tx.send(Ok(())).is_err() {
        return;
    }
    let mut processor = Processor::new(input_rate, chunk_ms, on_frame);
    let mut scratch = Vec::new();
    loop {
        {
            let mut ring = match shared.ring.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            ring.drain_into(&mut scratch);
        }
        if !scratch.is_empty() {
            processor.process(&scratch, channels);
        }
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let guard = match shared.ring.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        if shared.stop.load(Ordering::SeqCst) {
            break;
        }
        let (guard, _) = match shared
            .ready
            .wait_timeout(guard, Duration::from_millis(10))
        {
            Ok(result) => result,
            Err(poisoned) => poisoned.into_inner(),
        };
        drop(guard);
    }
    drop(stream);
    let message = match shared.error.lock() {
        Ok(mut slot) => slot.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    if let Some(message) = message {
        on_error(message);
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let data_shared = Arc::clone(shared);
    let error_shared = Arc::clone(shared);
    let stream = device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _info: &cpal::InputCallbackInfo| {
                if let Ok(mut ring) = data_shared.ring.lock() {
                    for sample in data {
                        ring.push(f32::from_sample(*sample));
                    }
                }
                data_shared.ready.notify_all();
            },
            move |error| {
                let message = format!("CoreAudio capture error: {error}");
                let mut slot = match error_shared.error.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if error_shared.stop.load(Ordering::SeqCst) || slot.is_some() {
                    return;
                }
                *slot = Some(message);
                error_shared.stop.store(true, Ordering::SeqCst);
                drop(slot);
                error_shared.ready.notify_all();
            },
            Some(Duration::from_secs(5)),
        )
        .map_err(|error| format!("failed to build audio input stream: {error}"))?;
    stream
        .play()
        .map_err(|error| format!("failed to start audio input stream: {error}"))?;
    Ok(stream)
}
