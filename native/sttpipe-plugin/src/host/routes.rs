//! Route resolution: map the current context onto a target descriptor
//! `{ backend, kind, session?, pane? }`. A route matches when every `when`
//! entry's string appears in the matching context field. No route matches =>
//! the default backend and `kind = "generic"`.
//!
//! Matchers are plain substring tests, not regular expressions: sttpipe must
//! not grow a regex dependency, and `title = "hx"` covers the real cases.

use serde_json::Value as JsonValue;

pub fn resolve(routes: &[JsonValue], default_backend: &str, context: &JsonValue) -> JsonValue {
    for route in routes {
        if route_matches(route, context) {
            let backend = route
                .get("backend")
                .and_then(JsonValue::as_str)
                .unwrap_or(default_backend);
            let mut descriptor = serde_json::Map::new();
            descriptor.insert(
                "backend".to_string(),
                JsonValue::String(backend.to_string()),
            );
            descriptor.insert("kind".to_string(), JsonValue::String("target".to_string()));
            descriptor.insert("context".to_string(), context.clone());
            if let Some(session) = route.get("session").and_then(JsonValue::as_str) {
                descriptor.insert(
                    "session".to_string(),
                    JsonValue::String(session.to_string()),
                );
            }
            if let Some(pane) = route.get("pane").and_then(JsonValue::as_str) {
                descriptor.insert("pane".to_string(), JsonValue::String(pane.to_string()));
            }
            if let Some(matcher) = route.get("match").and_then(JsonValue::as_str) {
                descriptor.insert("match".to_string(), JsonValue::String(matcher.to_string()));
            }
            return JsonValue::Object(descriptor);
        }
    }
    serde_json::json!({ "backend": default_backend, "kind": "generic" })
}

fn route_matches(route: &JsonValue, context: &JsonValue) -> bool {
    let Some(when) = route.get("when").and_then(JsonValue::as_object) else {
        return false;
    };
    if when.is_empty() {
        return false;
    }
    when.iter().all(|(field, matcher)| {
        let Some(needle) = matcher.as_str() else {
            return false;
        };
        context
            .get(field)
            .and_then(JsonValue::as_str)
            .is_some_and(|value| value.contains(needle))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn route_matches_title_to_backend() {
        let routes = vec![json!({
            "when": { "title": "hx" },
            "backend": "zellij",
            "session": "dev"
        })];
        let target = resolve(&routes, "wtype", &json!({ "title": "hx main.rs" }));
        assert_eq!(target["backend"], json!("zellij"));
        assert_eq!(target["kind"], json!("target"));
        assert_eq!(target["session"], json!("dev"));
    }

    #[test]
    fn unmatched_context_falls_back_to_default() {
        let routes = vec![json!({ "when": { "title": "hx" }, "backend": "zellij" })];
        let target = resolve(&routes, "wtype", &json!({ "title": "firefox" }));
        assert_eq!(target["backend"], json!("wtype"));
        assert_eq!(target["kind"], json!("generic"));
    }
}
