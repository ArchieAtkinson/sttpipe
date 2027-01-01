use serde_json::{json, Map};

use crate::dictation::DraftEntry;
use crate::formatting::Tag;
use crate::stream::OutputOp;

use super::*;

#[test]
fn draft_mode_holds_output_and_writes_on_session_stop() {
    let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update_tentative("Hello", " world");
    assert_eq!(h.rendered(), "");
    let status = h.daemon.status();
    assert_eq!(status["draft"]["text"], json!(""));
    assert_eq!(status["draft"]["preview"], json!("Hello"));
    assert_eq!(status["draft"]["tentative"], json!(" world"));
    // Committed text grows and replaces the tentative tail.
    h.stt.update_tentative("Hello world", " again");
    let status = h.daemon.status();
    assert_eq!(status["draft"]["preview"], json!("Hello world"));
    assert_eq!(status["draft"]["tentative"], json!(" again"));
    h.daemon.session_toggle();
    h.stt.final_text("Hello world.");
    assert_eq!(h.rendered(), "Hello world.\n\n");
    let status = h.daemon.status();
    assert_eq!(status["draft"]["text"], json!(""));
    assert_eq!(status["draft"]["preview"], json!(""));
    assert_eq!(status["draft"]["tentative"], json!(""));
    assert!(h.log_contains("draft final pass: segment 0"));
    assert!(h.log_contains("changed="));
    assert!(h.log_contains("draft written on session stop"));
    assert_eq!(
        h.ops().last(),
        Some(&OutputOp::Append {
            segment: None,
            text: "Hello world.\n\n".to_string(),
        })
    );
}

#[test]
fn draft_edits_words_sentences_chars_undo_and_accept() {
    let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
    h.start();
    let draft = |h: &Harness| h.daemon.status()["draft"]["text"].clone();
    {
        let mut inner = h.daemon.inner.lock().unwrap();
        inner.draft.push(DraftEntry::Text {
            tag: Some(Tag::new("prose")),
            raw: "One two. Three four".to_string(),
            separator: "\n\n".to_string(),
        });
    }
    h.daemon.command("draft.delete_word", Map::new());
    assert_eq!(draft(&h), json!("One two. Three\n\n"));
    h.daemon.command("draft.delete_sentence", Map::new());
    assert_eq!(draft(&h), json!("One two.\n\n"));
    h.daemon.command("draft.undo", Map::new());
    assert_eq!(draft(&h), json!("One two. Three\n\n"));
    h.daemon.command("draft.delete_char", Map::new());
    assert_eq!(draft(&h), json!("One two. Thre\n\n"));
    h.daemon.command("draft.undo", Map::new());
    h.daemon.command(
        "draft.delete_word",
        json!({"count": "2"}).as_object().unwrap().clone(),
    );
    assert_eq!(draft(&h), json!("One\n\n"));
    h.daemon.command("draft.accept", Map::new());
    assert_eq!(draft(&h), json!(""));
    assert_eq!(h.rendered(), "One\n\n");
    assert!(h.log_contains("draft accepted"));
    {
        let mut inner = h.daemon.inner.lock().unwrap();
        inner.draft.push(DraftEntry::Text {
            tag: None,
            raw: "gone".to_string(),
            separator: " ".to_string(),
        });
    }
    h.daemon.command("draft.discard", Map::new());
    assert_eq!(draft(&h), json!(""));
}

#[test]
fn draft_formats_tags_and_reformats_after_edit() {
    let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
    h.daemon.tag("thought");
    h.start();
    h.capture.emit(8000);
    h.stt.update("idea");
    h.daemon.session_toggle();
    h.stt.final_text("idea");
    assert_eq!(h.rendered(), "*idea*\n\n");
    assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
    h.start();
    {
        let mut inner = h.daemon.inner.lock().unwrap();
        inner.draft.push(DraftEntry::Text {
            tag: Some(Tag::new("thought")),
            raw: "edit me".to_string(),
            separator: "\n\n".to_string(),
        });
    }
    h.daemon.command("draft.delete_word", Map::new());
    assert_eq!(h.daemon.status()["draft"]["text"], json!("*edit*\n\n"));
    h.daemon.command("draft.delete_word", Map::new());
    assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
}

