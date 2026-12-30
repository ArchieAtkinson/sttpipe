use std::io::{self, Read};
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

fn send_signal(child: &Child, signal: i32) {
    unsafe {
        kill(child.id() as i32, signal);
    }
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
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

pub const SAMPLE_RATE: u32 = 16000;
pub const BYTES_PER_SAMPLE: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFrame {
    pub start_sample: i64,
    pub samples: Vec<u8>,
}

impl AudioFrame {
    pub fn new(start_sample: i64, samples: Vec<u8>) -> Self {
        Self {
            start_sample,
            samples,
        }
    }

    pub fn num_samples(&self) -> usize {
        self.samples.len() / BYTES_PER_SAMPLE
    }

    pub fn end_sample(&self) -> i64 {
        self.start_sample + self.num_samples() as i64
    }
}

pub trait Capture: Send {
    fn start(
        &mut self,
        on_frame: Box<dyn Fn(AudioFrame) + Send>,
        on_error: Box<dyn Fn(String) + Send>,
    ) -> io::Result<()>;
    fn stop(&mut self);
}

struct Running {
    stop: Arc<AtomicBool>,
    child: Arc<Mutex<Child>>,
    thread: JoinHandle<()>,
}

pub struct PwRecordCapture {
    pub binary: String,
    pub target: Option<String>,
    pub chunk_ms: u32,
    running: Option<Running>,
}

impl PwRecordCapture {
    pub fn new(binary: impl Into<String>, target: Option<String>, chunk_ms: u32) -> Self {
        Self {
            binary: binary.into(),
            target,
            chunk_ms,
            running: None,
        }
    }

    pub fn command(&self) -> Vec<String> {
        let mut argv = vec![
            self.binary.clone(),
            "--raw".to_string(),
            "--format".to_string(),
            "f32".to_string(),
            "--rate".to_string(),
            SAMPLE_RATE.to_string(),
            "--channels".to_string(),
            "1".to_string(),
            "--latency".to_string(),
            "20ms".to_string(),
        ];
        if let Some(target) = &self.target {
            if !target.is_empty() {
                argv.push("--target".to_string());
                argv.push(target.clone());
            }
        }
        argv.push("-".to_string());
        argv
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
        let argv = self.command();
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child = Arc::new(Mutex::new(child));
        let stop = Arc::new(AtomicBool::new(false));
        let frame_bytes = SAMPLE_RATE as usize * BYTES_PER_SAMPLE * self.chunk_ms as usize / 1000;
        let thread_stop = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            pump(
                stdout,
                stderr,
                thread_stop,
                frame_bytes,
                on_frame,
                on_error,
            );
        });
        self.running = Some(Running {
            stop,
            child,
            thread,
        });
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.stop.store(true, Ordering::SeqCst);
            if let Ok(mut child) = running.child.lock() {
                send_signal(&child, SIGTERM);
                if !wait_with_timeout(&mut child, Duration::from_secs(2)) {
                    send_signal(&child, SIGKILL);
                    let _ = child.wait();
                }
            }
            // Never join the pump thread here: stop() is called while the
            // daemon lock is held, and the pump's callbacks take that same
            // lock. It can also be called from the pump thread itself (via
            // on_error), where joining would self-deadlock. Detach the thread;
            // the stop flag and closed pipe make it exit promptly.
            drop(running.thread);
        }
    }
}

impl Drop for PwRecordCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn stderr_detail(stderr: &mut Option<ChildStderr>) -> String {
    let mut raw = Vec::new();
    if let Some(err) = stderr.as_mut() {
        let _ = err.read_to_end(&mut raw);
    }
    String::from_utf8_lossy(&raw).trim().to_string()
}

