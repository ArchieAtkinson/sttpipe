use std::path::PathBuf;

/// Ordered display items shown by the overlay by default. Entries other than
/// the built-in `state` and `tag` name plugin-published items as
/// `<plugin>.<item>`. Unknown names are skipped and logged by the overlay;
/// plugin items that are not currently published are skipped.
pub const DEFAULT_OVERLAY_ITEMS: &[&str] = &["state", "tag", "silence.speaking"];

/// The subset of daemon configuration the standalone overlay needs.
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayConfig {
    pub socket_path: PathBuf,
    pub items: Vec<String>,
}

impl OverlayConfig {
    pub fn new(socket_path: PathBuf, items: Vec<String>) -> Self {
        Self {
            socket_path,
            items,
        }
    }
}
