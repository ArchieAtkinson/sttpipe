//! Route resolution: map the current context onto a target descriptor
//! `{ backend, kind, session?, pane? }`. A route matches when every `when`
//! entry's string appears in the matching context field. No route matches =>
//! the default backend and `kind = "generic"`.
//!
//! Matchers are plain substring tests, not regular expressions: sttpipe must
//! not grow a regex dependency, and `title = "hx"` covers the real cases.

use serde_json::Value as JsonValue;

pub fn resolve(routes: &[JsonValue], default_backend: &str, context: &JsonValue) -> JsonValue {
    resolve_guarded(routes, default_backend, context, &|_| true)
}

/// Like [`resolve`], but `accept` may veto a matched route: a route is used only
/// when `accept` returns `true` for its descriptor, otherwise resolution moves
/// on to the next route (or the default backend). This is how a pane `match`
/// guard takes part in selection rather than only failing at send time.
pub fn resolve_guarded(
    routes: &[JsonValue],
    default_backend: &str,
    context: &JsonValue,
    accept: &dyn Fn(&JsonValue) -> bool,
) -> JsonValue {
    for route in routes {
        if !route_matches(route, context) {
            continue;
        }
        let descriptor = descriptor_for(route, default_backend, context);
        if !accept(&descriptor) {
            continue;
        }
        return descriptor;
    }
    serde_json::json!({ "backend": default_backend, "kind": "generic" })
}

fn descriptor_for(route: &JsonValue, default_backend: &str, context: &JsonValue) -> JsonValue {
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
    JsonValue::Object(descriptor)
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

    #[test]
    fn guard_rejection_falls_through_to_the_default_backend() {
        let routes = vec![json!({
            "when": { "app_id": "dev.zellij.Zellij" },
            "backend": "zellij",
            "match": "hx|helix"
        })];
        let context = json!({ "app_id": "dev.zellij.Zellij" });
        let target = resolve_guarded(&routes, "wtype", &context, &|_| false);
        assert_eq!(target["backend"], json!("wtype"));
        assert_eq!(target["kind"], json!("generic"));
    }

    #[test]
    fn guard_acceptance_keeps_the_route() {
        let routes = vec![json!({
            "when": { "app_id": "dev.zellij.Zellij" },
            "backend": "zellij",
            "match": "hx|helix"
        })];
        let context = json!({ "app_id": "dev.zellij.Zellij" });
        let target = resolve_guarded(&routes, "wtype", &context, &|descriptor| {
            descriptor["match"] == json!("hx|helix")
        });
        assert_eq!(target["backend"], json!("zellij"));
        assert_eq!(target["kind"], json!("target"));
    }
}
