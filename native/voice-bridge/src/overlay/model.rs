use voice_bridge_toolkit::config::Config;
use crate::overlay::niri::read_niri_binds;
use serde_json::Value;

pub const METER_TIME_CONSTANT_S: f32 = 0.08;
pub const METER_SNAP: f32 = 0.001;

#[derive(Debug, Clone, PartialEq)]
pub struct OverlaySnapshot {
    pub connected: bool,
    pub state: String,
    pub tag: String,
    pub input_level: f32,
}

impl OverlaySnapshot {
    pub fn offline() -> Self {
        Self {
            connected: false,
            state: "idle".to_string(),
            tag: "prose".to_string(),
            input_level: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct QueryReply {
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub input_level: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ViewState {
    pub headline: String,
    pub meter: f32,
    pub style: String,
}

fn level(raw: Option<&Value>) -> f32 {
    let Some(raw) = raw else {
        return 0.0;
    };
    let value = match raw {
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::String(text) => match text.parse::<f64>() {
            Ok(value) => value,
            Err(_) => return 0.0,
        },
        Value::Bool(value) => {
            if *value {
                1.0
            } else {
                0.0
            }
        }
        Value::Null | Value::Array(_) | Value::Object(_) => return 0.0,
    };
    if !value.is_finite() {
        return 0.0;
    }
    value.clamp(0.0, 1.0) as f32
}

pub fn snapshot_from_reply(reply: &Value) -> OverlaySnapshot {
    let Some(object) = reply.as_object() else {
        return OverlaySnapshot::offline();
    };
    if object.get("ok") != Some(&Value::Bool(true)) {
        return OverlaySnapshot::offline();
    }
    let state = object.get("state").and_then(Value::as_str);
    let tag = object.get("tag").and_then(Value::as_str);
    let (Some(state), Some(tag)) = (state, tag) else {
        return OverlaySnapshot::offline();
    };
    if !matches!(state, "idle" | "recording") || tag.is_empty() {
        return OverlaySnapshot::offline();
    }
    OverlaySnapshot {
        connected: true,
        state: state.to_string(),
        tag: tag.to_string(),
        input_level: level(object.get("input_level")),
    }
}

pub fn smooth_meter(current: f32, target: f32, dt: f32) -> f32 {
    if dt <= 0.0 {
        return current;
    }
    let alpha = 1.0 - (-dt / METER_TIME_CONSTANT_S).exp();
    let value = (current + (target - current) * alpha).clamp(0.0, 1.0);
    if (value - target).abs() < METER_SNAP {
        return target;
    }
    value
}

pub fn render_snapshot(snapshot: &OverlaySnapshot) -> ViewState {
    if !snapshot.connected {
        return ViewState {
            headline: "OFFLINE".to_string(),
            meter: 0.0,
            style: "offline".to_string(),
        };
    }
    if snapshot.state == "recording" {
        return ViewState {
            headline: format!("RECORDING · {}", snapshot.tag),
            meter: snapshot.input_level.clamp(0.0, 1.0),
            style: "recording".to_string(),
        };
    }
    ViewState {
        headline: format!("IDLE · {}", snapshot.tag),
        meter: 0.0,
        style: "idle".to_string(),
    }
}

pub fn resolve_overlay_binds(config: &Config) -> Vec<(String, String)> {
    if let Some(binds) = &config.overlay_binds {
        return binds
            .iter()
            .map(|bind| (bind.keys.clone(), bind.label.clone()))
            .collect();
    }
    let binds = read_niri_binds(&config.niri_config_path);
    if !binds.is_empty() {
        return binds;
    }
    voice_bridge_toolkit::config::DEFAULT_OVERLAY_BINDS
        .iter()
        .map(|(keys, label)| (keys.to_string(), label.to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use voice_bridge_toolkit::config::{load_config, Env};
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-overlay-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(keys, label)| (keys.to_string(), label.to_string()))
            .collect()
    }

    #[test]
    fn overlay_reply_recording_and_idle() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "thought",
            "input_level": 0.5
        }));
        assert_eq!(
            snapshot,
            OverlaySnapshot {
                connected: true,
                state: "recording".to_string(),
                tag: "thought".to_string(),
                input_level: 0.5,
            }
        );
        let view = render_snapshot(&snapshot);
        assert_eq!(view.headline, "RECORDING · thought");
        assert_eq!(view.meter, 0.5);
        assert_eq!(view.style, "recording");

        let idle = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "comment",
            "input_level": 0.8
        }));
        assert!(idle.connected);
        let view = render_snapshot(&idle);
        assert_eq!(view.headline, "IDLE · comment");
        assert_eq!(view.meter, 0.0);
        assert_eq!(view.style, "idle");

        let custom = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "note",
            "input_level": 0.0
        }));
        assert!(custom.connected);
        assert_eq!(custom.tag, "note");
    }

    #[test]
    fn overlay_malformed_reply_offline() {
        let replies = [
            json!(null),
            json!([]),
            json!({}),
            json!({"ok": false, "state": "recording", "tag": "prose", "input_level": 0.5}),
            json!({"state": "recording", "tag": "prose", "input_level": 0.5}),
            json!({"ok": "true", "state": "recording", "tag": "prose", "input_level": 0.5}),
            json!({"ok": true, "state": "weird", "tag": "prose", "input_level": 0.5}),
            json!({"ok": true, "state": "recording", "tag": "", "input_level": 0.5}),
            json!({"ok": true, "state": "recording", "input_level": 0.5}),
        ];
        for reply in replies {
            assert_eq!(
                snapshot_from_reply(&reply),
                OverlaySnapshot::offline(),
                "reply: {reply}"
            );
        }
        let view = render_snapshot(&OverlaySnapshot::offline());
        assert_eq!(view.headline, "OFFLINE");
        assert_eq!(view.meter, 0.0);
        assert_eq!(view.style, "offline");
    }

    #[test]
    fn overlay_bad_levels_clamped_or_zeroed() {
        let cases: [(Value, f32); 7] = [
            (json!("bad"), 0.0),
            (json!("NaN"), 0.0),
            (json!("inf"), 0.0),
            (json!(-1.0), 0.0),
            (json!(2.0), 1.0),
            (json!(null), 0.0),
            (Value::String("0.5".to_string()), 0.5),
        ];
        for (raw, expected) in cases {
            let snapshot = snapshot_from_reply(&json!({
                "ok": true,
                "state": "recording",
                "tag": "prose",
                "input_level": raw
            }));
            assert_eq!(snapshot.input_level, expected, "raw: {raw}");
        }
    }

    #[test]
    fn overlay_smooth_meter_approaches_without_overshoot() {
        let mut value = 0.0_f32;
        let mut values = Vec::new();
        for _ in 0..40 {
            value = smooth_meter(value, 0.8, 0.016);
            values.push(value);
            assert!((0.0..=0.8).contains(&value), "value: {value}");
        }
        assert!(values[0] > 0.0);
        assert!(values.windows(2).all(|pair| pair[1] >= pair[0]));
        assert_eq!(value, 0.8);
    }

    #[test]
    fn overlay_smooth_meter_decays_and_snaps() {
        let mut value = 0.6_f32;
        for _ in 0..40 {
            value = smooth_meter(value, 0.0, 0.016);
            assert!((0.0..=0.6).contains(&value), "value: {value}");
        }
        assert_eq!(value, 0.0);
        assert_eq!(smooth_meter(0.9995, 1.0, 0.016), 1.0);
        assert_eq!(smooth_meter(0.800, 0.8, 0.016), 0.8);
    }

    #[test]
    fn overlay_binds_from_niri_vs_explicit_vs_default() {
        let dir = temp_dir("binds");
        let env = Env::from_pairs(&[("HOME", &dir.to_string_lossy())]);
        let mut config = load_config(Some(&dir.join("missing.toml")), &env).unwrap();

        config.overlay_binds = None;
        config.niri_config_path = dir.join("missing.kdl");
        let defaults: Vec<(String, String)> = voice_bridge_toolkit::config::DEFAULT_OVERLAY_BINDS
            .iter()
            .map(|(keys, label)| (keys.to_string(), label.to_string()))
            .collect();
        assert_eq!(resolve_overlay_binds(&config), defaults);
        assert_eq!(
            defaults,
            pairs(&[
                ("Mod+Alt+V", "talk"),
                ("Mod+Alt+1", "prose"),
                ("Mod+Alt+2", "comment"),
                ("Mod+Alt+3", "thought"),
                ("Mod+Alt+Return", "paragraph"),
                ("Mod+Alt+M", "marker"),
            ])
        );

        let niri = dir.join("config.kdl");
        fs::write(
            &niri,
            "binds {\n    Ctrl+D { spawn \"voice-bridge\" \"session-toggle\"; }\n\
             Ctrl+M { spawn \"voice-bridge\" \"marker\"; }\n}\n",
        )
        .unwrap();
        config.niri_config_path = niri.clone();
        assert_eq!(
            resolve_overlay_binds(&config),
            pairs(&[("Ctrl+D", "talk"), ("Ctrl+M", "marker")])
        );

        config.overlay_binds = Some(vec![voice_bridge_toolkit::config::OverlayBind {
            keys: "Ctrl+O".to_string(),
            label: "overlay".to_string(),
        }]);
        assert_eq!(
            resolve_overlay_binds(&config),
            pairs(&[("Ctrl+O", "overlay")])
        );

        config.overlay_binds = Some(Vec::new());
        assert!(resolve_overlay_binds(&config).is_empty());
    }

    #[test]
    fn overlay_fetch_without_daemon_offline() {
        let dir = temp_dir("fetch");
        let start = Instant::now();
        let snapshot = crate::overlay::client::fetch_snapshot(
            &dir.join("missing.sock"),
            Duration::from_secs(1),
        );
        assert_eq!(snapshot, OverlaySnapshot::offline());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}
