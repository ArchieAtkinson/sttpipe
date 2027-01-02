use serde_json::{json, Map as JsonMap, Value as JsonValue};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use sttpipe_toolkit::formatting::Tag;
use sttpipe_toolkit::plugin::host::LogFn;
use sttpipe_toolkit::plugin::loader::{load_plugin, LoadError};
use sttpipe_toolkit::plugin::transform::LuaTransformer;
use sttpipe_toolkit::stream::{Action, TransformResult, Transformer};
use sttpipe_toolkit::tokens::Token;

fn temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-commands-{}-{}-{}",
        std::process::id(),
        tag,
        n
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn capture_logs() -> (LogFn, Arc<Mutex<Vec<String>>>) {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let captured = logs.clone();
    let log: LogFn = Arc::new(move |line: &str| {
        captured.lock().unwrap().push(line.to_string());
    });
    (log, logs)
}

fn config_for(dir: &Path, commands: JsonValue) -> JsonValue {
    json!({
        "plugin_dir": dir.to_string_lossy(),
        "state_dir": dir.to_string_lossy(),
        "plugins": ["commands"],
        "commands": commands,
    })
}

fn transformer(dir: &Path, commands: JsonValue) -> LuaTransformer {
    let (log, _) = capture_logs();
    let plugin = load_plugin(&config_for(dir, commands), "commands", log).unwrap();
    assert!(
        plugin.roles.transformer,
        "commands plugin must be a transformer"
    );
    assert!(!plugin.roles.consumer);
    LuaTransformer::from_plugin(&plugin).unwrap()
}

fn tok(text: &str, segment: u64) -> Token {
    Token {
        text: text.to_string(),
        segment,
        tag: Some(Tag::new("prose")),
        t0_sample: Some(10),
        t1_sample: Some(20),
    }
}

fn feed(transformer: &mut LuaTransformer, text: &str, segment: u64) -> TransformResult {
    transformer.feed(tok(text, segment)).unwrap()
}

fn texts(result: &TransformResult) -> Vec<String> {
    result
        .tokens
        .iter()
        .map(|token| token.text.clone())
        .collect()
}

fn empty_args() -> JsonMap<String, JsonValue> {
    JsonMap::new()
}

#[test]
fn guard_then_marker_emits_command_action_and_drops_tokens() {
    for phrase in ["mark", "marker"] {
        let dir = temp_dir(phrase);
        let mut parser = transformer(&dir, json!({}));

        let held = feed(&mut parser, "Vex ", 0);
        assert!(held.tokens.is_empty());
        assert!(held.actions.is_empty());

        let done = feed(&mut parser, &format!("{phrase}."), 0);
        assert!(done.tokens.is_empty(), "phrase {phrase}");
        assert_eq!(
            done.actions,
            vec![Action::Command {
                name: "marker".to_string(),
                args: empty_args(),
            }],
            "phrase {phrase}"
        );
    }
}

#[test]
fn guard_then_paragraph_invokes_end_paragraph_command() {
    for phrase in ["blank", "paragraph", "para"] {
        let dir = temp_dir(phrase);
        let mut parser = transformer(&dir, json!({}));
        assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());

        let done = feed(&mut parser, &format!("{phrase}!"), 0);
        assert!(done.tokens.is_empty(), "phrase {phrase}");
        assert_eq!(
            done.actions,
            vec![Action::Command {
                name: "end-paragraph".to_string(),
                args: empty_args(),
            }],
            "phrase {phrase}"
        );
    }
}

