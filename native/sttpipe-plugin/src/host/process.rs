use super::{JobResult, RunOptions};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Retries spawns that fail transiently with `ETXTBSY` while another thread is
/// between `fork` and `exec` and still holds a writable fd to the target.
fn spawn_with_retry(command: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(error)
                if (error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    || error.raw_os_error() == Some(26))
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => return Err(error),
        }
    }
}

fn terminate_child(child: &mut std::process::Child) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) fn run_process_cancellable(
    argv: &[String],
    opts: &RunOptions,
    cancel: Option<&AtomicBool>,
) -> JobResult {
    let error_result = |message: String| JobResult {
        stdout: String::new(),
        stderr: String::new(),
        code: None,
        timed_out: false,
        error: Some(message),
    };
    let is_cancelled = || cancel.is_some_and(|flag| flag.load(Ordering::SeqCst));
    if argv.is_empty() {
        return error_result("empty command".to_string());
    }
    if is_cancelled() {
        return error_result("cancelled during shutdown".to_string());
    }

    let mut command = std::process::Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    if let Some(env) = &opts.env {
        for (key, value) in env {
            command.env(key, value);
        }
    }
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = match spawn_with_retry(&mut command) {
        Ok(child) => child,
        Err(err) => return error_result(err.to_string()),
    };

    let stdout_rx = spawn_reader(child.stdout.take());
    let stderr_rx = spawn_reader(child.stderr.take());

    if let Some(mut stdin) = child.stdin.take() {
        if let Some(input) = opts.stdin.clone() {
            std::thread::spawn(move || {
                let _ = stdin.write_all(input.as_bytes());
            });
        }
    }

    let deadline = opts
        .timeout_ms
        .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
    let mut timed_out = false;
    let mut cancelled = false;
    let mut wait_error: Option<String> = None;
    let mut status = None;
    loop {
        if is_cancelled() {
            terminate_child(&mut child);
            cancelled = true;
            break;
        }
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => {
                if let Some(deadline) = deadline {
                    if Instant::now() >= deadline {
                        terminate_child(&mut child);
                        timed_out = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(err) => {
                terminate_child(&mut child);
                wait_error = Some(err.to_string());
                break;
            }
        }
    }

    let collect_timeout = if timed_out || cancelled || wait_error.is_some() {
        Duration::from_millis(200)
    } else {
        Duration::from_secs(5)
    };
    let stdout = stdout_rx
        .and_then(|rx| rx.recv_timeout(collect_timeout).ok())
        .unwrap_or_default();
    let stderr = stderr_rx
        .and_then(|rx| rx.recv_timeout(collect_timeout).ok())
        .unwrap_or_default();

    JobResult {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        code: status.and_then(|s| s.code()),
        timed_out,
        error: if cancelled {
            Some("cancelled during shutdown".to_string())
        } else {
            wait_error
        },
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    reader: Option<R>,
) -> Option<std::sync::mpsc::Receiver<Vec<u8>>> {
    let mut reader = reader?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    Some(rx)
}

/// Splits a command string shell-style and expands `~` in argv[0].
pub fn command_argv(command: &str) -> Result<Vec<String>, String> {
    let mut argv = shell_split(command)?;
    if let Some(first) = argv.first_mut() {
        *first = expand_tilde(first);
    }
    Ok(argv)
}

fn shell_split(input: &str) -> Result<Vec<String>, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut args = Vec::new();
    let mut current = String::new();
    let mut has_token = false;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_whitespace() {
            if has_token {
                args.push(std::mem::take(&mut current));
                has_token = false;
            }
            i += 1;
        } else if ch == '\'' {
            has_token = true;
            i += 1;
            while i < chars.len() && chars[i] != '\'' {
                current.push(chars[i]);
                i += 1;
            }
            if i >= chars.len() {
                return Err("unterminated single quote".to_string());
            }
            i += 1;
        } else if ch == '"' {
            has_token = true;
            i += 1;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\'
                    && i + 1 < chars.len()
                    && matches!(chars[i + 1], '"' | '\\' | '$' | '`')
                {
                    i += 1;
                    current.push(chars[i]);
                } else {
                    current.push(chars[i]);
                }
                i += 1;
            }
            if i >= chars.len() {
                return Err("unterminated double quote".to_string());
            }
            i += 1;
        } else if ch == '\\' {
            has_token = true;
            if i + 1 >= chars.len() {
                return Err("trailing backslash".to_string());
            }
            i += 1;
            current.push(chars[i]);
            i += 1;
        } else {
            has_token = true;
            current.push(ch);
            i += 1;
        }
    }
    if has_token {
        args.push(current);
    }
    Ok(args)
}

