use std::io;
use std::path::Path;
use std::process::Child;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command as ProcessCommand;
use std::time::{Duration, Instant};

pub fn overlay_command(exe: &Path, config_path: Option<&Path>) -> Vec<String> {
    let mut command = vec![exe.to_string_lossy().into_owned()];
    if let Some(path) = config_path {
        command.push("--config".to_string());
        command.push(path.to_string_lossy().into_owned());
    }
    command.push("overlay".to_string());
    command
}

pub(crate) trait OverlayProcess {
    fn poll(&mut self) -> Option<i32>;
    fn terminate(&mut self);
    fn wait_timeout(&mut self, timeout: Duration) -> bool;
    fn kill(&mut self);
    fn wait(&mut self);
}

impl OverlayProcess for Child {
    fn poll(&mut self) -> Option<i32> {
        match self.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            Ok(None) => None,
            Err(_) => Some(-1),
        }
    }

    fn terminate(&mut self) {
        unsafe {
            libc::kill(self.id() as i32, libc::SIGTERM);
        }
    }

    fn wait_timeout(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            match self.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) => {}
                Err(_) => return true,
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn kill(&mut self) {
        let _ = Child::kill(self);
    }

    fn wait(&mut self) {
        let _ = Child::wait(self);
    }
}

pub(crate) fn stop_overlay(process: &mut dyn OverlayProcess) {
    if process.poll().is_some() {
        return;
    }
    process.terminate();
    if !process.wait_timeout(Duration::from_secs(2)) {
        process.kill();
        process.wait();
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn spawn_overlay_child(argv: &[String]) -> io::Result<Child> {
    if argv.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty overlay command",
        ));
    }
    ProcessCommand::new(&argv[0]).args(&argv[1..]).spawn()
}

pub(crate) fn start_overlay_with<F, L>(
    exe: &Path,
    config_path: Option<&Path>,
    spawn: F,
    log: L,
) -> Option<Child>
where
    F: FnOnce(&[String]) -> io::Result<Child>,
    L: FnOnce(&str),
{
    let argv = overlay_command(exe, config_path);
    match spawn(&argv) {
        Ok(child) => Some(child),
        Err(error) => {
            log(&format!("sttpipe: overlay failed to start: {error}"));
            None
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn start_overlay(config_path: Option<&Path>) -> Option<Child> {
    match std::env::current_exe() {
        Ok(exe) => start_overlay_with(&exe, config_path, spawn_overlay_child, |line| {
            eprintln!("{line}");
        }),
        Err(error) => {
            eprintln!("sttpipe: overlay failed to start: {error}");
            None
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn start_overlay(_config_path: Option<&Path>) -> Option<Child> {
    eprintln!("sttpipe: overlay is not supported on this platform yet");
    None
}