#[test]
fn guard_then_tag_word_triggers_tag() {
    let cases = [
        ("norm", "prose"),
        ("text", "prose"),
        ("prose", "prose"),
        ("pros", "prose"),
        ("note", "comment"),
        ("comment", "comment"),
        ("thought", "thought"),
        ("think", "thought"),
    ];
    for (spoken, tag) in cases {
        let dir = temp_dir(spoken);
        let mut parser = transformer(&dir, json!({}));
        assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());

        let done = feed(&mut parser, &format!("{spoken}."), 0);
        assert!(done.tokens.is_empty(), "tag {tag} via {spoken}");
        let mut args = empty_args();
        args.insert("name".to_string(), json!(tag));
        assert_eq!(
            done.actions,
            vec![Action::Trigger {
                command: "tag".to_string(),
                args,
            }],
            "tag {tag} via {spoken}"
        );
    }
}

#[test]
fn ordinary_text_passes_through_immediately() {
    let dir = temp_dir("ordinary");
    let mut parser = transformer(&dir, json!({}));

    let first = feed(&mut parser, "Hello ", 3);
    assert!(first.actions.is_empty());
    assert_eq!(first.tokens, vec![tok("Hello ", 3)]);

    let held = feed(&mut parser, "vex ", 3);
    assert!(held.tokens.is_empty());

    let released = feed(&mut parser, "there.", 3);
    assert!(released.actions.is_empty());
    assert_eq!(released.tokens, vec![tok("vex ", 3), tok("there.", 3)]);
}

#[test]
fn false_positive_sentences_pass_through_unchanged() {
    let dir = temp_dir("false-positives");
    let mut parser = transformer(&dir, json!({}));
    let sentences = [
        "I went over the bridge.",
        "Put a new paragraph over there.",
        "That starts a new paragraph.",
        "I said vex there.",
        "I said zulu mark there.",
        "marker",
    ];
    for sentence in sentences {
        let mut emitted = String::new();
        let mut actions = Vec::new();
        for piece in sentence.split_inclusive(' ') {
            let result = feed(&mut parser, piece, 0);
            for token in result.tokens {
                emitted.push_str(&token.text);
            }
            actions.extend(result.actions);
        }
        let flushed = parser.flush().unwrap();
        for token in flushed.tokens {
            emitted.push_str(&token.text);
        }
        actions.extend(flushed.actions);
        assert_eq!(emitted, sentence, "sentence changed: {sentence}");
        assert!(actions.is_empty(), "unexpected actions for: {sentence}");
    }
}

#[test]
fn case_and_punctuation_variants_match() {
    let dir = temp_dir("variants");
    let mut parser = transformer(&dir, json!({}));
    assert!(feed(&mut parser, "VEX,", 0).tokens.is_empty());

    let done = feed(&mut parser, "\"Mark!\"", 0);
    assert!(done.tokens.is_empty());
    assert_eq!(
        done.actions,
        vec![Action::Command {
            name: "marker".to_string(),
            args: empty_args(),
        }]
    );
}

#[test]
fn punctuation_only_tokens_after_a_command_are_dropped() {
    let dir = temp_dir("trailing-punctuation");
    let mut parser = transformer(&dir, json!({}));
    assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());
    let done = feed(&mut parser, "mark", 0);
    assert_eq!(done.actions.len(), 1);

    let period = feed(&mut parser, ".", 0);
    assert!(period.tokens.is_empty());
    assert!(period.actions.is_empty());

    let next = feed(&mut parser, "Hello ", 1);
    assert_eq!(texts(&next), vec!["Hello "]);
}

#[test]
fn tokens_after_command_are_held_until_the_next_segment() {
    let dir = temp_dir("hold-after-command");
    let mut parser = transformer(&dir, json!({}));

    assert!(feed(&mut parser, "Hello ", 0).tokens.len() == 1);
    assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());
    assert_eq!(feed(&mut parser, "mark.", 0).actions.len(), 1);
    assert!(feed(&mut parser, "next ", 0).tokens.is_empty());
    assert!(feed(&mut parser, "sentence.", 0).tokens.is_empty());

    // A segment flush must not release post-command words before the marker.
    let old_flush = parser.flush().unwrap();
    assert!(old_flush.tokens.is_empty());
    assert!(old_flush.actions.is_empty());

    let mut new_tag_token = tok("More ", 1);
    new_tag_token.tag = Some(Tag::new("thought"));
    let released = parser.feed(new_tag_token).unwrap();
    assert!(released.actions.is_empty());
    assert_eq!(texts(&released), vec!["next ", "sentence.", "More "]);
    assert!(released.tokens.iter().all(|token| token.segment == 1));
    assert!(released
        .tokens
        .iter()
        .all(|token| token.tag == Some(Tag::new("thought"))));
    assert_eq!(released.tokens[0].t0_sample, Some(10));
    assert_eq!(released.tokens[2].text, "More ");
}

