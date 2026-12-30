use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use transcribe_cpp::{
    Model, ParakeetBufferedStreamOptions, RunOptions, Stream, StreamExtension, StreamOptions,
};

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Command {
    Begin {
        segment: u64,
        left_ms: i32,
        chunk_ms: i32,
        right_ms: i32,
    },
    Audio {
        segment: u64,
        pcm: String,
    },
    End {
        segment: u64,
    },
    Cancel {
        segment: u64,
    },
    Shutdown,
}

#[derive(Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Ready,
    Update {
        segment: u64,
        committed: String,
        tentative: String,
    },
    Final {
        segment: u64,
        text: String,
    },
    Error {
        message: String,
    },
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
        return Err(format!("dup(stdout) failed: {}", io::Error::last_os_error()));
    }
    if unsafe { libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) } < 0 {
        return Err(format!("dup2(stderr, stdout) failed: {}", io::Error::last_os_error()));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn parse_model_path() -> Result<PathBuf, String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--model" {
            return args
                .next()
                .map(PathBuf::from)
                .ok_or_else(|| "--model needs a path".to_string());
        }
        return Err(format!("unknown argument: {arg}"));
    }
    Err("usage: voice-bridge-stt-worker --model <parakeet.gguf>".to_string())
}

fn serve_stream(
    stream: &mut Stream<'_>,
    segment_id: u64,
    reader: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<bool, String> {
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
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                    .collect();
                let update = stream.feed(&samples).map_err(|e| e.to_string())?;
                if update.committed_changed || update.tentative_changed {
                    let text = stream.text();
                    emit(
                        out,
                        &Event::Update {
                            segment: segment_id,
                            committed: text.committed,
                            tentative: text.tentative,
                        },
                    )?;
                }
            }
            Command::End { segment } => {
                if segment != segment_id {
                    return Err(format!(
                        "end for segment {segment} while serving segment {segment_id}"
                    ));
                }
                stream.finalize().map_err(|e| e.to_string())?;
                let text = stream.text();
                emit(
                    out,
                    &Event::Final {
                        segment: segment_id,
                        text: text.full,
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
    let model_path = parse_model_path()?;
    transcribe_cpp::init_backends_default()
        .map_err(|e| format!("failed to initialize transcribe.cpp backends: {e}"))?;
    let model = Model::load(&model_path)
        .map_err(|e| format!("failed to load {}: {e}", model_path.display()))?;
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
            Command::Begin {
                segment,
                left_ms,
                chunk_ms,
                right_ms,
            } => {
                let options = StreamOptions {
                    family: Some(StreamExtension::ParakeetBuffered(
                        ParakeetBufferedStreamOptions {
                            left_ms: Some(left_ms),
                            chunk_ms: Some(chunk_ms),
                            right_ms: Some(right_ms),
                        },
                    )),
                    ..Default::default()
                };
                let mut stream = session
                    .stream(&RunOptions::default(), &options)
                    .map_err(|e| format!("failed to begin segment {segment}: {e}"))?;
                if !serve_stream(&mut stream, segment, &mut reader, out)? {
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
            eprintln!("voice-bridge-stt-worker: {message}");
            std::process::exit(2);
        }
    };
    if let Err(message) = run(&mut out) {
        let _ = emit(&mut out, &Event::Error { message: message.clone() });
        eprintln!("voice-bridge-stt-worker: {message}");
        std::process::exit(1);
    }
}
