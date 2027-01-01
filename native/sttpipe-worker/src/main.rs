use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use transcribe_cpp::{
    Backend, Model, ModelOptions, ParakeetBufferedStreamOptions, ParakeetStreamOptions, RunOptions,
    Stream, StreamExtension, StreamOptions, TimestampKind,
};

#[derive(Debug, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum StreamSpec {
    Buffered {
        left_ms: i32,
        chunk_ms: i32,
        right_ms: i32,
    },
    CacheAware {
        att_right: i32,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Command {
    Begin { segment: u64, stream: StreamSpec },
    Audio { segment: u64, pcm: String },
    End { segment: u64 },
    Cancel { segment: u64 },
    Shutdown,
}

#[derive(Debug, Serialize)]
struct TokenRow {
    text: String,
    t0_ms: Option<i64>,
    t1_ms: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Ready,
    Update {
        segment: u64,
        committed: String,
        tentative: String,
        tokens: Vec<TokenRow>,
    },
    Finalizing {
        segment: u64,
    },
    Final {
        segment: u64,
        text: String,
        tokens: Vec<TokenRow>,
    },
    Error {
        message: String,
    },
}

fn stream_tokens(stream: &Stream<'_>) -> Vec<TokenRow> {
    let snapshot = stream.snapshot();
    let timed = matches!(
        snapshot.timestamp_kind,
        TimestampKind::Token | TimestampKind::Word
    );
    snapshot
        .tokens
        .into_iter()
        .map(|token| TokenRow {
            text: token.text,
            t0_ms: timed.then_some(token.t0_ms),
            t1_ms: timed.then_some(token.t1_ms),
        })
        .collect()
}

fn emit(out: &mut impl Write, event: &Event) -> Result<(), String> {
    let line = serde_json::to_string(event).map_err(|e| e.to_string())?;
    out.write_all(line.as_bytes())
        .and_then(|_| out.write_all(b"\n"))
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())
}

/// Reserve the real stdout for the JSON protocol and point fd 1 at stderr so
/// native ggml output cannot corrupt event lines.
fn protocol_stdout() -> Result<File, String> {
    let fd = unsafe { libc::dup(std::io::stdout().as_raw_fd()) };
    if fd < 0 {
        return Err(format!(
            "dup(stdout) failed: {}",
            io::Error::last_os_error()
        ));
    }
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
        return Err(format!(
            "dup2(stderr, stdout) failed: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

struct WorkerArgs {
    model: PathBuf,
    backend: Backend,
    perf_log: bool,
}

fn parse_args() -> Result<WorkerArgs, String> {
    let mut model: Option<PathBuf> = None;
    let mut backend = Backend::Auto;
    let mut perf_log = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--model" => {
                model = Some(
                    args.next()
                        .map(PathBuf::from)
                        .ok_or_else(|| "--model needs a path".to_string())?,
                );
            }
            "--backend" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--backend needs auto|cpu|vulkan".to_string())?;
                backend = match value.as_str() {
                    "auto" => Backend::Auto,
                    "cpu" => Backend::Cpu,
                    "vulkan" => Backend::Vulkan,
                    other => return Err(format!("unknown backend: {other}")),
                };
            }
            "--perf-log" => perf_log = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let model = model.ok_or_else(|| {
        "usage: sttpipe-worker --model <model.gguf> [--backend auto|cpu|vulkan] [--perf-log]"
            .to_string()
    })?;
    Ok(WorkerArgs {
        model,
        backend,
        perf_log,
    })
}

fn serve_stream(
    stream: &mut Stream<'_>,
    segment_id: u64,
    perf_log: bool,
    reader: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<bool, String> {
    let mut compute = Duration::ZERO;
    let mut frames = 0u64;
    let mut updates = 0u64;
    let mut last_log = Instant::now();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(false);
        }
        if line.trim().is_empty() {
            continue;
        }
        let command: Command = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        match command {
            Command::Audio { segment, pcm } => {
                if segment != segment_id {
                    return Err(format!(
                        "audio for segment {segment} while serving segment {segment_id}"
                    ));
                }
                let bytes = STANDARD
                    .decode(pcm.as_bytes())
                    .map_err(|e| format!("bad audio base64: {e}"))?;
                if bytes.len() % 4 != 0 {
                    return Err("audio frame is not f32le".to_string());
                }
                let samples: Vec<f32> = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect();
                let started = Instant::now();
                let update = stream.feed(&samples).map_err(|e| e.to_string())?;
                compute += started.elapsed();
                frames += 1;
                let input_ms = update.input_received_ms;
                let committed_ms = update.audio_committed_ms;
                let buffered_ms = update.buffered_ms;
                if update.committed_changed || update.tentative_changed {
                    let text = stream.text();
                    let tokens = stream_tokens(stream);
                    updates += 1;
                    emit(
                        out,
                        &Event::Update {
                            segment: segment_id,
                            committed: text.committed,
                            tentative: text.tentative,
                            tokens,
                        },
                    )?;
                }
                if perf_log && last_log.elapsed() >= Duration::from_secs(1) {
                    eprintln!(
                        "stream perf: input={:.2}s committed={:.2}s buffered={}ms \
                         compute={:.2}s ({:.2}x realtime) frames={} updates={}",
                        input_ms as f64 / 1000.0,
                        committed_ms as f64 / 1000.0,
                        buffered_ms,
                        compute.as_secs_f64(),
                        if input_ms > 0 {
                            (input_ms as f64 / 1000.0) / compute.as_secs_f64().max(1e-6)
                        } else {
                            0.0
                        },
                        frames,
                        updates,
                    );
                    last_log = Instant::now();
                }
            }
            Command::End { segment } => {
                if segment != segment_id {
                    return Err(format!(
                        "end for segment {segment} while serving segment {segment_id}"
                    ));
                }
                emit(
                    out,
                    &Event::Finalizing {
                        segment: segment_id,
                    },
                )?;
                stream.finalize().map_err(|e| e.to_string())?;
                let text = stream.text();
                let tokens = stream_tokens(stream);
                emit(
                    out,
                    &Event::Final {
                        segment: segment_id,
                        text: text.full,
                        tokens,
                    },
                )?;
                return Ok(true);
            }
            Command::Cancel { segment } => {
                if segment != segment_id {
                    return Err(format!(
                        "cancel for segment {segment} while serving segment {segment_id}"
                    ));
                }
                stream.reset();
                return Ok(true);
            }
            Command::Shutdown => return Ok(false),
            Command::Begin { .. } => {
                return Err("begin received while a stream is active".to_string());
            }
        }
    }
}