#[test]
fn held_post_command_tokens_release_on_the_next_segment_flush() {
    let dir = temp_dir("hold-release-flush");
    let mut parser = transformer(&dir, json!({}));

    assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());
    assert_eq!(feed(&mut parser, "blank.", 0).actions.len(), 1);
    assert!(feed(&mut parser, "after ", 0).tokens.is_empty());
    assert!(feed(&mut parser, "text.", 0).tokens.is_empty());

    let old_flush = parser.flush().unwrap();
    assert!(old_flush.tokens.is_empty());
    assert!(old_flush.actions.is_empty());

    let new_flush = parser.flush().unwrap();
    assert_eq!(texts(&new_flush), vec!["after ", "text."]);
    assert!(new_flush.actions.is_empty());
    assert!(parser.flush().unwrap().tokens.is_empty());
}

#[test]
fn same_tag_command_does_not_hold_following_text() {
    let dir = temp_dir("same-tag");
    let mut parser = transformer(&dir, json!({}));
    let thought = |text: &str| {
        let mut token = tok(text, 0);
        token.tag = Some(Tag::new("thought"));
        token
    };

    assert!(parser.feed(thought("vex ")).unwrap().tokens.is_empty());
    let command = parser.feed(thought("thought.")).unwrap();
    assert_eq!(command.actions.len(), 1);
    let next = parser.feed(thought("next ")).unwrap();
    assert_eq!(texts(&next), vec!["next "]);
}

#[test]
fn guard_then_block_word_emits_block_command() {
    let cases = [
        ("bullet", "bullet"),
        ("bullets", "bullet"),
        ("numbered", "numbered"),
        ("quote", "quote"),
        ("quotation", "quote"),
        ("heading", "heading"),
        ("header", "heading"),
    ];
    for (spoken, name) in cases {
        let dir = temp_dir(spoken);
        let mut parser = transformer(&dir, json!({}));
        assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());
        let done = feed(&mut parser, &format!("{spoken}."), 0);
        assert!(done.tokens.is_empty(), "phrase {spoken}");
        assert_eq!(
            done.actions,
            vec![Action::Command {
                name: name.to_string(),
                args: empty_args(),
            }],
            "phrase {spoken}"
        );
    }
}

#[test]
fn block_command_holds_following_text_even_on_same_tag() {
    let dir = temp_dir("block-same-tag");
    let mut parser = transformer(&dir, json!({}));
    let bullet = |text: &str| {
        let mut token = tok(text, 0);
        token.tag = Some(Tag::new("bullet"));
        token
    };

    assert!(parser.feed(bullet("vex ")).unwrap().tokens.is_empty());
    let command = parser.feed(bullet("bullet.")).unwrap();
    assert_eq!(
        command.actions,
        vec![Action::Command {
            name: "bullet".to_string(),
            args: empty_args(),
        }]
    );
    // Unlike a same-tag switch, following words are held for the next segment.
    assert!(parser.feed(bullet("next ")).unwrap().tokens.is_empty());

    let mut next_tag = tok("More ", 1);
    next_tag.tag = Some(Tag::new("bullet"));
    let released = parser.feed(next_tag).unwrap();
    assert_eq!(texts(&released), vec!["next ", "More "]);
}

