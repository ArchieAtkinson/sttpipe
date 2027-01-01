    use super::*;
    use crate::loader::{load_plugin, load_plugins, LoadedPlugin};
    use serde_json::json;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;
    use sttpipe_dictation::formatting::Tag;
    use sttpipe_dictation::pipeline::TextPipeline;
    use sttpipe_dictation::stream::{Action, Transformer};
    use sttpipe_dictation::tokens::Token;
    use serde_json::{Map as JsonMap, Value as JsonValue};

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-transform-{}-{}-{}",
            std::process::id(),
            tag,
            n
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn config_for(dir: &Path) -> JsonValue {
        json!({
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

    fn plugin_from_source(dir: &Path, name: &str, body: &str, log: LogFn) -> LoadedPlugin {
        std::fs::write(dir.join(format!("{name}.lua")), body).unwrap();
        load_plugin(&config_for(dir), name, log).unwrap()
    }

    fn tok(text: &str) -> Token {
        Token {
            text: text.to_string(),
            segment: 0,
            tag: Some(Tag::prose()),
            t0_sample: Some(10),
            t1_sample: Some(20),
        }
    }

    #[test]
    fn transformer_feed_rewrites_tokens() {
        let dir = temp_dir("feed");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "upper",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = {
                    {
                      text = string.upper(token.text),
                      segment = token.segment,
                      tag = token.tag,
                      t0_sample = token.t0_sample,
                      t1_sample = token.t1_sample,
                    },
                  },
                }
              end,
              flush = function() return {} end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("hi")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "HI");
        assert_eq!(result.tokens[0].segment, 0);
        assert_eq!(result.tokens[0].tag, Some(Tag::prose()));
        assert_eq!(result.tokens[0].t0_sample, Some(10));
        assert_eq!(result.tokens[0].t1_sample, Some(20));
    }

    #[test]
    fn transformer_flush_releases_held_token() {
        let dir = temp_dir("flush");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "hold",
            r#"
            local held = nil
            return {
              feed = function(token)
                if held == nil then
                  held = token
                  return {}
                end
                local out = { held, token }
                held = nil
                return { tokens = out }
              end,
              flush = function()
                if held == nil then return {} end
                local out = { held }
                held = nil
                return { tokens = out }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let first = transformer.feed(tok("a")).unwrap();
        assert!(first.tokens.is_empty());
        let flushed = transformer.flush().unwrap();
        assert_eq!(flushed.tokens.len(), 1);
        assert_eq!(flushed.tokens[0].text, "a");
        let second = transformer.feed(tok("b")).unwrap();
        assert!(second.tokens.is_empty());
        let flushed = transformer.flush().unwrap();
        assert_eq!(flushed.tokens[0].text, "b");
    }

    #[test]
    fn invalid_action_disables_plugin_and_passes_current_token() {
        let dir = temp_dir("actions");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "actions",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = {
                    { op = "append", text = "x" },
                    { op = "remove", count = 2 },
                    { op = "replace", count = 1, text = "y" },
                    { op = "trigger", command = "marker", args = {} },
                    { op = "command", name = "jumplist", args = {} },
                    "not a table",
                    { op = "append" },
                    { op = "remove", count = -1 },
                    { op = "replace", count = "nope", text = "y" },
                    { op = "trigger", command = "marker", args = "nope" },
                    { op = "command", name = 7, args = {} },
                    { op = "bogus" },
                  },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        let logs = logs.lock().unwrap();
        assert!(logs
            .iter()
            .any(|line| line.contains("text plugin actions disabled: invalid plugin action:")));
    }

    #[test]
    fn non_table_actions_field_disables_plugin() {
        let dir = temp_dir("bad-actions-field");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "bad_actions",
            r#"
            return {
              feed = function(token)
                return { tokens = { token }, actions = "not a table" }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        let logs = logs.lock().unwrap();
        assert!(
            logs.iter()
                .any(|line| line.contains("invalid plugin action:") && line.contains("table")),
            "logs: {logs:?}"
        );
    }

    #[test]
    fn feed_error_releases_held_tokens_before_disabling() {
        let dir = temp_dir("held-on-error");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "held",
            r#"
            local held = nil
            return {
              feed = function(token)
                if held == nil then
                  held = token
                  return {}
                end
                error("boom")
              end,
              flush = function()
                if held == nil then return {} end
                local out = held
                held = nil
                return { tokens = { out } }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let first = transformer.feed(tok("held")).unwrap();
        assert!(first.tokens.is_empty());
        let failed = transformer.feed(tok("boom")).unwrap();
        assert!(transformer.is_disabled());
        let texts: Vec<&str> = failed.tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["held", "boom"]);
    }

    #[test]
    fn callback_error_disables_plugin_only() {
        let dir = temp_dir("disabled");
        let (log, logs) = capture_logs();
        let bad = plugin_from_source(
            &dir,
            "bad",
            r#"
            return {
              feed = function(token) error("boom") end,
              flush = function() error("boom flush") end,
            }
            "#,
            log.clone(),
        );
        let upper = plugin_from_source(
            &dir,
            "upper",
            r#"
            return {
              feed = function(token)
                return { tokens = { {
                  text = string.upper(token.text),
                  segment = token.segment,
                  tag = token.tag,
                  t0_sample = token.t0_sample,
                  t1_sample = token.t1_sample,
                } } }
              end,
            }
            "#,
            log.clone(),
        );
        let bad_t = LuaTransformer::from_plugin(&bad).unwrap();
        let upper_t = LuaTransformer::from_plugin(&upper).unwrap();
        let mut pipeline = TextPipeline::new(
            vec![Box::new(bad_t), Box::new(upper_t)],
            log.clone(),
        );
        let (tokens, _) = pipeline.feed(tok("a"));
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].text, "A");
        {
            let logs = logs.lock().unwrap();
            assert!(logs
                .iter()
                .any(|line| line.starts_with("text plugin bad disabled:") && line.contains("boom")));
            assert!(!logs
                .iter()
                .any(|line| line.contains("text plugin upper disabled")));
        }
        // The failed plugin is bypassed on subsequent calls as well.
        let (tokens, _) = pipeline.feed(tok("b"));
        assert_eq!(tokens.len(), 1);
        assert_eq!(tokens[0].text, "B");
        let disabled_logs = logs
            .lock()
            .unwrap()
            .iter()
            .filter(|line| line.starts_with("text plugin bad disabled:"))
            .count();
        assert_eq!(disabled_logs, 1);
    }

    #[test]
    fn instruction_budget_stops_infinite_loop() {
        let dir = temp_dir("budget");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "looper",
            r#"
            return {
              feed = function(token)
                local x = 0
                while true do x = x + 1 end
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let started = std::time::Instant::now();
        let result = transformer.feed(tok("a")).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(transformer.is_disabled());
        let logs = logs.lock().unwrap();
        assert!(logs
            .iter()
            .any(|line| line.contains("text plugin looper disabled:") && line.contains("budget")), "logs: {logs:?}");
    }

    #[test]
    fn host_run_and_instruction_budget_are_available_to_plugins() {
        // Guard that the host functions are reachable through the module in a
        // loaded plugin (and that load/validate also use the budget path).
        let dir = temp_dir("host-in-plugin");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "runner",
            r#"
            local vb = require("sttpipe")
            return {
              feed = function(token)
                local r = vb.run({"/bin/sh", "-c", "printf yes"})
                token.text = r.stdout
                return { tokens = { token } }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens[0].text, "yes");
    }

    #[test]
    fn transformer_drains_role_messages_before_feed() {
        let dir = temp_dir("message");
        let (log, _) = capture_logs();
        std::fs::write(
            dir.join("receiver.lua"),
            r#"
            local suffix = ""
            return {
              on_message = function(from, message)
                suffix = tostring(from) .. ":" .. tostring(message.suffix)
              end,
              feed = function(token)
                token.text = token.text .. suffix
                return { tokens = { token } }
              end,
              flush = function() return {} end,
            }
            "#,
        )
        .unwrap();
        let config = json!({
            "plugin_dir": dir.to_string_lossy(),
            "state_dir": dir.to_string_lossy(),
            "plugins": ["receiver"],
        });
        let loaded = load_plugins(&config, log).unwrap();
        let plugin = loaded
            .iter()
            .find(|plugin| plugin.roles.transformer)
            .expect("transformer VM");
        let mut transformer = LuaTransformer::from_plugin(plugin).unwrap();
        let bus = plugin
            .host
            .shared()
            .message_bus()
            .expect("loader installs a message bus");
        assert!(bus
            .send("consumer", "transformer", json!({"suffix": "!"}))
            .unwrap());
        let result = transformer.feed(tok("hi")).unwrap();
        assert_eq!(result.tokens[0].text, "hiconsumer:!");
    }

    #[test]
    fn transformer_parses_generic_event_action() {
        let dir = temp_dir("event-action");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "eventer",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = {
                    { op = "event", name = "custom", data = { n = 3 } },
                    { op = "event", name = "bare" },
                    { op = "command", name = "end-paragraph" },
                  },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.actions.len(), 3);
        assert_eq!(
            result.actions[0],
            Action::Event {
                name: "custom".to_string(),
                data: serde_json::json!({"n": 3}).as_object().unwrap().clone(),
                at_sample: None,
            }
        );
        assert_eq!(
            result.actions[1],
            Action::Event {
                name: "bare".to_string(),
                data: JsonMap::new(),
                at_sample: None,
            }
        );
        assert_eq!(
            result.actions[2],
            Action::Command {
                name: "end-paragraph".to_string(),
                args: JsonMap::new(),
            }
        );
    }


    #[test]
    fn legacy_silence_action_is_rejected() {
        let dir = temp_dir("legacy-silence");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "silence_legacy",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = { { op = "silence", duration_ms = 10 } },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("unknown action op: silence")));
    }

    #[test]
    fn transformer_publishes_display_items_and_disable_clears_them() {
        let dir = temp_dir("display-clear");
        let (log, _) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "displayer",
            r#"
            local vb = require("sttpipe")
            return {
              feed = function(token)
                vb.display("tone", { type = "badge", text = "active" })
                if token.text == "boom" then
                  error("boom")
                end
                return { tokens = { token } }
              end,
            }
            "#,
            log,
        );
        let store = Arc::new(DisplayStore::new());
        plugin.host.set_display_store(Arc::clone(&store));
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        transformer.feed(tok("ok")).unwrap();
        assert_eq!(
            serde_json::Value::Object(store.payload()),
            serde_json::json!({"displayer.tone": {"type": "badge", "text": "active"}})
        );
        let result = transformer.feed(tok("boom")).unwrap();
        assert_eq!(result.tokens[0].text, "boom");
        assert!(transformer.is_disabled());
        assert!(store.is_empty());
    }

    #[test]
    fn whitespace_event_name_is_rejected() {
        let dir = temp_dir("whitespace-event");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "whitespace_event",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = { { op = "event", name = " \t " } },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("action field 'name' must not be empty")));
    }

    #[test]
    fn empty_event_name_is_rejected() {
        let dir = temp_dir("empty-event");
        let (log, logs) = capture_logs();
        let plugin = plugin_from_source(
            &dir,
            "empty_event",
            r#"
            return {
              feed = function(token)
                return {
                  tokens = { token },
                  actions = { { op = "event", name = "" } },
                }
              end,
            }
            "#,
            log,
        );
        let mut transformer = LuaTransformer::from_plugin(&plugin).unwrap();
        let result = transformer.feed(tok("a")).unwrap();
        assert_eq!(result.tokens.len(), 1);
        assert_eq!(result.tokens[0].text, "a");
        assert!(result.actions.is_empty());
        assert!(transformer.is_disabled());
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("action field 'name' must not be empty")));
    }

