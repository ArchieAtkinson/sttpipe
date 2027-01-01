use serde_json::{Map, Value};

use crate::stream::OutputOp;

use super::*;

impl Daemon {
    pub(crate) fn draft_command(&self, name: &str, args: &Map<String, Value>) -> Value {
        let mut inner = self.lock();
        if inner.closed {
            return inner.reply(false, Some("daemon is closed"), Map::new());
        }
        match inner.apply_draft_command(name, args) {
            Ok(()) => inner.reply(true, None, Map::new()),
            Err(error) => inner.reply(false, Some(&error), Map::new()),
        }
    }
}

impl Inner {
    pub(crate) fn apply_draft_command(
        &mut self,
        name: &str,
        args: &Map<String, Value>,
    ) -> Result<(), String> {
        let count = match args.get("count") {
            None | Some(Value::Null) => 1usize,
            Some(Value::String(text)) => text.parse::<usize>().unwrap_or(0),
            Some(Value::Number(number)) => number.as_u64().map(|n| n as usize).unwrap_or(0),
            Some(_) => 0,
        };
        if count == 0 {
            return Err("count must be a positive integer".to_string());
        }
        match name {
            "draft.accept" => {
                if self.draft_write_out() {
                    (self.log)("draft accepted");
                }
            }
            "draft.discard" => {
                self.draft_clear_all();
                self.draft_undo.clear();
            }
            "draft.undo" => {
                if let Some(previous) = self.draft_undo.pop() {
                    self.restore_draft_snapshot(previous);
                }
            }
            "draft.delete_word"
            | "draft.delete_sentence"
            | "draft.delete_char"
            | "draft.delete_paragraph"
            | "draft.delete_segment"
            | "draft.delete_all" => {
                let before = self.draft_snapshot();
                let changed = match name {
                    "draft.delete_word" => self.draft_delete_words(count),
                    "draft.delete_sentence" => self.draft_delete_sentences(count),
                    "draft.delete_char" => self.draft_delete_chars(count),
                    "draft.delete_paragraph" => self.draft_delete_paragraphs(count),
                    "draft.delete_segment" => self.draft_delete_segments(count),
                    _ => {
                        self.draft_clear_all();
                        self.draft_snapshot() != before
                    }
                };
                if changed {
                    if self.config.output_mode.is_draft() {
                        if let Some(segment) = self.segment.as_mut() {
                            segment.transformer_touched = true;
                        }
                    }
                    self.draft_undo.push(before);
                    if self.draft_undo.len() > 64 {
                        self.draft_undo.remove(0);
                    }
                }
            }
            other => return Err(format!("unknown draft command: {other}")),
        }
        Ok(())
    }

    fn draft_active_raw(&self) -> Option<String> {
        if !self.config.output_mode.is_draft() || self.state != RECORDING {
            return None;
        }
        self.segment
            .as_ref()
            .map(|segment| segment.output.raw().to_string())
    }

    fn set_draft_active_raw(&mut self, raw: &str) {
        if !self.config.output_mode.is_draft() || self.state != RECORDING {
            return;
        }
        if let Some(segment) = self.segment.as_mut() {
            segment.output.set_raw_for_draft(raw);
        }
    }

    fn draft_snapshot(&self) -> DraftSnapshot {
        DraftSnapshot {
            entries: self.draft.clone(),
            active_raw: self.draft_active_raw().unwrap_or_default(),
        }
    }

    fn restore_draft_snapshot(&mut self, snapshot: DraftSnapshot) {
        self.draft = snapshot.entries;
        self.set_draft_active_raw(&snapshot.active_raw);
    }

    fn draft_format(&self, tag: &Option<Tag>, raw: &str, final_: bool) -> String {
        let tag_name = tag.as_ref().map(|t| t.as_str()).unwrap_or("");
        self.formatter
            .format(tag_name, raw, final_)
            .unwrap_or_else(|| raw.trim().to_string())
    }

    pub(crate) fn draft_text(&self) -> String {
        let mut out = String::new();
        for entry in &self.draft {
            match entry {
                DraftEntry::Text {
                    tag,
                    raw,
                    separator,
                } => {
                    let formatted = self.draft_format(tag, raw, true);
                    if !formatted.is_empty() {
                        out.push_str(&formatted);
                        out.push_str(separator);
                    }
                }
                DraftEntry::Literal { text } => out.push_str(text),
            }
        }
        out
    }

