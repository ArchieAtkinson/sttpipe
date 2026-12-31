use crate::overlay::model::{snapshot_from_reply, OverlaySnapshot};
use serde_json::Map;
use std::path::Path;
use std::time::Duration;
use voice_bridge_toolkit::server::send_command;

pub const POLL_TIMEOUT: Duration = Duration::from_secs(1);

pub fn fetch_snapshot(socket_path: &Path, timeout: Duration) -> OverlaySnapshot {
    match send_command(socket_path, "status", timeout, Map::new()) {
        Ok(reply) => snapshot_from_reply(&reply),
        Err(_) => OverlaySnapshot::offline(),
    }
}
