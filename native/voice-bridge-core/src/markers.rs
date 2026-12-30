use crate::formatting::Tag;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const HEADER: &str = "# voice-bridge markers\n\n";

fn parse_entry(line: &str) -> Option<u32> {
    let rest = line.strip_prefix("- [M")?;
    let digits_end = rest.find(|c: char| !c.is_ascii_digit())?;
    if digits_end == 0 {
        return None;
    }
    if !rest[digits_end..].starts_with("] ") {
        return None;
    }
    rest[..digits_end].parse::<u32>().ok()
}

pub struct MarkerStore {
    path: PathBuf,
    next: u32,
}

impl MarkerStore {
    pub fn new(path: &Path) -> io::Result<Self> {
        let mut next = 1u32;
        if path.is_file() {
            let text = fs::read_to_string(path)?;
            for line in text.lines() {
                if let Some(number) = parse_entry(line) {
                    next = next.max(number.saturating_add(1));
                }
            }
        }
        Ok(Self {
            path: path.to_path_buf(),
            next,
        })
    }

    pub fn next_number(&mut self) -> u32 {
        let number = self.next;
        self.next = self.next.saturating_add(1);
        number
    }

    pub fn log(
        &mut self,
        number: u32,
        tag: Tag,
        text: &str,
        timestamp: &str,
    ) -> io::Result<String> {
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let body = if collapsed.is_empty() {
            "(no utterance)".to_string()
        } else {
            collapsed
        };
        let line = format!("- [M{number}] {timestamp} [{tag}] \u{2014} {body}\n");
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        if !self.path.exists() {
            fs::write(&self.path, HEADER)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        self.next = self.next.max(number.saturating_add(1));
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatting::Tag;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_path(name: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-markers-{}-{}",
            std::process::id(),
            n
        ));
        dir.join(name)
    }

    #[test]
    fn numbering_continues_from_file() {
        let path = temp_path("state/markers.md");
        let mut store = MarkerStore::new(&path).unwrap();
        assert_eq!(store.next_number(), 1);
        assert_eq!(store.next_number(), 2);
        store
            .log(1, Tag::Prose, "Hello\nworld", "2026-12-30 12:00:00")
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# voice-bridge markers\n\n- [M1] 2026-12-30 12:00:00 [prose] — Hello world\n"
        );
        assert_eq!(MarkerStore::new(&path).unwrap().next_number(), 2);
        let _ = std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn log_appends_and_defaults_empty_text() {
        let path = temp_path("markers.md");
        let mut store = MarkerStore::new(&path).unwrap();
        store.log(1, Tag::Thought, "", "2026-01-02 03:04:05").unwrap();
        store.log(2, Tag::Comment, "a note", "2026-01-02 03:04:06").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "# voice-bridge markers");
        assert_eq!(lines[lines.len() - 2], "- [M1] 2026-01-02 03:04:05 [thought] — (no utterance)");
        assert_eq!(lines[lines.len() - 1], "- [M2] 2026-01-02 03:04:06 [comment] — a note");
        assert_eq!(MarkerStore::new(&path).unwrap().next_number(), 3);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn ignores_unrelated_lines() {
        let path = temp_path("markers.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "# markers\n\n- [M4] x\nsome [M99] mention in prose\n- [M7] 2026-01-01 00:00:00 [prose] — seven\n",
        )
        .unwrap();
        assert_eq!(MarkerStore::new(&path).unwrap().next_number(), 8);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
