use std::fs;
use std::path::{Component, Path, PathBuf};



fn strip_comments(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    let mut in_string = false;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied().unwrap_or('\0');
        if in_string {
            out.push(ch);
            if ch == '\\' && index + 1 < chars.len() {
                out.push(chars[index + 1]);
                index += 2;
                continue;
            }
            if ch == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            index += 1;
            continue;
        }
        if ch == '/' && next == '/' {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if ch == '/' && next == '*' {
            let mut depth = 1;
            index += 2;
            while index < chars.len() && depth > 0 {
                if index + 1 < chars.len() && chars[index] == '/' && chars[index + 1] == '*' {
                    depth += 1;
                    index += 2;
                } else if index + 1 < chars.len()
                    && chars[index] == '*'
                    && chars[index + 1] == '/'
                {
                    depth -= 1;
                    index += 2;
                } else {
                    if chars[index] == '\n' {
                        out.push('\n');
                    }
                    index += 1;
                }
            }
            continue;
        }
        out.push(ch);
        index += 1;
    }
    out
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~" {
        return std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(raw));
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

fn resolve_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn parse_include(line: &str) -> Option<PathBuf> {
    let rest = line.trim_start();
    let rest = rest.strip_prefix("include")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let mut rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix("optional=") {
        if let Some(r) = after.strip_prefix("true") {
            if !r.starts_with(char::is_whitespace) {
                return None;
            }
            rest = r.trim_start();
        } else if let Some(r) = after.strip_prefix("false") {
            if !r.starts_with(char::is_whitespace) {
                return None;
            }
            rest = r.trim_start();
        } else {
            return None;
        }
    }
    let rest = rest.trim_end();
    let inner = rest.strip_prefix('"')?;
    let end = inner.find('"')?;
    if end == 0 {
        return None;
    }
    let path = &inner[..end];
    let after = &inner[end + 1..];
    if !after.trim().is_empty() {
        return None;
    }
    Some(expand_tilde(path))
}

fn read_with_includes(path: &Path, stack: &mut Vec<PathBuf>) -> String {
    let resolved = resolve_path(path);
    if stack.contains(&resolved) {
        return String::new();
    }
    let Ok(raw) = fs::read_to_string(&resolved) else {
        return String::new();
    };
    let text = strip_comments(&raw);
    stack.push(resolved.clone());
    let parent = resolved
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("/"));
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\r', '\n']);
        if let Some(target) = parse_include(bare) {
            let target = if target.is_absolute() {
                target
            } else {
                parent.join(target)
            };
            if target.exists() {
                out.push_str(&read_with_includes(&target, stack));
            }
        } else {
            out.push_str(line);
        }
    }
    stack.pop();
    out
}

fn skip_string(chars: &[char], mut index: usize) -> usize {
    index += 1;
    while index < chars.len() {
        if chars[index] == '\\' {
            index += 2;
        } else if chars[index] == '"' {
            return index + 1;
        } else {
            index += 1;
        }
    }
    index
}

fn braced(chars: &[char], open_index: usize) -> (String, usize) {
    let mut depth = 1;
    let mut index = open_index + 1;
    let start = index;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '"' {
            index = skip_string(chars, index);
            continue;
        }
        if ch == '{' {
            depth += 1;
        } else if ch == '}' {
            depth -= 1;
            if depth == 0 {
                let body: String = chars[start..index].iter().collect();
                return (body, index + 1);
            }
        }
        index += 1;
    }
    let body: String = chars[start..].iter().collect();
    (body, chars.len())
}

fn top_level_blocks(text: &str, name: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut blocks = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() || ch == ';' {
            index += 1;
            continue;
        }
        if ch == '"' {
            index = skip_string(&chars, index);
            continue;
        }
        let start = index;
        while index < chars.len()
            && !chars[index].is_whitespace()
            && !matches!(chars[index], '{' | '}' | ';')
        {
            index += 1;
        }
        let token: String = chars[start..index].iter().collect();
        while index < chars.len() && chars[index].is_whitespace() {
            index += 1;
        }
        if index < chars.len() && chars[index] == '{' {
            let (body, next) = braced(&chars, index);
            index = next;
            if token == name {
                blocks.push(body);
            }
            continue;
        }
        while index < chars.len() && chars[index] != ';' && chars[index] != '\n' {
            if chars[index] == '"' {
                index = skip_string(&chars, index);
            } else {
                index += 1;
            }
        }
        if index < chars.len() && chars[index] == ';' {
            index += 1;
        }
    }
    blocks
}

