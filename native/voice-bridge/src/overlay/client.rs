use crate::overlay::model::{
    display_items_from_reply, snapshot_from_reply, OverlaySnapshot,
};
use serde_json::Map;
use std::path::Path;
use std::time::Duration;
use voice_bridge_toolkit::server::send_command;

pub const POLL_TIMEOUT: Duration = Duration::from_secs(1);

/// Polls the toolkit for a fresh overlay snapshot: `status` for connection,
/// state, tag and input level, then `display` for the plugin-published items.
/// Any transport or protocol failure returns the offline snapshot so the
/// overlay loop recovers on a later poll when the daemon returns.
pub fn fetch_snapshot(socket_path: &Path, timeout: Duration) -> OverlaySnapshot {
    let status = match send_command(socket_path, "status", timeout, Map::new()) {
        Ok(reply) => reply,
        Err(_) => return OverlaySnapshot::offline(),
    };
    let mut snapshot = snapshot_from_reply(&status);
    if !snapshot.connected {
        return OverlaySnapshot::offline();
    }
    let display = match send_command(socket_path, "display", timeout, Map::new()) {
        Ok(reply) => reply,
        Err(_) => return OverlaySnapshot::offline(),
    };
    let Some(items) = display_items_from_reply(&display) else {
        return OverlaySnapshot::offline();
    };
    snapshot.display = items;
    snapshot
}
