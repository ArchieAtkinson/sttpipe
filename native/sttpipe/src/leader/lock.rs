//! Single-instance guard for the leader palette.
//!
//! The palette grabs the keyboard exclusively, so two instances at once would
//! both hold a grab (and closing one would hand the keyboard to the other).
//! A non-blocking `flock` on a file beside the daemon socket keeps at most one
//! leader alive; the kernel releases the lock when the process exits.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// Lock file path for the leader serving `socket_path`.
pub fn lock_path(socket_path: &Path) -> PathBuf {
    socket_path.with_extension("leader.lock")
}

/// Holds the leader lock for as long as it is alive.
pub struct LeaderLock {
    file: File,
}

impl LeaderLock {
    /// Acquires the lock without blocking. Returns `Ok(None)` when another
    /// leader already holds it.
    pub fn acquire(path: &Path) -> io::Result<Option<Self>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if result == 0 {
            return Ok(Some(Self { file }));
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        Err(error)
    }
}

impl Drop for LeaderLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_lock_path() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "sttpipe-leader-lock-{}-{nanos}.lock",
            std::process::id()
        ))
    }

    #[test]
    fn lock_path_sits_beside_the_socket() {
        assert_eq!(
            lock_path(Path::new("/run/user/1000/sttpipe.sock")),
            PathBuf::from("/run/user/1000/sttpipe.leader.lock")
        );
    }

    #[test]
    fn second_acquire_fails_until_the_first_is_dropped() {
        let path = temp_lock_path();
        let first = LeaderLock::acquire(&path).unwrap().unwrap();
        assert!(LeaderLock::acquire(&path).unwrap().is_none());
        drop(first);
        assert!(LeaderLock::acquire(&path).unwrap().is_some());
        let _ = std::fs::remove_file(&path);
    }
}
