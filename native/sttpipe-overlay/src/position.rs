use std::fs;

const POSITION_FILE_NAME: &str = "overlay-position.json";

pub(crate) fn position_file_path_for_platform(
    xdg_state_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    macos: bool,
) -> Option<std::path::PathBuf> {
    let home = home.filter(|value| !value.is_empty());
    if macos {
        return Some(
            std::path::PathBuf::from(home?)
                .join("Library/Application Support/sttpipe")
                .join(POSITION_FILE_NAME),
        );
    }
    let state_home = xdg_state_home
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| home.map(|home| std::path::PathBuf::from(home).join(".local/state")))?;
    Some(state_home.join("sttpipe").join(POSITION_FILE_NAME))
}

pub(crate) fn position_file_path_with(
    xdg_state_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    position_file_path_for_platform(xdg_state_home, home, cfg!(target_os = "macos"))
}

pub fn position_file_path() -> Option<std::path::PathBuf> {
    position_file_path_with(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"))
}

pub(crate) const POSITION_VERSION: u64 = 2;

/// Reads the versioned centre-anchor position format. Pre-release unversioned
/// `{x,y}` files recorded a handle top-left without the form/width, so they
/// cannot be converted correctly for both dot and pill saves; treat them as
/// absent and fall back to the default top-centre position instead of guessing.
pub fn load_position(path: &std::path::Path) -> Option<(i32, i32)> {
    let text = fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let object = value.as_object()?;
    if object.get("version").and_then(serde_json::Value::as_u64) != Some(POSITION_VERSION)
        || object.get("anchor").and_then(serde_json::Value::as_str) != Some("center")
    {
        return None;
    }
    let x = object.get("x")?.as_i64()?;
    let y = object.get("y")?.as_i64()?;
    let x = i32::try_from(x).ok()?;
    let y = i32::try_from(y).ok()?;
    Some((x, y))
}

pub fn save_position(path: &std::path::Path, anchor: (i32, i32)) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = serde_json::json!({
        "version": POSITION_VERSION,
        "anchor": "center",
        "x": anchor.0,
        "y": anchor.1,
    });
    fs::write(path, format!("{data}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn position_file_path_honours_xdg_state_home_and_home_fallback() {
        use std::ffi::OsString;
        use std::path::PathBuf;
        let xdg = OsString::from("/tmp/fake-xdg-state");
        let home = OsString::from("/tmp/fake-home");
        assert_eq!(
            position_file_path_for_platform(Some(xdg.clone()), Some(home.clone()), false),
            Some(PathBuf::from(
                "/tmp/fake-xdg-state/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(
            position_file_path_for_platform(None, Some(home.clone()), false),
            Some(PathBuf::from(
                "/tmp/fake-home/.local/state/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(
            position_file_path_for_platform(Some(OsString::new()), Some(home.clone()), false),
            Some(PathBuf::from(
                "/tmp/fake-home/.local/state/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(
            position_file_path_for_platform(Some(xdg), Some(home.clone()), true),
            Some(PathBuf::from(
                "/tmp/fake-home/Library/Application Support/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(
            position_file_path_for_platform(None, Some(home), true),
            Some(PathBuf::from(
                "/tmp/fake-home/Library/Application Support/sttpipe/overlay-position.json"
            ))
        );
        assert_eq!(position_file_path_for_platform(None, None, false), None);
        assert_eq!(position_file_path_for_platform(None, None, true), None);
    }

    #[test]
    fn position_state_round_trip_and_invalid_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-position-{}-{}",
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let path = dir.join("nested/overlay-position.json");
        assert_eq!(load_position(&path), None);

        // Unversioned old files recorded a top-left without the handle width;
        // they are incompatible and fall back to the default position.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{\"x\": 100, \"y\": 50}\n").unwrap();
        assert_eq!(load_position(&path), None);

        // New saves explicitly record version 2 centre semantics and round-trip.
        save_position(&path, (321, 123)).unwrap();
        let raw: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(raw["version"], POSITION_VERSION);
        assert_eq!(raw["anchor"], "center");
        assert_eq!(raw["x"], 321);
        assert_eq!(raw["y"], 123);
        assert_eq!(load_position(&path), Some((321, 123)));

        fs::write(&path, "not json").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(&path, "{\"x\": 1.5, \"y\": 2}").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(&path, "{\"x\": 99999999999999, \"y\": 2}").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(&path, "{\"x\": 5}").unwrap();
        assert_eq!(load_position(&path), None);
        // Partial or unknown version markers are rejected, never read as legacy.
        fs::write(&path, "{\"version\": 2, \"x\": 5, \"y\": 6}").unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(
            &path,
            "{\"version\": 3, \"anchor\": \"center\", \"x\": 5, \"y\": 6}",
        )
        .unwrap();
        assert_eq!(load_position(&path), None);
        fs::write(
            &path,
            "{\"version\": 2, \"anchor\": \"top-left\", \"x\": 5, \"y\": 6}",
        )
        .unwrap();
        assert_eq!(load_position(&path), None);
        fs::remove_dir_all(dir).unwrap();
    }
}
