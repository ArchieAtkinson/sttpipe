//! Pure Zellij output parsing and pane/session selection. Process execution
//! stays in the input backend and startup diagnostics; both use these helpers
//! so they agree on titles, matchers and focused-pane precedence.

use super::strip_ansi;
use serde_json::Value as JsonValue;

/// Parses `zellij list-sessions` output into live session names. Zellij
/// colourises the list even for pipes, so ANSI codes are stripped first.
pub fn parse_live_sessions(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .map(strip_ansi)
        .filter(|line| !line.contains("EXITED"))
        .filter_map(|line| line.split_whitespace().next().map(str::to_string))
        .filter(|name| !name.is_empty())
        .collect()
}

/// The pane title the compositor reports, from a Zellij window title of the
/// form `"<session> | <pane title>"`. `None` when the title is empty.
pub fn window_pane_part(context: &JsonValue) -> Option<&str> {
    pane_part_from_title(context.get("title").and_then(JsonValue::as_str)?)
}

/// The pane part of a Zellij window title, or the whole title when there is no
/// `" | "` separator. `None` when the part is empty.
pub fn pane_part_from_title(title: &str) -> Option<&str> {
    let part = title
        .split_once(" | ")
        .map(|(_, rest)| rest)
        .unwrap_or(title)
        .trim();
    (!part.is_empty()).then_some(part)
}

/// Zellij sets the outer window title to `"<session> | <pane title>"`; only
/// the leading segment before the first `" | "` is trusted as the session
/// name (a token match deeper in the title would select the wrong session).
pub fn session_from_title(title: &str, live: &[String]) -> Option<String> {
    let leading = title.split(" | ").next().map(str::trim)?;
    if !leading.is_empty() && live.iter().any(|session| session == leading) {
        return Some(leading.to_string());
    }
    None
}

/// The `|`-separated alternatives of a route `match` expression.
pub fn matcher_alternatives(matcher: &str) -> Vec<&str> {
    matcher.split('|').filter(|part| !part.is_empty()).collect()
}

/// Whether a pane's `title` or `pane_command` contains one of `alternatives`.
pub fn pane_matches_alternatives(alternatives: &[&str], pane: &JsonValue) -> bool {
    let title = pane_str(pane, "title");
    let command = pane_str(pane, "pane_command");
    alternatives
        .iter()
        .any(|alternative| title.contains(alternative) || command.contains(alternative))
}

/// Whether a pane satisfies a route `match` expression.
pub fn pane_matches(matcher: &str, pane: &JsonValue) -> bool {
    pane_matches_alternatives(&matcher_alternatives(matcher), pane)
}

/// Compares a pane title against the compositor-reported pane part, accepting
/// exact matches and either direction of substring containment.
pub fn pane_title_matches(pane_title: &str, pane_part: &str) -> bool {
    let title = pane_title.trim();
    !title.is_empty()
        && (title == pane_part || pane_part.contains(title) || title.contains(pane_part))
}

/// Pane ID from `zellij action list-clients`; a client's pane is reported as
/// `terminal_<id>` in the second column.
pub fn client_pane_id_from_output(stdout: &str) -> Option<u64> {
    for line in stdout.lines() {
        // "CLIENT_ID ZELLIJ_PANE_ID RUNNING_COMMAND"
        let Some(field) = line.split_whitespace().nth(1) else {
            continue;
        };
        if let Some(id) = strip_ansi(field)
            .strip_prefix("terminal_")
            .and_then(|id| id.parse::<u64>().ok())
        {
            return Some(id);
        }
    }
    None
}

/// Selects the focused, non-plugin pane from `zellij action list-panes --json
/// --all` output. Zellij's per-pane `is_focused` is `true` for the focused
/// pane of every tab and layer, so prefer the compositor's pane title, then
/// the client's pane, and finally the first focused, selectable pane.
pub fn focused_pane_from_json(
    stdout: &str,
    pane_part: Option<&str>,
    client_pane_id: impl FnOnce() -> Option<u64>,
) -> Option<JsonValue> {
    let panes: JsonValue = serde_json::from_str(stdout).ok()?;
    let panes = panes.as_array()?;
    let candidates = || {
        panes
            .iter()
            .filter(|pane| pane.get("is_plugin").and_then(JsonValue::as_bool) == Some(false))
    };
    if let Some(pane_part) = pane_part {
        if let Some(pane) =
            candidates().find(|pane| pane_title_matches(pane_str(pane, "title"), pane_part))
        {
            return Some(pane.clone());
        }
    }
    if let Some(id) = client_pane_id() {
        if let Some(pane) =
            candidates().find(|pane| pane.get("id").and_then(JsonValue::as_u64) == Some(id))
        {
            return Some(pane.clone());
        }
    }
    candidates()
        .find(|pane| {
            pane.get("is_focused").and_then(JsonValue::as_bool) == Some(true)
                && pane.get("is_selectable").and_then(JsonValue::as_bool) == Some(true)
        })
        .cloned()
}

