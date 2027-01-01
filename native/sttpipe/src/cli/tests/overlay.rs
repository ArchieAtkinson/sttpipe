use crate::cli::args::{parse_args, Command};
use crate::cli::overlay_process::{
    overlay_command, start_overlay_with, stop_overlay, OverlayProcess,
};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct FakeProcess {
    returncode: Option<i32>,
    hang: bool,
    terminated: bool,
    killed: bool,
    wait_calls: Vec<Option<Duration>>,
}

impl FakeProcess {
    fn new(hang: bool) -> Self {
        Self {
            returncode: None,
            hang,
            terminated: false,
            killed: false,
            wait_calls: Vec::new(),
        }
    }
}

impl OverlayProcess for FakeProcess {
    fn poll(&mut self) -> Option<i32> {
        self.returncode
    }

    fn terminate(&mut self) {
        self.terminated = true;
    }

    fn wait_timeout(&mut self, timeout: Duration) -> bool {
        self.wait_calls.push(Some(timeout));
        if self.hang && self.returncode.is_none() {
            false
        } else {
            self.returncode = Some(0);
            true
        }
    }

    fn kill(&mut self) {
        self.killed = true;
        self.returncode = Some(-9);
    }

    fn wait(&mut self) {
        self.wait_calls.push(None);
    }
}

#[test]
fn serve_overlay_flag_launches_child_with_config() {
    let exe = Path::new("/opt/sttpipe");
    assert_eq!(
        overlay_command(exe, None),
        vec!["/opt/sttpipe".to_string(), "overlay".to_string()]
    );
    assert_eq!(
        overlay_command(exe, Some(Path::new("/tmp/vb.toml"))),
        vec![
            "/opt/sttpipe".to_string(),
            "--config".to_string(),
            "/tmp/vb.toml".to_string(),
            "overlay".to_string(),
        ]
    );
    let parsed = parse_args(&[
        "--config".to_string(),
        "/tmp/vb.toml".to_string(),
        "serve".to_string(),
        "--overlay".to_string(),
    ])
    .unwrap();
    assert_eq!(parsed.config, Some(PathBuf::from("/tmp/vb.toml")));
    assert_eq!(parsed.command, Command::Serve { overlay: true });
}

#[test]
fn overlay_start_failure_does_not_stop_serve() {
    let mut seen = Vec::new();
    let mut logs = Vec::new();
    let child = start_overlay_with(
        Path::new("/opt/sttpipe"),
        Some(Path::new("/tmp/vb.toml")),
        |argv| {
            seen = argv.to_vec();
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no such executable",
            ))
        },
        |line| logs.push(line.to_string()),
    );
    assert!(child.is_none());
    assert_eq!(
        seen,
        vec![
            "/opt/sttpipe".to_string(),
            "--config".to_string(),
            "/tmp/vb.toml".to_string(),
            "overlay".to_string(),
        ]
    );
    assert_eq!(logs.len(), 1);
    assert!(
        logs[0].starts_with("sttpipe: overlay failed to start:"),
        "{:?}",
        logs
    );
    assert!(logs[0].contains("no such executable"), "{:?}", logs);
}

#[test]
fn stop_overlay_terminates_and_kills_after_timeout() {
    let mut proc = FakeProcess::new(false);
    stop_overlay(&mut proc);
    assert!(proc.terminated);
    assert!(!proc.killed);
    assert_eq!(proc.wait_calls, vec![Some(Duration::from_secs(2))]);

    let mut hanging = FakeProcess::new(true);
    stop_overlay(&mut hanging);
    assert!(hanging.terminated);
    assert!(hanging.killed);
    assert_eq!(
        hanging.wait_calls,
        vec![Some(Duration::from_secs(2)), None]
    );
}

#[test]
fn stop_overlay_leaves_exited_process_alone() {
    let mut proc = FakeProcess::new(false);
    proc.returncode = Some(0);
    stop_overlay(&mut proc);
    assert!(!proc.terminated);
    assert!(proc.wait_calls.is_empty());
}
