use std::path::Path;

pub const WORKER_RELATIVE_PATH: &str =
    "native/target/release/sttpipe-worker";

fn is_executable_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn executable_in_path(binary: &str) -> bool {
    if binary.contains('/') {
        return is_executable_file(Path::new(binary));
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(binary)))
}

fn executable_path(path: &Path) -> Option<String> {
    if !is_executable_file(path) {
        return None;
    }
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Some(canonical.to_string_lossy().into_owned());
    }
    Some(path.to_string_lossy().into_owned())
}

pub(super) fn resolve_worker_bin_with(
    binary: &str,
    exe_dir: Option<&Path>,
    manifest_dir: &Path,
) -> String {
    if executable_in_path(binary) {
        return binary.to_string();
    }
    if !binary.contains('/') {
        if let Some(dir) = exe_dir {
            if let Some(path) = executable_path(&dir.join(binary)) {
                return path;
            }
        }
    }
    let candidate = manifest_dir.join("../..").join(WORKER_RELATIVE_PATH);
    if let Some(path) = executable_path(&candidate) {
        return path;
    }
    binary.to_string()
}

pub fn resolve_worker_bin(binary: &str) -> String {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));
    resolve_worker_bin_with(
        binary,
        exe_dir.as_deref(),
        Path::new(env!("CARGO_MANIFEST_DIR")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-config-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn worker_resolves_next_to_executable() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("worker-sibling");
        let bin_dir = root.join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let name = "sttpipe-worker-test-sibling";
        let worker = bin_dir.join(name);
        fs::write(&worker, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&worker, fs::Permissions::from_mode(0o755)).unwrap();
        let resolved = resolve_worker_bin_with(name, Some(&bin_dir), &root.join("manifest"));
        assert_eq!(
            resolved,
            fs::canonicalize(&worker).unwrap().to_string_lossy()
        );
    }
}