#[test]
fn draft_paragraph_segment_all_and_active_edits() {
    let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    {
        let mut inner = h.daemon.inner.lock().unwrap();
        inner.draft.push(DraftEntry::Text {
            tag: Some(Tag::new("prose")),
            raw: "one".to_string(),
            separator: " ".to_string(),
        });
        inner.draft.push(DraftEntry::Text {
            tag: Some(Tag::new("prose")),
            raw: "two".to_string(),
            separator: "\n\n".to_string(),
        });
        inner.draft.push(DraftEntry::Text {
            tag: Some(Tag::new("prose")),
            raw: "three".to_string(),
            separator: " ".to_string(),
        });
        let segment = inner.segment.as_mut().unwrap();
        segment.output.set_raw_for_draft("four five");
    }
    let status = h.daemon.status();
    assert_eq!(status["draft"]["text"], json!("one two\n\nthree "));
    assert_eq!(status["draft"]["preview"], json!("four five"));

    // Delete a word from the active segment.
    h.daemon.command("draft.delete_word", Map::new());
    assert_eq!(h.daemon.status()["draft"]["preview"], json!("four"));

    // Undo restores active text, then delete the whole last paragraph.
    h.daemon.command("draft.undo", Map::new());
    assert_eq!(h.daemon.status()["draft"]["preview"], json!("four five"));
    h.daemon.command("draft.delete_paragraph", Map::new());
    assert_eq!(h.daemon.status()["draft"]["text"], json!("one two\n\n"));
    assert_eq!(h.daemon.status()["draft"]["preview"], json!(""));

    // Delete the final paragraph-ending entry.
    h.daemon.command("draft.delete_paragraph", Map::new());
    assert_eq!(h.daemon.status()["draft"]["text"], json!("one "));

    // Delete the last segment entry, then everything.
    h.daemon.command("draft.delete_segment", Map::new());
    assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
    {
        let mut inner = h.daemon.inner.lock().unwrap();
        inner.draft.push(DraftEntry::Literal {
            text: "[M1] ".to_string(),
        });
        inner
            .segment
            .as_mut()
            .unwrap()
            .output
            .set_raw_for_draft("tail");
    }
    assert_eq!(h.daemon.status()["draft"]["text"], json!("[M1] "));
    assert_eq!(h.daemon.status()["draft"]["preview"], json!("tail"));
    h.daemon.command("draft.delete_all", Map::new());
    assert_eq!(h.daemon.status()["draft"]["text"], json!(""));
    assert_eq!(h.daemon.status()["draft"]["preview"], json!(""));
}

#[test]
fn draft_final_revision_applies_only_to_untouched_segment() {
    let h = make_with(OutputMode::Draft, Vec::new(), |_| {});
    h.start();
    h.capture.emit(8000);
    h.stt.update("hello");
    h.daemon.session_toggle();
    h.stt.final_text("Hello world.");
    assert_eq!(h.rendered(), "Hello world.\n\n");
    assert!(h.log_contains("draft final pass applied"));

    let touched = make_with(OutputMode::Draft, Vec::new(), |_| {});
    touched.start();
    touched.capture.emit(8000);
    touched.stt.update("hello");
    {
        let mut inner = touched.daemon.inner.lock().unwrap();
        inner.segment.as_mut().unwrap().transformer_touched = true;
    }
    touched.daemon.session_toggle();
    touched.stt.final_text("Hello world.");
    assert_eq!(touched.rendered(), "hello\n\n");
    assert!(touched.log_contains("draft final revision kept live text"));
}
