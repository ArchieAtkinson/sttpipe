//! Minimal `wtype` CLI subset for macOS text injection.
//!
//! Supported invocations match what `plugins/helix.lua` emits:
//!   sttpipe-type -- <text>
//!   sttpipe-type -M <mod> ... -k <key> -m <mod> ...

#![cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]

use std::process::ExitCode;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Text(String),
    Key {
        key: String,
        mods_down: Vec<String>,
        mods_up: Vec<String>,
    },
}

fn parse_args(args: &[String]) -> Result<Vec<Action>, String> {
    let mut actions = Vec::new();
    let mut mods_down: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-M" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| "-M requires a modifier name".to_string())?;
                mods_down.push(value.clone());
                i += 2;
            }
            "-k" => {
                let key = args
                    .get(i + 1)
                    .ok_or_else(|| "-k requires a key name".to_string())?
                    .clone();
                i += 2;
                let mut mods_up = Vec::new();
                while i < args.len() && args[i] == "-m" {
                    let value = args
                        .get(i + 1)
                        .ok_or_else(|| "-m requires a modifier name".to_string())?;
                    mods_up.push(value.clone());
                    i += 2;
                }
                actions.push(Action::Key {
                    key,
                    mods_down: std::mem::take(&mut mods_down),
                    mods_up,
                });
            }
            "-m" => return Err("-m must follow -k".to_string()),
            "--" => {
                let text = args
                    .get(i + 1)
                    .ok_or_else(|| "-- requires a text argument".to_string())?
                    .clone();
                if i + 2 < args.len() {
                    return Err("unexpected arguments after text".to_string());
                }
                actions.push(Action::Text(text));
                i += 2;
            }
            other => return Err(format!("unsupported argument: {other}")),
        }
    }
    if !mods_down.is_empty() {
        return Err("-M modifier without a following -k key".to_string());
    }
    Ok(actions)
}

/// Returns the CGEventFlags bit value for a wtype modifier name.
fn modifier_mask(name: &str) -> Result<u64, String> {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Ok(1 << 18),
        "alt" | "option" => Ok(1 << 19),
        "shift" => Ok(1 << 17),
        "super" | "logo" | "win" | "cmd" | "command" => Ok(1 << 20),
        other => Err(format!("unsupported modifier: {other}")),
    }
}

