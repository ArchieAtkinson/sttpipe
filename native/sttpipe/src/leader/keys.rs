pub fn canonical_key_name(keysym_name: &str) -> Option<String> {
    let lower = keysym_name.to_ascii_lowercase();
    match lower.as_str() {
        "escape" => None,
        "return" => Some("enter".to_string()),
        "enter" | "space" | "tab" => Some(lower),
        _ => {
            let mut chars = lower.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) if ch.is_ascii_lowercase() || ch.is_ascii_digit() => Some(lower),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_key_name_normalizes_return_space_tab() {
        assert_eq!(canonical_key_name("Return"), Some("enter".to_string()));
        assert_eq!(canonical_key_name("Enter"), Some("enter".to_string()));
        assert_eq!(canonical_key_name("space"), Some("space".to_string()));
        assert_eq!(canonical_key_name("Space"), Some("space".to_string()));
        assert_eq!(canonical_key_name("Tab"), Some("tab".to_string()));
        assert_eq!(canonical_key_name("a"), Some("a".to_string()));
        assert_eq!(canonical_key_name("1"), Some("1".to_string()));
    }

    #[test]
    fn canonical_key_name_rejects_escape_and_modifiers() {
        assert_eq!(canonical_key_name("Escape"), None);
        assert_eq!(canonical_key_name("escape"), None);
        assert_eq!(canonical_key_name("Shift_L"), None);
        assert_eq!(canonical_key_name("Control_L"), None);
        assert_eq!(canonical_key_name("F1"), None);
        assert_eq!(canonical_key_name(""), None);
    }
}