#[test]
fn punctuation_only_tokens_inside_a_match_are_dropped_with_the_command() {
    let dir = temp_dir("inside-punctuation");
    let mut parser = transformer(&dir, json!({}));
    assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());
    assert!(feed(&mut parser, ",", 0).tokens.is_empty());
    let done = feed(&mut parser, "mark.", 0);
    assert!(done.tokens.is_empty());
    assert_eq!(done.actions.len(), 1);
    assert!(feed(&mut parser, ".", 0).tokens.is_empty());
}

#[test]
fn flush_releases_held_tokens_without_triggering() {
    let dir = temp_dir("flush");
    let mut parser = transformer(&dir, json!({}));
    assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());

    let flushed = parser.flush().unwrap();
    assert_eq!(texts(&flushed), vec!["vex "]);
    assert!(flushed.actions.is_empty());

    let again = parser.flush().unwrap();
    assert!(again.tokens.is_empty());
    assert!(again.actions.is_empty());
}

#[test]
fn segment_change_does_not_pair_guard_with_next_segment() {
    let dir = temp_dir("segment");
    let mut parser = transformer(&dir, json!({}));
    assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());

    let result = feed(&mut parser, "mark.", 1);
    assert!(result.actions.is_empty());
    assert_eq!(texts(&result), vec!["vex ", "mark."]);
}

#[test]
fn multiple_commands_in_one_session() {
    let dir = temp_dir("multiple");
    let mut parser = transformer(&dir, json!({}));

    assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());
    assert_eq!(feed(&mut parser, "mark.", 0).actions.len(), 1);
    assert!(feed(&mut parser, "vex ", 1).tokens.is_empty());
    let paragraph = feed(&mut parser, "blank.", 1);
    assert_eq!(
        paragraph.actions,
        vec![Action::Command {
            name: "end-paragraph".to_string(),
            args: empty_args(),
        }]
    );
    assert!(feed(&mut parser, "vex ", 2).tokens.is_empty());
    let thought = feed(&mut parser, "think.", 2);
    let mut args = empty_args();
    args.insert("name".to_string(), json!("thought"));
    assert_eq!(
        thought.actions,
        vec![Action::Trigger {
            command: "tag".to_string(),
            args,
        }]
    );
}

#[test]
fn configured_guard_and_multi_word_phrases_override_defaults() {
    let dir = temp_dir("configured");
    let mut parser = transformer(
        &dir,
        json!({
            "guard": "tango",
            "phrases": {
                "marker": ["mark"],
                "paragraph": ["new paragraph"],
            },
        }),
    );

    let vex = feed(&mut parser, "vex ", 0);
    assert!(vex.actions.is_empty());
    assert_eq!(texts(&vex), vec!["vex "]);
    let released = feed(&mut parser, "mark.", 0);
    assert!(released.actions.is_empty());
    assert_eq!(texts(&released), vec!["mark."]);

    assert!(feed(&mut parser, "tango ", 0).tokens.is_empty());
    let marked = feed(&mut parser, "mark.", 0);
    assert_eq!(
        marked.actions,
        vec![Action::Command {
            name: "marker".to_string(),
            args: empty_args(),
        }]
    );

    assert!(feed(&mut parser, "tango ", 1).tokens.is_empty());
    assert!(feed(&mut parser, "new ", 1).tokens.is_empty());
    let paragraph = feed(&mut parser, "paragraph.", 1);
    assert_eq!(
        paragraph.actions,
        vec![Action::Command {
            name: "end-paragraph".to_string(),
            args: empty_args(),
        }]
    );

    // Unspecified commands keep their short defaults.
    assert!(feed(&mut parser, "tango ", 2).tokens.is_empty());
    let thought = feed(&mut parser, "note.", 2);
    let mut args = empty_args();
    args.insert("name".to_string(), json!("comment"));
    assert_eq!(
        thought.actions,
        vec![Action::Trigger {
            command: "tag".to_string(),
            args,
        }]
    );

    assert!(feed(&mut parser, "tango ", 3).tokens.is_empty());
    let thought = feed(&mut parser, "thought.", 3);
    let mut args = empty_args();
    args.insert("name".to_string(), json!("thought"));
    assert_eq!(
        thought.actions,
        vec![Action::Trigger {
            command: "tag".to_string(),
            args,
        }]
    );
}