fn statement(chars: &[char], mut index: usize) -> (String, usize) {
    let start = index;
    while index < chars.len() {
        let ch = chars[index];
        if ch == '"' {
            index = skip_string(chars, index);
            continue;
        }
        if matches!(ch, ';' | '\n' | '}') {
            break;
        }
        index += 1;
    }
    let text: String = chars[start..index].iter().collect();
    if index < chars.len() && chars[index] == ';' {
        index += 1;
    }
    (text, index)
}

fn spawn_statements(body: &str) -> Vec<(String, String)> {
    let chars: Vec<char> = body.chars().collect();
    let mut out = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() || ch == ';' {
            index += 1;
            continue;
        }
        if ch == '"' {
            index = skip_string(&chars, index);
            continue;
        }
        if ch == '}' {
            index += 1;
            continue;
        }
        let start = index;
        while index < chars.len()
            && !chars[index].is_whitespace()
            && !matches!(chars[index], '{' | '}' | ';')
        {
            index += 1;
        }
        let token: String = chars[start..index].iter().collect();
        if index < chars.len() && chars[index] == '{' {
            let (_, next) = braced(&chars, index);
            index = next;
            continue;
        }
        let (body, next) = statement(&chars, index);
        index = next;
        if token == "spawn" || token == "spawn-sh" {
            out.push((token, body));
        }
    }
    out
}

