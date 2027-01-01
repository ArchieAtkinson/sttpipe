use crate::model::{display_items_from_reply, snapshot_from_reply, OverlaySnapshot};
use serde_json::{Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;
use sttpipe_protocol::client::send_command;
use sttpipe_protocol::display::DisplayPrimitive;

pub const POLL_TIMEOUT: Duration = Duration::from_secs(1);

/// One display value update pushed by the daemon. `item == None` means the
/// displayed value was cleared.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayUpdate {
    pub key: String,
    pub item: Option<DisplayPrimitive>,
}

/// Polls the toolkit for the connection, state, tag and level snapshot.
pub fn fetch_status(socket_path: &Path, timeout: Duration) -> OverlaySnapshot {
    let status = match send_command(socket_path, "status", timeout, Map::new()) {
        Ok(reply) => reply,
        Err(_) => return OverlaySnapshot::offline(),
    };
    snapshot_from_reply(&status)
}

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

/// Streams display value updates from the daemon's `display` subscription
/// topic until the receiving end is dropped. Reconnects if the socket closes.
pub fn spawn_display_updates(socket_path: PathBuf, updates: Sender<DisplayUpdate>) {
    thread::spawn(move || loop {
        if let Ok(mut stream) = UnixStream::connect(&socket_path) {
            let subscribe = b"{\"cmd\":\"subscribe\",\"topics\":[\"display\"]}\n";
            if stream.write_all(subscribe).is_ok() && stream.flush().is_ok() {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let ack_ok = reader
                    .read_line(&mut line)
                    .map(|read| {
                        read > 0
                            && serde_json::from_str::<Value>(&line)
                                .ok()
                                .and_then(|value| value.get("ok").and_then(Value::as_bool))
                                == Some(true)
                    })
                    .unwrap_or(false);
                if ack_ok {
                    loop {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                        let Ok(message) = serde_json::from_str::<Value>(&line) else {
                            continue;
                        };
                        if message.get("type").and_then(Value::as_str) != Some("display") {
                            continue;
                        }
                        let Some(key) = message.get("key").and_then(Value::as_str) else {
                            continue;
                        };
                        let item = match message.get("item") {
                            None | Some(Value::Null) => None,
                            Some(value) => match DisplayPrimitive::parse(value) {
                                Ok(primitive) => Some(primitive),
                                Err(_) => continue,
                            },
                        };
                        let update = DisplayUpdate {
                            key: key.to_string(),
                            item,
                        };
                        if updates.send(update).is_err() {
                            return;
                        }
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(200));
    });
}