/// US layout virtual keycode for a wtype/xkb keysym name.
fn key_code(name: &str) -> Option<u16> {
    if name.chars().count() == 1 {
        let ch = name.chars().next()?;
        let lower = ch.to_ascii_lowercase();
        if let Some(code) = match lower {
            'a' => Some(0x00),
            's' => Some(0x01),
            'd' => Some(0x02),
            'f' => Some(0x03),
            'h' => Some(0x04),
            'g' => Some(0x05),
            'z' => Some(0x06),
            'x' => Some(0x07),
            'c' => Some(0x08),
            'v' => Some(0x09),
            'b' => Some(0x0B),
            'q' => Some(0x0C),
            'w' => Some(0x0D),
            'e' => Some(0x0E),
            'r' => Some(0x0F),
            'y' => Some(0x10),
            't' => Some(0x11),
            '1' => Some(0x12),
            '2' => Some(0x13),
            '3' => Some(0x14),
            '4' => Some(0x15),
            '6' => Some(0x16),
            '5' => Some(0x17),
            '=' => Some(0x18),
            '9' => Some(0x19),
            '7' => Some(0x1A),
            '-' => Some(0x1B),
            '8' => Some(0x1C),
            '0' => Some(0x1D),
            ']' => Some(0x1E),
            'o' => Some(0x1F),
            'u' => Some(0x20),
            '[' => Some(0x21),
            'i' => Some(0x22),
            'p' => Some(0x23),
            'l' => Some(0x25),
            'j' => Some(0x26),
            '\'' => Some(0x27),
            'k' => Some(0x28),
            ';' => Some(0x29),
            '\\' => Some(0x2A),
            ',' => Some(0x2B),
            '/' => Some(0x2C),
            'n' => Some(0x2D),
            'm' => Some(0x2E),
            '.' => Some(0x2F),
            '`' => Some(0x32),
            ' ' => Some(0x31),
            _ => None,
        } {
            return Some(code);
        }
    }
    match name {
        "Return" | "return" | "Enter" | "enter" => Some(0x24),
        "Escape" | "escape" | "Esc" | "esc" => Some(0x35),
        "BackSpace" | "backspace" | "Backspace" => Some(0x33),
        "Tab" | "tab" => Some(0x30),
        "space" | "Space" => Some(0x31),
        "Delete" | "delete" => Some(0x75),
        "Left" | "left" => Some(0x7B),
        "Right" | "right" => Some(0x7C),
        "Down" | "down" => Some(0x7D),
        "Up" | "up" => Some(0x7E),
        "Home" | "home" => Some(0x73),
        "End" | "end" => Some(0x77),
        "PageUp" | "pageup" => Some(0x74),
        "PageDown" | "pagedown" => Some(0x79),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::{modifier_mask, Action};
    use objc2_application_services::AXIsProcessTrusted;
    use objc2_core_graphics::{
        CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    };
    use std::ffi::c_ulong;

    const ACCESSIBILITY_MESSAGE: &str = "sttpipe-type: Accessibility permission is required. \
Open System Settings \u{2192} Privacy & Security \u{2192} Accessibility and enable the \
application running sttpipe-type (for example Terminal or sttpipe), then try again.";

    pub fn run(actions: &[Action]) -> Result<(), String> {
        if !unsafe { AXIsProcessTrusted() } {
            return Err(ACCESSIBILITY_MESSAGE.to_string());
        }
        let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState);
        let source_ref = source.as_deref();
        for action in actions {
            match action {
                Action::Text(text) => {
                    let units: Vec<u16> = text.encode_utf16().collect();
                    let mut start = 0;
                    while start < units.len() {
                        let mut end = (start + 20).min(units.len());
                        if end < units.len() && (0xD800..=0xDBFF).contains(&units[end - 1]) {
                            end -= 1;
                        }
                        if end == start {
                            end = (start + 1).min(units.len());
                        }
                        post_unicode_chunk(source_ref, &units[start..end])?;
                        start = end;
                    }
                }
                Action::Key {
                    key,
                    mods_down,
                    mods_up,
                } => {
                    let code =
                        super::key_code(key).ok_or_else(|| format!("unsupported key: {key}"))?;
                    let mut flags = 0u64;
                    for name in mods_down.iter().chain(mods_up.iter()) {
                        flags |= modifier_mask(name)?;
                    }
                    let flags = CGEventFlags::from_bits_retain(flags);
                    post_key(source_ref, code, true, flags)?;
                    post_key(source_ref, code, false, flags)?;
                }
            }
        }
        Ok(())
    }

    fn post_key(
        source: Option<&CGEventSource>,
        code: u16,
        key_down: bool,
        flags: CGEventFlags,
    ) -> Result<(), String> {
        let event = CGEvent::new_keyboard_event(source, code, key_down)
            .ok_or_else(|| "failed to create CGEvent keyboard event".to_string())?;
        CGEvent::set_flags(Some(&event), flags);
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        Ok(())
    }

    fn post_unicode_chunk(source: Option<&CGEventSource>, units: &[u16]) -> Result<(), String> {
        if units.is_empty() {
            return Ok(());
        }
        let down = CGEvent::new_keyboard_event(source, 0, true)
            .ok_or_else(|| "failed to create CGEvent keyboard event".to_string())?;
        let up = CGEvent::new_keyboard_event(source, 0, false)
            .ok_or_else(|| "failed to create CGEvent keyboard event".to_string())?;
        unsafe {
            CGEvent::keyboard_set_unicode_string(
                Some(&down),
                units.len() as c_ulong,
                units.as_ptr(),
            );
            CGEvent::keyboard_set_unicode_string(Some(&up), units.len() as c_ulong, units.as_ptr());
        }
        let flags = CGEventFlags::empty();
        CGEvent::set_flags(Some(&down), flags);
        CGEvent::set_flags(Some(&up), flags);
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&down));
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&up));
        Ok(())
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    #[cfg(not(target_os = "macos"))]
    {
        let _ = args;
        eprintln!("sttpipe-type: text injection is only supported on macOS");
        return ExitCode::from(1);
    }

    #[cfg(target_os = "macos")]
    {
        let actions = match parse_args(&args) {
            Ok(actions) => actions,
            Err(message) => {
                eprintln!("sttpipe-type: {message}");
                eprintln!("usage: sttpipe-type [-- <text> | -M <mod> ... -k <key> -m <mod> ...]");
                return ExitCode::from(2);
            }
        };
        match macos::run(&actions) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("{message}");
                ExitCode::from(1)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_text_event() {
        let args = vec!["--".to_string(), "hi there".to_string()];
        assert_eq!(
            parse_args(&args).unwrap(),
            vec![Action::Text("hi there".to_string())]
        );
    }

    #[test]
    fn parses_key_with_modifiers() {
        let args: Vec<String> = ["-M", "ctrl", "-k", "s", "-m", "ctrl"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            parse_args(&args).unwrap(),
            vec![Action::Key {
                key: "s".to_string(),
                mods_down: vec!["ctrl".to_string()],
                mods_up: vec!["ctrl".to_string()],
            }]
        );
    }

    #[test]
    fn parses_plain_key() {
        let args: Vec<String> = ["-k", "Return"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            parse_args(&args).unwrap(),
            vec![Action::Key {
                key: "Return".to_string(),
                mods_down: vec![],
                mods_up: vec![],
            }]
        );
    }

    #[test]
    fn rejects_unknown_argument() {
        let args = vec!["--sleep".to_string(), "10".to_string()];
        assert!(parse_args(&args).is_err());
    }

    #[test]
    fn maps_helix_keys() {
        assert_eq!(key_code("Return"), Some(0x24));
        assert_eq!(key_code("Escape"), Some(0x35));
        assert_eq!(key_code("BackSpace"), Some(0x33));
        assert_eq!(key_code("s"), Some(0x01));
        assert_eq!(key_code("i"), Some(0x22));
        assert_eq!(key_code("nonexistent"), None);
    }

    #[test]
    fn maps_modifiers() {
        assert_eq!(modifier_mask("ctrl").unwrap(), 1 << 18);
        assert_eq!(modifier_mask("shift").unwrap(), 1 << 17);
        assert_eq!(modifier_mask("alt").unwrap(), 1 << 19);
        assert_eq!(modifier_mask("super").unwrap(), 1 << 20);
        assert!(modifier_mask("hyper").is_err());
    }
}