    pub(crate) fn draft_write_out(&mut self) -> bool {
        let mut text = self.draft_text();
        if let Some(raw) = self.draft_active_raw() {
            if !raw.trim().is_empty() {
                let tag = self
                    .segment
                    .as_ref()
                    .and_then(|segment| segment.tag.clone());
                let formatted = self.draft_format(&tag, &raw, true);
                if !formatted.is_empty() {
                    if !text.is_empty() && !text.ends_with(|c: char| c.is_whitespace()) {
                        text.push(' ');
                    }
                    text.push_str(&formatted);
                }
            }
        }
        self.set_draft_active_raw("");
        self.draft.clear();
        self.draft_undo.clear();
        if text.is_empty() {
            return false;
        }
        self.sink.output(OutputOp::Append {
            segment: None,
            text,
        });
        true
    }

    pub(crate) fn draft_preview_parts(&self) -> (String, String) {
        if self.state != RECORDING {
            return (String::new(), String::new());
        }
        let Some(segment) = self.segment.as_ref() else {
            return (String::new(), String::new());
        };
        let processed = segment.output.raw().to_string();
        if processed.trim().is_empty() && self.tentative.trim().is_empty() {
            return (String::new(), String::new());
        }
        let committed = self.draft_format(&segment.tag, &processed, false);
        if self.tentative.is_empty() {
            return (committed, String::new());
        }
        let mut combined_raw = processed;
        combined_raw.push_str(&self.tentative);
        let combined = self.draft_format(&segment.tag, &combined_raw, false);
        let suffix = combined
            .strip_prefix(&committed)
            .map(|rest| rest.to_string())
            .unwrap_or_else(|| self.tentative.clone());
        (committed, suffix)
    }

    pub(crate) fn draft_apply_final_revision(&mut self) {
        if self.session_draft_finalized > 0 {
            (self.log)("draft final revision skipped: earlier segments finalized");
            return;
        }
        let Some(final_text) = self.final_text.clone() else {
            return;
        };
        let touched = self
            .segment
            .as_ref()
            .map(|segment| segment.transformer_touched)
            .unwrap_or(false);
        if touched {
            (self.log)("draft final revision kept live text: transformer touched segment");
            return;
        }
        let streamed = self
            .segment
            .as_ref()
            .map(|segment| segment.output.raw().to_string())
            .unwrap_or_default();
        if let Some(segment) = self.segment.as_mut() {
            segment.output.set_raw_for_draft(final_text.trim());
        }
        (self.log)(&format!(
            "draft final pass applied: streamed={streamed:?} final={:?} changed={}",
            final_text.trim(),
            streamed.trim() != final_text.trim()
        ));
    }

    fn strip_last_sentence(raw: &str) -> String {
        let trimmed = raw.trim_end();
        if trimmed.is_empty() {
            return String::new();
        }
        let ends_with_term = matches!(trimmed.as_bytes().last(), Some(b'.' | b'!' | b'?'));
        let search_end = if ends_with_term {
            trimmed.len().saturating_sub(1)
        } else {
            trimmed.len()
        };
        match trimmed[..search_end]
            .char_indices()
            .rev()
            .find(|(_, ch)| matches!(ch, '.' | '!' | '?'))
        {
            Some((index, _)) => trimmed[..=index].to_string(),
            None => String::new(),
        }
    }