fn pump(
    stdout: Option<ChildStdout>,
    mut stderr: Option<ChildStderr>,
    stop: Arc<AtomicBool>,
    frame_bytes: usize,
    on_frame: Box<dyn Fn(AudioFrame) + Send>,
    on_error: Box<dyn Fn(String) + Send>,
) {
    let result: Result<(), String> = (|| {
        let mut out = stdout.ok_or_else(|| "pw-record stopped unexpectedly".to_string())?;
        let mut start_sample: i64 = 0;
        let mut frame = vec![0u8; frame_bytes];
        loop {
            if stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            let mut filled = 0;
            while filled < frame_bytes && !stop.load(Ordering::SeqCst) {
                match out.read(&mut frame[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        if stop.load(Ordering::SeqCst) {
                            return Ok(());
                        }
                        let detail = stderr_detail(&mut stderr);
                        return Err(if detail.is_empty() {
                            format!("pw-record stopped unexpectedly: {e}")
                        } else {
                            format!("pw-record stopped unexpectedly: {detail}")
                        });
                    }
                }
            }
            if stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            if filled < frame_bytes {
                let detail = stderr_detail(&mut stderr);
                return Err(if detail.is_empty() {
                    "pw-record stopped unexpectedly".to_string()
                } else {
                    format!("pw-record stopped unexpectedly: {detail}")
                });
            }
            on_frame(AudioFrame::new(start_sample, frame.clone()));
            start_sample += (frame_bytes / BYTES_PER_SAMPLE) as i64;
        }
    })();
    if let Err(message) = result {
        if !stop.load(Ordering::SeqCst) {
            on_error(message);
        }
    }
}

pub fn frame_samples(frame: &AudioFrame, start_sample: i64, end_sample: i64) -> Vec<u8> {
    let total = frame.num_samples() as i64;
    let start = (start_sample - frame.start_sample).clamp(0, total) as usize;
    let end = (end_sample - frame.start_sample).clamp(0, total) as usize;
    if end <= start {
        return Vec::new();
    }
    frame.samples[start * BYTES_PER_SAMPLE..end * BYTES_PER_SAMPLE].to_vec()
}