fn expand_tilde(arg: &str) -> String {
    if arg == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return home;
        }
    } else if let Some(rest) = arg.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let mut expanded = home;
            if !expanded.ends_with('/') {
                expanded.push('/');
            }
            expanded.push_str(rest);
            return expanded;
        }
    }
    arg.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{LogFn, LuaHost, ROLE_FORMATTER};
    use serde_json::Value as JsonValue;
    use std::path::Path;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("sttpipe-host-{}-{}-{}", std::process::id(), tag, n));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_for(dir: &Path) -> JsonValue {
        serde_json::json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": [],
        })
    }

    fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
        let logs = Arc::new(Mutex::new(Vec::new()));
        let captured = logs.clone();
        let log: LogFn = Arc::new(move |line: &str| {
            captured.lock().unwrap().push(line.to_string());
        });
        (log, logs)
    }

    #[test]
    fn command_argv_expands_tilde_and_quotes() {
        let dir = temp_dir("argv");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let argv: Vec<String> = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                return vb.command_argv('~/bin/echo "hello world" \'single quoted\' plain')
                "#,
            )
            .eval()
            .unwrap();
        let home = std::env::var("HOME").unwrap();
        assert_eq!(argv[0], format!("{home}/bin/echo"));
        assert_eq!(argv[1], "hello world");
        assert_eq!(argv[2], "single quoted");
        assert_eq!(argv[3], "plain");

        let empty: Vec<String> = host
            .lua()
            .load(r#"return require("sttpipe").command_argv("   ")"#)
            .eval()
            .unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn huge_timeout_ms_is_treated_as_no_deadline() {
        let dir = temp_dir("huge-timeout");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let (stdout, timed_out): (String, bool) = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                local r = vb.run({"/bin/sh", "-c", "printf ok"}, { timeout_ms = 9223372036854775807 })
                return r.stdout, r.timed_out
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(stdout, "ok");
        assert!(!timed_out);
    }

    #[test]
    fn host_run_captures_stdin_stdout_stderr_and_errors() {
        let dir = temp_dir("run");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let (stdout, stderr, code, timed_out, error): (
            String,
            String,
            Option<i32>,
            bool,
            Option<String>,
        ) = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                local r = vb.run({"/bin/sh", "-c", "cat; echo err >&2"}, { stdin = "hi" })
                return r.stdout, r.stderr, r.code, r.timed_out, r.error
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(stdout, "hi");
        assert_eq!(stderr, "err\n");
        assert_eq!(code, Some(0));
        assert!(!timed_out);
        assert_eq!(error, None);

        let (missing_out, missing_code, missing_error): (String, Option<i32>, String) = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                local r = vb.run({"/definitely/not-a-binary"})
                return r.stdout, r.code, r.error
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(missing_out, "");
        assert_eq!(missing_code, None);
        assert!(!missing_error.is_empty());
    }

    #[test]
    fn host_run_and_spawn_support_env_timeout_and_completion_handler() {
        let dir = temp_dir("spawn");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        let env: String = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                local r = vb.run({"/bin/sh", "-c", "printf %s \"$VB_TEST\""}, { env = { VB_TEST = "ok" } })
                return r.stdout
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(env, "ok");

        let (timed_out, code): (bool, Option<i32>) = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                local r = vb.run({"/bin/sh", "-c", "sleep 1"}, { timeout_ms = 50 })
                return r.timed_out, r.code
                "#,
            )
            .eval()
            .unwrap();
        assert!(timed_out);
        assert_eq!(code, None);

        let (tx, rx) = std::sync::mpsc::channel();
        host.set_job_handler(Arc::new(move |job, result| {
            tx.send((job, result)).unwrap();
        }));
        let job_id: u64 = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                return vb.spawn({"/bin/sh", "-c", "printf spawned"}, {})
                "#,
            )
            .eval()
            .unwrap();
        let (job, result) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(job.id, job_id);
        assert_eq!(job.argv[0], "/bin/sh");
        assert_eq!(result.stdout, "spawned");
        assert_eq!(result.code, Some(0));
        assert!(result.error.is_none());
        assert!(!result.timed_out);
    }

    #[test]
    fn host_spawn_rejected_outside_consumer_role() {
        let dir = temp_dir("spawn-role");
        let (log, _) = capture_logs();
        let host = LuaHost::new(config_for(&dir), log).unwrap();
        host.set_role(ROLE_FORMATTER);
        let (ok, message): (bool, String) = host
            .lua()
            .load(
                r#"
                local vb = require("sttpipe")
                local ok, err = pcall(vb.spawn, {"/bin/true"}, {})
                return ok, tostring(err)
                "#,
            )
            .eval()
            .unwrap();
        assert!(!ok);
        assert!(message.contains("consumer"), "unexpected error: {message}");
    }
}