fn run(out: &mut impl Write) -> Result<(), String> {
    let args = parse_args()?;
    transcribe_cpp::init_backends_default()
        .map_err(|e| format!("failed to initialize transcribe.cpp backends: {e}"))?;
    let model = Model::load_with(
        &args.model,
        &ModelOptions {
            backend: args.backend,
            ..Default::default()
        },
    )
    .map_err(|e| format!("failed to load {}: {e}", args.model.display()))?;
    eprintln!(
        "worker model ready: {} (backend={}, arch={})",
        args.model.display(),
        model.backend(),
        model.arch()
    );
    let mut session = model
        .session()
        .map_err(|e| format!("failed to create session: {e}"))?;
    emit(out, &Event::Ready)?;

    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        let command: Command = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        match command {
            Command::Begin { segment, stream } => {
                let family = match stream {
                    StreamSpec::Buffered {
                        left_ms,
                        chunk_ms,
                        right_ms,
                    } => StreamExtension::ParakeetBuffered(ParakeetBufferedStreamOptions {
                        left_ms: Some(left_ms),
                        chunk_ms: Some(chunk_ms),
                        right_ms: Some(right_ms),
                    }),
                    StreamSpec::CacheAware { att_right } => {
                        StreamExtension::ParakeetStream(ParakeetStreamOptions {
                            att_context_right: Some(att_right),
                        })
                    }
                };
                let options = StreamOptions {
                    family: Some(family),
                    ..Default::default()
                };
                let mut stream = session
                    .stream(&RunOptions::default(), &options)
                    .map_err(|e| format!("failed to begin segment {segment}: {e}"))?;
                if !serve_stream(&mut stream, segment, args.perf_log, &mut reader, out)? {
                    return Ok(());
                }
            }
            Command::Shutdown => return Ok(()),
            Command::Cancel { .. } => {}
            Command::Audio { .. } | Command::End { .. } => {
                return Err("audio/end received without an active stream".to_string());
            }
        }
    }
}

fn main() {
    let mut out = match protocol_stdout() {
        Ok(file) => file,
        Err(message) => {
            eprintln!("sttpipe-worker: {message}");
            std::process::exit(2);
        }
    };
    if let Err(message) = run(&mut out) {
        let _ = emit(
            &mut out,
            &Event::Error {
                message: message.clone(),
            },
        );
        eprintln!("sttpipe-worker: {message}");
        std::process::exit(1);
    }
}