pub fn frame_level(samples: &[u8]) -> f32 {
    let values: Vec<f32> = samples
        .chunks_exact(BYTES_PER_SAMPLE)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect();
    if values.is_empty() {
        return 0.0;
    }
    let sum: f64 = values.iter().map(|v| (*v as f64) * (*v as f64)).sum();
    let rms = (sum / values.len() as f64).sqrt();
    if rms <= 1e-5 {
        return 0.0;
    }
    let dbfs = 20.0 * rms.log10();
    (((dbfs + 60.0) / 54.0) as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;

    static FAKE_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct FakePwRecord {
        dir: PathBuf,
        path: String,
    }

    impl FakePwRecord {
        fn new(tag: &str, body: &str) -> Self {
            let n = FAKE_COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "voice-bridge-capture-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join("pw-record");
            fs::write(&path, format!("#!/bin/sh\n{body}")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            Self {
                dir,
                path: path.to_string_lossy().into_owned(),
            }
        }
    }

    impl Drop for FakePwRecord {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    struct LiveState {
        capture: Option<PwRecordCapture>,
        frames: usize,
        errors: usize,
    }

    #[test]
    fn stop_while_lock_held_and_pump_in_callback_does_not_deadlock() {
        let fake = FakePwRecord::new(
            "stop",
            "while true; do\n  dd if=/dev/zero bs=1280 count=1 2>/dev/null\n  sleep 0.01\ndone\n",
        );
        let state = Arc::new(Mutex::new(LiveState {
            capture: None,
            frames: 0,
            errors: 0,
        }));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let callback_state = Arc::clone(&state);
        let first = AtomicBool::new(true);
        let mut capture = PwRecordCapture::new(fake.path.clone(), None, 20);
        capture
            .start(
                Box::new(move |_frame| {
                    if first.swap(false, Ordering::SeqCst) {
                        let _ = ready_tx.send(());
                        let _ = go_rx.recv_timeout(Duration::from_secs(5));
                    }
                    callback_state.lock().unwrap().frames += 1;
                }),
                Box::new(|_| {}),
            )
            .unwrap();
        state.lock().unwrap().capture = Some(capture);
        assert!(ready_rx
            .recv_timeout(Duration::from_secs(5))
            .is_ok());

        let stopper_state = Arc::clone(&state);
        let (done_tx, done_rx) = mpsc::channel();
        let stopper = thread::spawn(move || {
            let mut guard = stopper_state.lock().unwrap();
            go_tx.send(()).unwrap();
            // Give the pump time to enter its callback and block on the lock
            // this thread holds.
            thread::sleep(Duration::from_millis(100));
            let started = Instant::now();
            if let Some(capture) = guard.capture.as_mut() {
                capture.stop();
            }
            let elapsed = started.elapsed();
            let _ = done_tx.send(elapsed);
        });
        let elapsed = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stop deadlocked waiting for the capture thread");
        assert!(
            elapsed < Duration::from_secs(4),
            "stop took too long: {elapsed:?}"
        );
        stopper.join().unwrap();
    }

    #[test]
    fn on_error_can_stop_capture_from_pump_thread_without_self_join() {
        let fake = FakePwRecord::new(
            "error",
            "sleep 0.2\n\
             dd if=/dev/zero bs=1280 count=1 2>/dev/null\n\
             exit 0\n",
        );
        let state = Arc::new(Mutex::new(LiveState {
            capture: None,
            frames: 0,
            errors: 0,
        }));
        let (done_tx, done_rx) = mpsc::channel();
        let callback_state = Arc::clone(&state);
        let mut capture = PwRecordCapture::new(fake.path.clone(), None, 20);
        capture
            .start(
                Box::new(|_| {}),
                Box::new(move |_message| {
                    let mut guard = callback_state.lock().unwrap();
                    if let Some(capture) = guard.capture.as_mut() {
                        capture.stop();
                    }
                    guard.errors += 1;
                    drop(guard);
                    let _ = done_tx.send(());
                }),
            )
            .unwrap();
        state.lock().unwrap().capture = Some(capture);
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("on_error stop deadlocked");
        let guard = state.lock().unwrap();
        assert_eq!(guard.errors, 1);
    }

    fn f32le(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn pw_record_command_is_16k_mono_f32_raw() {
        let capture = PwRecordCapture::new("pw-record", Some("alsa_input.mic".into()), 80);
        assert_eq!(
            capture.command(),
            vec![
                "pw-record",
                "--raw",
                "--format",
                "f32",
                "--rate",
                "16000",
                "--channels",
                "1",
                "--latency",
                "20ms",
                "--target",
                "alsa_input.mic",
                "-",
            ]
        );
    }

    #[test]
    fn pw_record_command_omits_target_when_none() {
        let capture = PwRecordCapture::new("pw-record", None, 80);
        assert_eq!(
            capture.command(),
            vec![
                "pw-record",
                "--raw",
                "--format",
                "f32",
                "--rate",
                "16000",
                "--channels",
                "1",
                "--latency",
                "20ms",
                "-",
            ]
        );
    }

    #[test]
    fn frame_samples_slices_on_sample_boundaries() {
        let pcm: Vec<u8> = (0..10u8).flat_map(|i| [i, i, i, i]).collect();
        let frame = AudioFrame {
            start_sample: 100,
            samples: pcm.clone(),
        };
        assert_eq!(frame.num_samples(), 10);
        assert_eq!(frame.end_sample(), 110);
        assert_eq!(frame_samples(&frame, 102, 106), pcm[8..24].to_vec());
        assert_eq!(frame_samples(&frame, 0, 105), pcm[..20].to_vec());
        assert!(frame_samples(&frame, 0, 50).is_empty());
        assert!(frame_samples(&frame, 120, 130).is_empty());
        assert!(frame_samples(&frame, 104, 102).is_empty());
        assert_eq!(frame_samples(&frame, 95, 102), pcm[..8].to_vec());

        let odd = AudioFrame {
            start_sample: 0,
            samples: vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        };
        assert_eq!(odd.num_samples(), 2);
        assert_eq!(frame_samples(&odd, 0, 10), vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn frame_level_rms_mapping() {
        assert_eq!(frame_level(&[]), 0.0);
        assert_eq!(frame_level(&f32le(&[0.0; 8])), 0.0);

        let amp60 = 10f32.powf(-60.0 / 20.0);
        approx(frame_level(&f32le(&[amp60; 8])), 0.0);

        let amp6 = 10f32.powf(-6.0 / 20.0);
        approx(frame_level(&f32le(&[amp6; 8])), 1.0);

        approx(frame_level(&f32le(&[0.9; 8])), 1.0);
        approx(frame_level(&f32le(&[1e-6; 8])), 0.0);

        let mut odd = f32le(&[amp6; 8]);
        odd.extend_from_slice(&[0x7f, 0x7f, 0x7f]);
        approx(frame_level(&odd), frame_level(&f32le(&[amp6; 8])));
    }
}