/// Last-resort session selection when the window title does not name a live
/// session: scan the live sessions for a focused pane matching `alternatives`.
/// When several sessions match, the window title's pane part breaks the tie.
pub fn scan_sessions(
    live: &[String],
    alternatives: &[&str],
    window_title: Option<&str>,
    mut focused_pane: impl FnMut(&str) -> Option<JsonValue>,
) -> Option<String> {
    if alternatives.is_empty() {
        return None;
    }
    let mut candidates: Vec<(String, String)> = Vec::new();
    for session in live {
        let Some(pane) = focused_pane(session) else {
            continue;
        };
        if pane_matches_alternatives(alternatives, &pane) {
            candidates.push((session.clone(), pane_str(&pane, "title").to_string()));
        }
    }
    if candidates.len() == 1 {
        return Some(candidates.remove(0).0);
    }
    if candidates.len() > 1 {
        if let Some(pane_part) = window_title.and_then(pane_part_from_title) {
            let refined: Vec<&(String, String)> = candidates
                .iter()
                .filter(|(_, title)| pane_title_matches(title, pane_part))
                .collect();
            if refined.len() == 1 {
                return Some(refined[0].0.clone());
            }
        }
    }
    None
}

fn pane_str<'a>(pane: &'a JsonValue, field: &str) -> &'a str {
    pane.get(field).and_then(JsonValue::as_str).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_live_sessions_and_drops_ansi_and_exited() {
        let out = "\x1b[32mdev\x1b[0m [Attached]\nexited-session [EXITED]\n\x1b[33mwork\x1b[0m\n";
        assert_eq!(parse_live_sessions(out), vec!["dev", "work"]);
    }

    #[test]
    fn splits_window_title_into_session_and_pane_part() {
        assert_eq!(
            session_from_title("dev | hx main.rs", &["dev".to_string(), "work".to_string()]),
            Some("dev".to_string())
        );
        assert_eq!(session_from_title("dev | hx", &["work".to_string()]), None);
        assert_eq!(
            window_pane_part(&json!({ "title": "dev | hx main.rs" })),
            Some("hx main.rs")
        );
        assert_eq!(
            window_pane_part(&json!({ "title": "hx main.rs" })),
            Some("hx main.rs")
        );
        assert_eq!(window_pane_part(&json!({ "title": "dev | " })), None);
        assert_eq!(window_pane_part(&json!({})), None);
    }

    #[test]
    fn pane_matcher_checks_title_and_command() {
        let pane = json!({ "title": "hx main.rs", "pane_command": "helix" });
        assert!(pane_matches("hx|helix", &pane));
        assert!(!pane_matches("vim|nano", &pane));
        assert!(!pane_matches("", &pane));
    }

    #[test]
    fn pane_title_match_accepts_containment_either_way() {
        assert!(pane_title_matches("hx main.rs", "hx main.rs"));
        assert!(pane_title_matches("hx", "hx main.rs"));
        assert!(pane_title_matches("hx main.rs", "hx"));
        assert!(!pane_title_matches("", "hx main.rs"));
        assert!(!pane_title_matches("vim", "hx main.rs"));
    }

    #[test]
    fn extracts_client_pane_id_from_ansi_output() {
        let out = "\x1b[32m1 terminal_42\x1b[0m run\n";
        assert_eq!(client_pane_id_from_output(out), Some(42));
        assert_eq!(client_pane_id_from_output("garbage\n"), None);
    }

    #[test]
    fn focused_pane_prefers_title_then_client_then_focused_selectable() {
        let panes = json!([
            { "id": 1, "title": "zzz", "is_plugin": false, "is_focused": true, "is_selectable": true },
            { "id": 2, "title": "hx main.rs", "is_plugin": false, "is_focused": false, "is_selectable": true },
            { "id": 3, "title": "plugin", "is_plugin": true, "is_focused": true, "is_selectable": true }
        ]);
        let stdout = panes.to_string();

        let by_title = focused_pane_from_json(&stdout, Some("hx main.rs"), || None).unwrap();
        assert_eq!(by_title["id"], json!(2));

        let by_client = focused_pane_from_json(&stdout, None, || Some(2)).unwrap();
        assert_eq!(by_client["id"], json!(2));

        let fallback = focused_pane_from_json(&stdout, None, || None).unwrap();
        assert_eq!(fallback["id"], json!(1));
        assert_eq!(focused_pane_from_json("not json", None, || None), None);
    }

    #[test]
    fn scan_sessions_uses_title_to_break_ties() {
        let live = vec!["a".to_string(), "b".to_string()];
        let pane = |session: &str| match session {
            "a" => Some(json!({ "title": "hx one", "pane_command": "hx" })),
            "b" => Some(json!({ "title": "hx two", "pane_command": "hx" })),
            _ => None,
        };
        assert_eq!(
            scan_sessions(&live, &["hx"], Some("b | hx two"), pane),
            Some("b".to_string())
        );
        assert_eq!(
            scan_sessions(&live, &["hx"], Some("c | unrelated"), pane),
            None
        );
        assert_eq!(scan_sessions(&live, &[], None, pane), None);
    }
}