    fn draft_delete_chars(&mut self, mut count: usize) -> bool {
        let before = self.draft_snapshot();
        while count > 0 {
            if self.config.output_mode.is_draft() && self.state == RECORDING {
                if let Some(segment) = self.segment.as_mut() {
                    let mut raw = segment.output.raw().to_string();
                    if !raw.is_empty() {
                        raw.pop();
                        segment.output.set_raw_for_draft(&raw);
                        count -= 1;
                        continue;
                    }
                }
            }
            let Some(pos) = self.draft.iter().rposition(|entry| {
                matches!(entry, DraftEntry::Text { .. } | DraftEntry::Literal { .. })
            }) else {
                break;
            };
            let remove = match &mut self.draft[pos] {
                DraftEntry::Text { raw, .. } => {
                    raw.pop();
                    raw.is_empty()
                }
                DraftEntry::Literal { text } => {
                    text.pop();
                    text.is_empty()
                }
            };
            if remove {
                self.draft.remove(pos);
            }
            count -= 1;
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_words(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            loop {
                if self.config.output_mode.is_draft() && self.state == RECORDING {
                    if let Some(segment) = self.segment.as_mut() {
                        let original = segment.output.raw().to_string();
                        let trimmed = original.trim_end().to_string();
                        if trimmed.is_empty() {
                            if !original.is_empty() {
                                segment.output.set_raw_for_draft("");
                            }
                        } else {
                            let cut = trimmed
                                .char_indices()
                                .rev()
                                .find(|(_, ch)| ch.is_whitespace())
                                .map(|(index, _)| index)
                                .unwrap_or(0);
                            let remaining = trimmed[..cut].trim_end().to_string();
                            segment.output.set_raw_for_draft(&remaining);
                            break;
                        }
                    }
                }
                let Some(pos) = self.draft.iter().rposition(|entry| {
                    matches!(entry, DraftEntry::Text { .. } | DraftEntry::Literal { .. })
                }) else {
                    break;
                };
                let (remove, done) = match &mut self.draft[pos] {
                    DraftEntry::Text { raw, .. } => {
                        let trimmed = raw.trim_end().to_string();
                        *raw = trimmed;
                        if raw.is_empty() {
                            (true, false)
                        } else {
                            let cut = raw
                                .char_indices()
                                .rev()
                                .find(|(_, ch)| ch.is_whitespace())
                                .map(|(index, _)| index)
                                .unwrap_or(0);
                            let remaining = raw[..cut].trim_end().to_string();
                            *raw = remaining;
                            (raw.is_empty(), true)
                        }
                    }
                    DraftEntry::Literal { text } => {
                        let trimmed = text.trim_end().to_string();
                        *text = trimmed;
                        if text.is_empty() {
                            (true, false)
                        } else {
                            (true, true)
                        }
                    }
                };
                if remove {
                    self.draft.remove(pos);
                }
                if done {
                    break;
                }
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_sentences(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            loop {
                if self.config.output_mode.is_draft() && self.state == RECORDING {
                    if let Some(segment) = self.segment.as_mut() {
                        let original = segment.output.raw().to_string();
                        let trimmed = original.trim_end().to_string();
                        if trimmed.is_empty() {
                            if !original.is_empty() {
                                segment.output.set_raw_for_draft("");
                            }
                        } else {
                            let remaining = Self::strip_last_sentence(&trimmed);
                            segment.output.set_raw_for_draft(&remaining);
                            break;
                        }
                    }
                }
                let Some(pos) = self.draft.iter().rposition(|entry| {
                    matches!(entry, DraftEntry::Text { .. } | DraftEntry::Literal { .. })
                }) else {
                    break;
                };
                let (remove, done) = match &mut self.draft[pos] {
                    DraftEntry::Text { raw, .. } => {
                        let trimmed = raw.trim_end().to_string();
                        *raw = trimmed;
                        if raw.is_empty() {
                            (true, false)
                        } else {
                            let remaining = Self::strip_last_sentence(raw);
                            *raw = remaining;
                            (raw.is_empty(), true)
                        }
                    }
                    DraftEntry::Literal { .. } => (true, true),
                };
                if remove {
                    self.draft.remove(pos);
                }
                if done {
                    break;
                }
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_paragraphs(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            let mut changed = false;
            if let Some(raw) = self.draft_active_raw() {
                if !raw.is_empty() {
                    self.set_draft_active_raw("");
                    changed = true;
                }
            }
            loop {
                let pop = match self.draft.last() {
                    Some(DraftEntry::Literal { .. }) => true,
                    Some(DraftEntry::Text { separator, .. }) if separator != "\n\n" => true,
                    _ => false,
                };
                if !pop {
                    break;
                }
                self.draft.pop();
                changed = true;
            }
            if !changed
                && matches!(
                    self.draft.last(),
                    Some(DraftEntry::Text { separator, .. }) if separator == "\n\n"
                )
            {
                self.draft.pop();
                changed = true;
            }
            if !changed {
                break;
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_delete_segments(&mut self, count: usize) -> bool {
        let before = self.draft_snapshot();
        for _ in 0..count {
            let mut did = false;
            if let Some(raw) = self.draft_active_raw() {
                if !raw.is_empty() {
                    self.set_draft_active_raw("");
                    did = true;
                }
            }
            if !did && self.draft.pop().is_some() {
                did = true;
            }
            if !did {
                break;
            }
        }
        self.draft_snapshot() != before
    }

    fn draft_clear_all(&mut self) {
        self.draft.clear();
        self.set_draft_active_raw("");
    }
}
