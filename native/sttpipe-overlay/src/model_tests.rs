    use super::*;
    use serde_json::json;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-overlay-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn overlay_reply_recording_and_idle() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "thought",
            "input_level": 0.5,
            "display": {}
        }));
        assert_eq!(
            snapshot,
            OverlaySnapshot {
                connected: true,
                state: "recording".to_string(),
                tag: Some("thought".to_string()),
                input_level: 0.5,
                display: BTreeMap::new(),
                draft: None,
                error: None,
            }
        );

        let idle = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "comment",
            "input_level": 0.8
        }));
        assert!(idle.connected);
        assert_eq!(idle.tag.as_deref(), Some("comment"));

        let custom = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "note",
            "input_level": 0.0
        }));
        assert!(custom.connected);
        assert_eq!(custom.tag.as_deref(), Some("note"));
    }

    #[test]
    fn overlay_null_tag_is_connected_and_omits_tag_item() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {}
        }));
        assert!(snapshot.connected);
        assert_eq!(snapshot.tag, None);
        let items = parse_overlay_items(&["state".to_string(), "tag".to_string()]).items;
        let panel = build_panel(&snapshot, &items);
        assert_eq!(panel.style, "idle");
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "IDLE".to_string(),
                style: "idle".to_string(),
            }]
        );
    }

    #[test]
    fn overlay_error_shows_err_in_idle_and_recording() {
        let items = parse_overlay_items(&["state".to_string()]).items;
        for (state, style) in [("idle", "idle"), ("recording", "recording")] {
            let snapshot = snapshot_from_reply(&json!({
                "ok": true,
                "state": state,
                "tag": null,
                "input_level": 0.0,
                "display": {},
                "error": "no mic"
            }));
            assert!(snapshot.connected);
            assert_eq!(snapshot.error.as_deref(), Some("no mic"));
            let panel = build_panel(&snapshot, &items);
            assert_eq!(
                panel.items,
                vec![InlineItem::State {
                    text: "ERR".to_string(),
                    style: style.to_string(),
                }]
            );
            // An idle error stays visible as a pill instead of collapsing to a dot.
            assert_eq!(overlay_form(&snapshot, &panel), OverlayForm::Pill);
        }
    }

    #[test]
    fn overlay_offline_stays_off_even_with_error() {
        let snapshot = OverlaySnapshot::offline();
        let panel = build_panel(
            &snapshot,
            &parse_overlay_items(&["state".to_string()]).items,
        );
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "OFF".to_string(),
                style: "offline".to_string(),
            }]
        );
        assert_eq!(state_label(false, "recording", true), "OFF");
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
            json!({"ok": true, "state": "recording", "tag": 7, "input_level": 0.5}),
            json!({"ok": true, "state": "recording", "input_level": 0.5}),
            json!({"ok": true, "state": "recording", "tag": "prose", "display": []}),
        ];
        for reply in replies {
            assert_eq!(
                snapshot_from_reply(&reply),
                OverlaySnapshot::offline(),
                "reply: {reply}"
            );
        }
    }

    #[test]
    fn overlay_offline_panel_shows_off_and_selected_items() {
        let snapshot = OverlaySnapshot::offline();
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "silence.speaking".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items);
        assert_eq!(panel.style, "offline");
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "OFF".to_string(),
                style: "offline".to_string(),
            }]
        );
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
    fn overlay_item_selection_order_and_unknown_skipped() {
        let selected = parse_overlay_items(&[
            "tag".to_string(),
            "state".to_string(),
            "bogus".to_string(),
            "bad.name.extra".to_string(),
            "cues.active".to_string(),
            "keybinds".to_string(),
            "level".to_string(),
        ]);
        assert_eq!(
            selected.items,
            vec![
                OverlayItem::Tag,
                OverlayItem::State,
                OverlayItem::Plugin("cues.active".to_string()),
            ]
        );
        assert_eq!(
            selected.skipped,
            vec![
                "bogus".to_string(),
                "bad.name.extra".to_string(),
                "keybinds".to_string(),
                "level".to_string(),
            ]
        );

        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "thought",
            "input_level": 0.4,
            "display": {
                "cues.active": {"type": "badge", "text": "thought"},
                "cues.missing": {"type": "text", "text": "ignored"}
            }
        }));
        let panel = build_panel(&snapshot, &selected.items);
        assert_eq!(panel.style, "recording");
        assert_eq!(
            panel.items,
            vec![
                InlineItem::Tag {
                    text: "thought".to_string()
                },
                InlineItem::State {
                    text: "REC".to_string(),
                    style: "recording".to_string(),
                },
                InlineItem::Plugin {
                    key: "cues.active".to_string(),
                    primitive: DisplayPrimitive::Badge("thought".to_string()),
                },
            ]
        );

        // A selected plugin item that is not currently published is skipped.
        let missing = parse_overlay_items(&[
            "state".to_string(),
            "cues.missing".to_string(),
            "cues.nope".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &missing);
        assert_eq!(
            panel.items,
            vec![
                InlineItem::State {
                    text: "REC".to_string(),
                    style: "recording".to_string(),
                },
                InlineItem::Plugin {
                    key: "cues.missing".to_string(),
                    primitive: DisplayPrimitive::Text("ignored".to_string()),
                },
            ]
        );
    }

    #[test]
    fn overlay_oversized_plugin_selectors_are_skipped() {
        let long_plugin = format!("{}.item", "p".repeat(65));
        let long_item = format!("plugin.{}", "i".repeat(65));
        let max_plugin = format!("{}.item", "p".repeat(64));
        let max_item = format!("plugin.{}", "i".repeat(64));
        let selected = parse_overlay_items(&[
            long_plugin.clone(),
            long_item.clone(),
            max_plugin.clone(),
            max_item.clone(),
        ]);
        assert_eq!(
            selected.items,
            vec![
                OverlayItem::Plugin(max_plugin),
                OverlayItem::Plugin(max_item),
            ]
        );
        assert_eq!(selected.skipped, vec![long_plugin, long_item]);
    }

    #[test]
    fn overlay_renders_plugin_display_primitives() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {
                "demo.text": {"type": "text", "text": "hello"},
                "demo.value": {"type": "value", "value": 3},
                "demo.badge": {"type": "badge", "text": "on"},
                "demo.meter": {"type": "meter", "value": 0.25},
                "demo.light": {"type": "light", "on": true},
                "demo.bad": {"type": "meter", "value": 9}
            }
        }));
        let items = parse_overlay_items(&[
            "demo.text".to_string(),
            "demo.value".to_string(),
            "demo.badge".to_string(),
            "demo.meter".to_string(),
            "demo.light".to_string(),
            "demo.bad".to_string(),
        ])
        .items;
        let panel = build_panel(&snapshot, &items);
        assert_eq!(
            panel.items,
            vec![
                InlineItem::Plugin {
                    key: "demo.text".to_string(),
                    primitive: DisplayPrimitive::Text("hello".to_string()),
                },
                InlineItem::Plugin {
                    key: "demo.value".to_string(),
                    primitive: DisplayPrimitive::Value(json!(3)),
                },
                InlineItem::Plugin {
                    key: "demo.badge".to_string(),
                    primitive: DisplayPrimitive::Badge("on".to_string()),
                },
                InlineItem::Plugin {
                    key: "demo.meter".to_string(),
                    primitive: DisplayPrimitive::Meter(0.25),
                },
                InlineItem::Plugin {
                    key: "demo.light".to_string(),
                    primitive: DisplayPrimitive::Light(true),
                },
            ]
        );
    }

    #[test]
    fn overlay_fetch_without_daemon_offline() {
        let dir = temp_dir("fetch");
        let start = Instant::now();
        let snapshot = crate::snapshot::fetch_snapshot(
            &dir.join("missing.sock"),
            Duration::from_secs(1),
        );
        assert_eq!(snapshot, OverlaySnapshot::offline());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    fn serve_once(socket: &PathBuf, status: Value, display: Value) -> thread::JoinHandle<()> {
        let listener = UnixListener::bind(socket).unwrap();
        thread::spawn(move || {
            // Each send_command call opens its own connection.
            for _ in 0..2 {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut writer = stream;
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 {
                    continue;
                }
                let request: Value = serde_json::from_str(line.trim()).unwrap();
                let reply = match request["cmd"].as_str() {
                    Some("status") => status.clone(),
                    Some("display") => display.clone(),
                    other => json!({"ok": false, "error": format!("unknown command: {:?}", other)}),
                };
                writeln!(writer, "{reply}").unwrap();
                writer.flush().unwrap();
            }
        })
    }

    #[test]
    fn overlay_fetch_reads_status_and_display_and_reconnects() {
        let dir = temp_dir("reconnect");
        let socket = dir.join("vb.sock");
        let status = json!({
            "ok": true,
            "state": "recording",
            "tag": null,
            "input_level": 0.5,
            "display": {"stale.item": {"type": "text", "text": "old"}}
        });
        let display = json!({
            "ok": true,
            "items": {"cues.active": {"type": "badge", "text": "prose"}}
        });
        let server = serve_once(&socket, status, display);
        let snapshot = crate::snapshot::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert!(snapshot.connected);
        assert_eq!(snapshot.tag, None);
        assert_eq!(snapshot.input_level, 0.5);
        assert_eq!(
            snapshot.display.get("cues.active"),
            Some(&DisplayPrimitive::Badge("prose".to_string()))
        );
        assert!(!snapshot.display.contains_key("stale.item"));

        // Daemon gone: offline rather than stale data.
        let offline = crate::snapshot::fetch_snapshot(&socket, Duration::from_secs(1));
        assert_eq!(offline, OverlaySnapshot::offline());

        // Daemon returns: next poll reconnects.
        fs::remove_file(&socket).unwrap();
        let status = json!({
            "ok": true,
            "state": "idle",
            "tag": "thought",
            "input_level": 0.0,
            "display": {}
        });
        let display = json!({"ok": true, "items": {}});
        let server = serve_once(&socket, status, display);
        let snapshot = crate::snapshot::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert!(snapshot.connected);
        assert_eq!(snapshot.tag.as_deref(), Some("thought"));
    }

    #[test]
    fn overlay_fetch_malformed_display_is_offline_then_reconnects() {
        let dir = temp_dir("malformed-display");
        let socket = dir.join("vb.sock");
        let status = json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.4,
            "display": {}
        });
        let malformed_display = json!({"ok": false, "error": "bad display reply"});
        let server = serve_once(&socket, status.clone(), malformed_display);
        let snapshot = crate::snapshot::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert_eq!(snapshot, OverlaySnapshot::offline());

        // A later poll against a healthy daemon recovers.
        fs::remove_file(&socket).unwrap();
        let valid_display = json!({
            "ok": true,
            "items": {"cues.active": {"type": "badge", "text": "prose"}}
        });
        let server = serve_once(&socket, status, valid_display);
        let snapshot = crate::snapshot::fetch_snapshot(&socket, Duration::from_secs(1));
        server.join().unwrap();
        assert!(snapshot.connected);
        assert_eq!(
            snapshot.display.get("cues.active"),
            Some(&DisplayPrimitive::Badge("prose".to_string()))
        );
    }

    #[test]
    fn overlay_fetch_sequential_polls() {
        // Guard that the fetch helper does not retain a connection across polls:
        // two sequential calls against a server accepting two connections work.
        let dir = temp_dir("sequential");
        let socket = dir.join("vb.sock");
        let status = json!({"ok": true, "state": "idle", "tag": null, "input_level": 0.0});
        let display = json!({"ok": true, "items": {}});
        let first = serve_once(&socket, status.clone(), display.clone());
        let _ = crate::snapshot::fetch_snapshot(&socket, Duration::from_secs(1));
        first.join().unwrap();
        fs::remove_file(&socket).unwrap();
        let second = serve_once(&socket, status, display);
        let snapshot = crate::snapshot::fetch_snapshot(&socket, Duration::from_secs(1));
        second.join().unwrap();
        assert!(snapshot.connected);
    }

    #[test]
    fn overlay_parses_draft_status_field() {
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.2,
            "display": {},
            "draft": {"text": "hello ", "preview": "world", "tentative": " again"}
        }));
        assert_eq!(
            snapshot.draft,
            Some(DraftView {
                text: "hello ".to_string(),
                preview: "world".to_string(),
                tentative: " again".to_string(),
            })
        );
        let empty = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": ""}
        }));
        assert_eq!(empty.draft, Some(DraftView::default()));
        let without_field = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {}
        }));
        assert_eq!(without_field.draft, None);
        let malformed = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": 3}
        }));
        assert_eq!(malformed.draft, None);
    }

    #[test]
    fn overlay_draft_item_is_selected_and_skipped_when_empty() {
        let selected = parse_overlay_items(&[
            "state".to_string(),
            "draft".to_string(),
            "tag".to_string(),
        ]);
        assert_eq!(
            selected.items,
            vec![OverlayItem::State, OverlayItem::Draft, OverlayItem::Tag]
        );
        let snapshot = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.1,
            "display": {},
            "draft": {"text": "draft text ", "preview": "still speaking", "tentative": " more"}
        }));
        let panel = build_panel(&snapshot, &selected.items);
        assert_eq!(
            panel.draft,
            Some(DraftView {
                text: "draft text ".to_string(),
                preview: "still speaking".to_string(),
                tentative: " more".to_string(),
            })
        );
        assert!(panel
            .items
            .iter()
            .all(|item| !matches!(item, InlineItem::Tag { text } if text == "draft")));

        let without_item = build_panel(
            &snapshot,
            &parse_overlay_items(&["state".to_string(), "tag".to_string()]).items,
        );
        assert_eq!(without_item.draft, None);

        let empty = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": ""}
        }));
        assert_eq!(build_panel(&empty, &selected.items).draft, None);

        let empty_recording = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": "", "tentative": " "}
        }));
        assert_eq!(build_panel(&empty_recording, &selected.items).draft, None);
    }

    #[test]
    fn overlay_form_selects_dot_only_when_connected_idle_without_error_or_draft() {
        let state_only = parse_overlay_items(&["state".to_string()]).items;
        let with_tag = parse_overlay_items(&["state".to_string(), "tag".to_string()]).items;
        let with_draft = parse_overlay_items(&["state".to_string(), "draft".to_string()]).items;

        let idle = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {}
        }));
        let panel = build_panel(&idle, &state_only);
        assert_eq!(overlay_form(&idle, &panel), OverlayForm::Dot);

        let offline = OverlaySnapshot::offline();
        let panel = build_panel(&offline, &state_only);
        assert_eq!(overlay_form(&offline, &panel), OverlayForm::Pill);

        let recording = snapshot_from_reply(&json!({
            "ok": true,
            "state": "recording",
            "tag": null,
            "input_level": 0.2,
            "display": {}
        }));
        let panel = build_panel(&recording, &state_only);
        assert_eq!(overlay_form(&recording, &panel), OverlayForm::Pill);

        // Tags and display items no longer force the idle pill open.
        let idle_tag = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {}
        }));
        let panel = build_panel(&idle_tag, &with_tag);
        assert_eq!(overlay_form(&idle_tag, &panel), OverlayForm::Dot);

        let idle_display = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {"demo.text": {"type": "text", "text": "hi"}}
        }));
        let with_display = parse_overlay_items(&[
            "state".to_string(),
            "demo.text".to_string(),
        ])
        .items;
        let panel = build_panel(&idle_display, &with_display);
        assert_eq!(overlay_form(&idle_display, &panel), OverlayForm::Dot);

        let idle_error = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "error": "no mic"
        }));
        let panel = build_panel(&idle_error, &state_only);
        assert_eq!(overlay_form(&idle_error, &panel), OverlayForm::Pill);

        let idle_draft = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "hello", "preview": ""}
        }));
        let panel = build_panel(&idle_draft, &with_draft);
        assert_eq!(overlay_form(&idle_draft, &panel), OverlayForm::Pill);

        let empty_draft = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": null,
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "", "preview": ""}
        }));
        let panel = build_panel(&empty_draft, &with_draft);
        assert_eq!(overlay_form(&empty_draft, &panel), OverlayForm::Dot);
    }

    #[test]
    fn overlay_idle_pill_suppresses_tag_and_idle_text() {
        let items = parse_overlay_items(&[
            "state".to_string(),
            "tag".to_string(),
            "draft".to_string(),
        ])
        .items;

        let idle_draft = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "draft": {"text": "hello", "preview": ""}
        }));
        let panel = build_panel(&idle_draft, &items);
        assert!(panel.draft.is_some());
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: String::new(),
                style: "idle".to_string(),
            }]
        );
        assert!(panel
            .items
            .iter()
            .all(|item| !matches!(item, InlineItem::Tag { .. })));
        assert_eq!(overlay_form(&idle_draft, &panel), OverlayForm::Pill);

        let idle_error = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {},
            "error": "no mic"
        }));
        let panel = build_panel(&idle_error, &items);
        assert_eq!(
            panel.items,
            vec![InlineItem::State {
                text: "ERR".to_string(),
                style: "idle".to_string(),
            }]
        );
        assert_eq!(overlay_form(&idle_error, &panel), OverlayForm::Pill);

        let idle_tag = snapshot_from_reply(&json!({
            "ok": true,
            "state": "idle",
            "tag": "prose",
            "input_level": 0.0,
            "display": {}
        }));
        let panel = build_panel(&idle_tag, &items);
        assert_eq!(
            panel.items,
            vec![
                InlineItem::State {
                    text: "IDLE".to_string(),
                    style: "idle".to_string(),
                },
                InlineItem::Tag {
                    text: "prose".to_string(),
                },
            ]
        );
    }