fn shell_words(script: &str, punctuation: bool, comments: bool) -> Option<Vec<String>> {
    let chars: Vec<char> = script.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut has_word = false;
    let mut index = 0;
    let flush = |tokens: &mut Vec<String>, current: &mut String, has_word: &mut bool| {
        if *has_word {
            tokens.push(std::mem::take(current));
            *has_word = false;
        }
    };
    while index < chars.len() {
        let ch = chars[index];
        if comments && ch == '#' {
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if ch.is_whitespace() {
            flush(&mut tokens, &mut current, &mut has_word);
            index += 1;
            continue;
        }
        if punctuation && matches!(ch, ';' | '&' | '|') {
            flush(&mut tokens, &mut current, &mut has_word);
            let mut token = String::new();
            while index < chars.len() && matches!(chars[index], ';' | '&' | '|') {
                token.push(chars[index]);
                index += 1;
            }
            tokens.push(token);
            continue;
        }
        if ch == '\'' {
            has_word = true;
            index += 1;
            let mut closed = false;
            while index < chars.len() {
                if chars[index] == '\'' {
                    closed = true;
                    index += 1;
                    break;
                }
                current.push(chars[index]);
                index += 1;
            }
            if !closed {
                return None;
            }
            continue;
        }
        if ch == '"' {
            has_word = true;
            index += 1;
            let mut closed = false;
            while index < chars.len() {
                let inner = chars[index];
                if inner == '"' {
                    closed = true;
                    index += 1;
                    break;
                }
                if inner == '\\' && index + 1 < chars.len() {
                    let next = chars[index + 1];
                    if matches!(next, '"' | '\\' | '$' | '`' | '\n') {
                        if next != '\n' {
                            current.push(next);
                        }
                        index += 2;
                        continue;
                    }
                }
                current.push(inner);
                index += 1;
            }
            if !closed {
                return None;
            }
            continue;
        }
        if ch == '\\' {
            if index + 1 >= chars.len() {
                return None;
            }
            has_word = true;
            current.push(chars[index + 1]);
            index += 2;
            continue;
        }
        has_word = true;
        current.push(ch);
        index += 1;
    }
    flush(&mut tokens, &mut current, &mut has_word);
    Some(tokens)
}

fn label(arguments: &[String]) -> Option<String> {
    let mut args = arguments;
    while args.len() >= 2 && args[0] == "--config" {
        args = &args[2..];
    }
    let command = args.first()?.as_str();
    match command {
        "session-toggle" => Some("talk".to_string()),
        "tag" if args.len() >= 2 && !args[1].is_empty() => Some(args[1].clone()),
        "command" if args.len() >= 2 && !args[1].is_empty() => {
            if args[1] == "end-paragraph" {
                Some("paragraph".to_string())
            } else {
                Some(args[1].clone())
            }
        }
        _ => None,
    }
}

fn unwrap_command(argv: &[String], depth: usize) -> Option<Vec<String>> {
    if depth > 4 || argv.is_empty() {
        return None;
    }
    let mut args = argv;
    while !args.is_empty() && args[0].contains('=') && !args[0].starts_with('-') {
        args = &args[1..];
    }
    if args.is_empty() {
        return None;
    }
    let name = Path::new(&args[0])
        .file_name()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_default();
    match name.as_str() {
        "voice-bridge" => Some(args[1..].to_vec()),
        "sh" | "bash" | "zsh" if args.len() >= 3 && args[1] == "-c" => {
            shell_command(&args[2], depth + 1)
        }
        "exec" => unwrap_command(&args[1..], depth + 1),
        "env" => {
            let mut rest = &args[1..];
            while !rest.is_empty() && (rest[0].starts_with('-') || rest[0].contains('=')) {
                rest = &rest[1..];
            }
            unwrap_command(rest, depth + 1)
        }
        "direnv" if args.len() >= 2 && args[1] == "exec" => {
            let mut rest = &args[2..];
            while !rest.is_empty() && rest[0].starts_with('-') {
                rest = &rest[1..];
            }
            if !rest.is_empty() {
                rest = &rest[1..];
            }
            unwrap_command(rest, depth + 1)
        }
        _ => None,
    }
}

fn shell_command(script: &str, depth: usize) -> Option<Vec<String>> {
    let tokens = shell_words(script, true, true)?;
    let mut segments: Vec<Vec<String>> = vec![Vec::new()];
    for token in tokens {
        if !token.is_empty() && token.chars().all(|ch| matches!(ch, ';' | '&' | '|')) {
            segments.push(Vec::new());
        } else {
            segments.last_mut().unwrap().push(token);
        }
    }
    for segment in segments {
        if let Some(arguments) = unwrap_command(&segment, depth + 1) {
            return Some(arguments);
        }
    }
    None
}

fn bind_label(body: &str) -> Option<String> {
    for (action, statement) in spawn_statements(body) {
        let Some(tokens) = shell_words(&statement, false, false) else {
            continue;
        };
        let arguments = if action == "spawn" {
            unwrap_command(&tokens, 0)
        } else if !tokens.is_empty() {
            shell_command(&tokens[0], 0)
        } else {
            None
        };
        let Some(arguments) = arguments else {
            continue;
        };
        if let Some(label) = label(&arguments) {
            return Some(label);
        }
    }
    None
}

pub fn parse_niri_binds(text: &str) -> Vec<(String, String)> {
    let stripped = strip_comments(text);
    let mut binds: Vec<(String, String)> = Vec::new();
    for block in top_level_blocks(&stripped, "binds") {
        let chars: Vec<char> = block.chars().collect();
        let mut index = 0;
        while index < chars.len() {
            let ch = chars[index];
            if ch.is_whitespace() || ch == ';' {
                index += 1;
                continue;
            }
            let start = index;
            while index < chars.len() && !matches!(chars[index], '{' | '}' | ';') {
                if chars[index] == '"' {
                    index = skip_string(&chars, index);
                } else {
                    index += 1;
                }
            }
            let header: String = chars[start..index].iter().collect();
            let header = header.trim();
            if index >= chars.len() {
                break;
            }
            if chars[index] != '{' {
                index += 1;
                continue;
            }
            let (body, next) = braced(&chars, index);
            index = next;
            let keys = header
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
            if keys.is_empty() || keys.starts_with("/-") {
                continue;
            }
            let Some(label) = bind_label(&body) else {
                continue;
            };
            binds.retain(|(existing, _)| existing != &keys);
            binds.push((keys, label));
        }
    }
    binds
}

pub fn read_niri_binds(path: &Path) -> Vec<(String, String)> {
    let expanded = match path.to_str() {
        Some(raw) => expand_tilde(raw),
        None => path.to_path_buf(),
    };
    parse_niri_binds(&read_with_includes(&expanded, &mut Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    const CONFIG: &str = r#"
binds {
    // Mod+Alt+X { spawn "voice-bridge" "command" "marker"; }
    Mod+Alt+V { spawn "/home/archie/empty/.venv/bin/voice-bridge" "session-toggle"; }
    Mod+Alt+1 { spawn "voice-bridge" "tag" "prose"; }
    Mod+Alt+2 repeat=false {
        spawn "/home/archie/empty/.venv/bin/voice-bridge" "tag" "comment";
    }
    Mod+Alt+3 { spawn "sh" "-c" "echo voice-bridge marker"; }
    Mod+Alt+Return { spawn "/home/archie/empty/.venv/bin/voice-bridge" "command" "end-paragraph"; }
    Mod+Alt+M { spawn-sh "cd /home/archie/empty && .venv/bin/voice-bridge command marker"; }
    Mod+Alt+C { spawn "sh" "-c" "cd /home/archie/empty && .venv/bin/voice-bridge tag comment"; }
    Mod+Alt+T hotkey-overlay-title="Thought" {
        spawn "voice-bridge" "tag" "thought";
    }
    Mod+Alt+Z { focus-column-left; }
}
"#;

    fn temp_dir(tag: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "voice-bridge-niri-{}-{}-{}",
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
    fn niri_parse_binds_in_order() {
        assert_eq!(
            parse_niri_binds(CONFIG),
            pairs(&[
                ("Mod+Alt+V", "talk"),
                ("Mod+Alt+1", "prose"),
                ("Mod+Alt+2", "comment"),
                ("Mod+Alt+Return", "paragraph"),
                ("Mod+Alt+M", "marker"),
                ("Mod+Alt+C", "comment"),
                ("Mod+Alt+T", "thought"),
            ])
        );
    }

    #[test]
    fn niri_later_bind_wins() {
        let text = r#"
        binds {
            Mod+Alt+1 { spawn "voice-bridge" "tag" "prose"; }
            Mod+Alt+1 { spawn "voice-bridge" "command" "marker"; }
        }
        "#;
        assert_eq!(
            parse_niri_binds(text),
            pairs(&[("Mod+Alt+1", "marker")])
        );
    }

    #[test]
    fn niri_ignores_non_voice_bridge_and_other_commands() {
        let text = r#"
        layout { gaps 8; }
        Mod+Alt+1 { spawn "voice-bridge" "command" "marker"; }
        binds {
            Mod+Alt+Q { spawn "voice-bridge" "serve" "--overlay"; }
            Mod+Alt+W { spawn "alacritty"; }
            Mod+Alt+E { spawn "voice-bridge" "tag" "bogus"; }
            Mod+Alt+R { spawn "sh" "-c" "echo voice-bridge marker"; }
            Mod+Alt+S { spawn-sh "true"; }
        }
        "#;
        assert_eq!(parse_niri_binds(text), pairs(&[("Mod+Alt+E", "bogus")]));
    }

    #[test]
    fn niri_ignores_removed_legacy_verbs() {
        let text = r#"
        binds {
            Mod+Alt+M { spawn "voice-bridge" "marker"; }
            Mod+Alt+Return { spawn "voice-bridge" "end-paragraph"; }
            Mod+Alt+C { spawn "voice-bridge" "command" "end-paragraph"; }
        }
        "#;
        assert_eq!(
            parse_niri_binds(text),
            pairs(&[("Mod+Alt+C", "paragraph")])
        );
    }

    #[test]
    fn niri_labels_command_binds() {
        let text = r#"
        binds {
            Mod+Alt+M { spawn "voice-bridge" "command" "marker"; }
            Mod+Alt+N { spawn "voice-bridge" "command" "note" "k=v"; }
            Mod+Alt+T { spawn "voice-bridge" "tag" "custom"; }
        }
        "#;
        assert_eq!(
            parse_niri_binds(text),
            pairs(&[
                ("Mod+Alt+M", "marker"),
                ("Mod+Alt+N", "note"),
                ("Mod+Alt+T", "custom"),
            ])
        );
    }

    #[test]
    fn niri_reads_includes_and_skips_optional_missing() {
        let dir = temp_dir("includes");
        fs::write(
            dir.join("binds.kdl"),
            "binds {\n    Mod+Alt+M { spawn \"voice-bridge\" \"command\" \"marker\"; }\n}\n",
        )
        .unwrap();
        let main = dir.join("config.kdl");
        fs::write(
            &main,
            "binds {\n    Mod+Alt+1 { spawn \"voice-bridge\" \"tag\" \"prose\"; }\n}\n\
             include \"binds.kdl\"\n\
             include optional=true \"missing.kdl\"\n\
             include \"also-missing.kdl\"\n",
        )
        .unwrap();
        assert_eq!(
            read_niri_binds(&main),
            pairs(&[("Mod+Alt+1", "prose"), ("Mod+Alt+M", "marker")])
        );
    }

    #[test]
    fn niri_relative_include_and_cycle_guard() {
        let dir = temp_dir("cycle");
        let sub = dir.join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(
            dir.join("a.kdl"),
            "/* outer /* nested */ still comment\n\
                 Mod+Alt+X { spawn \"voice-bridge\" \"command\" \"marker\"; }\n\
             */\n\
             // Mod+Alt+Y { spawn \"voice-bridge\" \"command\" \"marker\"; }\n\
             include \"sub/b.kdl\"\n\
             binds {\n\
                 Mod+Alt+C { spawn \"sh\" \"-c\" \"echo '/* not comment */' && voice-bridge tag comment\"; }\n\
             }\n",
        )
        .unwrap();
        fs::write(
            sub.join("b.kdl"),
            "include \"../a.kdl\"\n\
             binds {\n\
                 Mod+Alt+M { spawn \"voice-bridge\" \"command\" \"marker\"; }\n\
             }\n",
        )
        .unwrap();
        assert_eq!(
            read_niri_binds(&dir.join("a.kdl")),
            pairs(&[("Mod+Alt+M", "marker"), ("Mod+Alt+C", "comment")])
        );
    }

    #[test]
    fn niri_missing_config_empty() {
        let dir = temp_dir("missing");
        assert!(read_niri_binds(&dir.join("missing.kdl")).is_empty());
    }
}