fn load_error(dir: &Path, commands: JsonValue) -> String {
    let (log, _) = capture_logs();
    match load_plugin(&config_for(dir, commands), "commands", log) {
        Ok(_) => panic!("expected config validation to fail"),
        Err(LoadError::Validate(message)) | Err(LoadError::Plugin(message)) => message,
    }
}

#[test]
fn validate_rejects_bad_commands_config() {
    let dir = temp_dir("validate");
    let cases = [
        (json!({"gurd": "zulu"}), "unknown commands key"),
        (json!({"guard": ""}), "commands.guard"),
        (json!({"guard": "hey zulu"}), "commands.guard"),
        (json!({"guard": 7}), "commands.guard"),
        (json!({"phrases": ["marker"]}), "commands.phrases"),
        (
            json!({"phrases": {"dance": ["twirl"]}}),
            "unknown command phrase",
        ),
        (
            json!({"phrases": {"marker": "mark"}}),
            "commands.phrases.marker",
        ),
        (
            json!({"phrases": {"marker": []}}),
            "commands.phrases.marker",
        ),
        (
            json!({"phrases": {"marker": [""]}}),
            "commands.phrases.marker",
        ),
        (
            json!({"phrases": {"marker": ["mark", "mark two"]}}),
            "prefix",
        ),
    ];
    for (index, (config, needle)) in cases.into_iter().enumerate() {
        let message = load_error(&dir, config);
        assert!(
            message.contains(needle),
            "case {index} expected {needle:?} in {message:?}"
        );
    }
}

#[test]
fn draft_phrase_sets_emit_draft_commands_with_counts() {
    let cases: &[(&[&str], &str, Option<&str>)] = &[
        (&["scratch", "that"], "draft.delete_word", None),
        (&["delete", "last", "word"], "draft.delete_word", None),
        (
            &["delete", "last", "two", "words"],
            "draft.delete_word",
            Some("2"),
        ),
        (
            &["delete", "three", "words"],
            "draft.delete_word",
            Some("3"),
        ),
        (
            &["delete", "last", "sentence"],
            "draft.delete_sentence",
            None,
        ),
        (
            &["delete", "last", "two", "sentences"],
            "draft.delete_sentence",
            Some("2"),
        ),
        (
            &["delete", "last", "three", "sentences"],
            "draft.delete_sentence",
            Some("3"),
        ),
        (&["delete", "character"], "draft.delete_char", None),
        (
            &["delete", "last", "paragraph"],
            "draft.delete_paragraph",
            None,
        ),
        (&["delete", "last", "segment"], "draft.delete_segment", None),
        (&["delete", "everything"], "draft.delete_all", None),
        (&["clear", "draft"], "draft.delete_all", None),
        (&["undo", "draft"], "draft.undo", None),
        (&["send", "draft"], "draft.accept", None),
        (&["drop", "draft"], "draft.discard", None),
    ];
    for (words, expected_name, count) in cases {
        let dir = temp_dir(expected_name);
        let mut parser = transformer(&dir, json!({}));
        assert!(feed(&mut parser, "vex ", 0).tokens.is_empty());
        let mut done = None;
        for word in *words {
            done = Some(feed(&mut parser, &format!("{word} "), 0));
        }
        let done = done.unwrap();
        assert!(done.tokens.is_empty(), "phrase {words:?}");
        let mut expected_args = empty_args();
        if let Some(count) = count {
            expected_args.insert("count".to_string(), json!(count));
        }
        assert_eq!(
            done.actions,
            vec![Action::Command {
                name: expected_name.to_string(),
                args: expected_args,
            }],
            "phrase {words:?}"
        );
    }
}
