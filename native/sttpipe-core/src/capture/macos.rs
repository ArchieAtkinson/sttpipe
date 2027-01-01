use super::{AudioFrame, Capture, BYTES_PER_SAMPLE, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, StreamConfig};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle, ThreadId};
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

    fn process<T>(&mut self, data: &[T], channels: usize)
    where
        T: Copy,
        f32: FromSample<T>,
    {
        let channels = channels.max(1);
        let mut mono = Vec::with_capacity(data.len() / channels + 1);
        for frame in data.chunks(channels) {
            if frame.is_empty() {
                continue;
            }
            let mut sum = 0.0f32;
            for sample in frame {
                sum += f32::from_sample(*sample);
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

struct Running {
    stop: Arc<AtomicBool>,
    shutdown: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    thread_id: ThreadId,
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
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let chunk_ms = self.chunk_ms;
        let thread = thread::spawn(move || {
            run_capture(
                chunk_ms,
                thread_stop,
                shutdown_rx,
                init_tx,
                on_frame,
                on_error,
            );
        });
        let thread_id = thread.id();
        match init_rx.recv() {
            Ok(Ok(())) => {
                self.running = Some(Running {
                    stop,
                    shutdown: Some(shutdown_tx),
                    thread: Some(thread),
                    thread_id,
                });
                Ok(())
            }
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(io::Error::new(io::ErrorKind::Other, message))
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::new(
                    io::ErrorKind::Other,
                    "audio capture thread stopped during startup",
                ))
            }
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            running.stop.store(true, Ordering::SeqCst);
            drop(running.shutdown.take());
            if let Some(handle) = running.thread.take() {
                if thread::current().id() == running.thread_id {
                    drop(handle);
                } else {
                    let _ = handle.join();
                }
            }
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
    stop: Arc<AtomicBool>,
    shutdown: mpsc::Receiver<()>,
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
    let built = match sample_format {
        SampleFormat::F32 => build_stream::<f32>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::F64 => build_stream::<f64>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::I8 => build_stream::<i8>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::I16 => build_stream::<i16>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::I32 => build_stream::<i32>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::I64 => build_stream::<i64>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::U8 => build_stream::<u8>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::U16 => build_stream::<u16>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::U32 => build_stream::<u32>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
        SampleFormat::U64 => build_stream::<u64>(
            &device, config, channels, input_rate, chunk_ms, on_frame, on_error,
        ),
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
    loop {
        match shutdown.recv_timeout(Duration::from_millis(50)) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
    }
    drop(stream);
}

#[allow(clippy::too_many_arguments)]
fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    channels: usize,
    input_rate: u32,
    chunk_ms: u32,
    on_frame: Box<dyn Fn(AudioFrame) + Send>,
    on_error: Box<dyn Fn(String) + Send>,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let mut processor = Processor::new(input_rate, chunk_ms, on_frame);
    let stream = device
        .build_input_stream::<T, _, _>(
            config,
            move |data: &[T], _info: &cpal::InputCallbackInfo| {
                processor.process(data, channels);
            },
            move |error| {
                on_error(format!("CoreAudio capture error: {error}"));
            },
            Some(Duration::from_secs(5)),
        )
        .map_err(|error| format!("failed to build audio input stream: {error}"))?;
    stream
        .play()
        .map_err(|error| format!("failed to start audio input stream: {error}"))?;
    Ok(stream)
}
