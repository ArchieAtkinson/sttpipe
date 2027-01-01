use serde_json::{Map, Value};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

/// Sends one request line to the daemon socket and returns the parsed JSON reply.
pub fn send_command(
    socket_path: &Path,
    command: &str,
    timeout: Duration,
    fields: Map<String, Value>,
) -> Result<Value, String> {
    let mut request = Map::new();
    request.insert("cmd".to_string(), Value::String(command.to_string()));
    for (key, value) in fields {
        request.insert(key, value);
    }
    let mut payload = serde_json::to_vec(&Value::Object(request)).map_err(|e| e.to_string())?;
    payload.push(b'\n');

    let mut stream = UnixStream::connect(socket_path).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    stream.write_all(&payload).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;

    let mut chunks = Vec::new();
    let mut buffer = [0u8; 65536];
    while !chunks.ends_with(b"\n") {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => chunks.extend_from_slice(&buffer[..n]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        }
    }
    let text = String::from_utf8_lossy(&chunks).trim().to_string();
    if text.is_empty() {
        return Err("daemon closed the connection without a reply".to_string());
    }
    let line = text.lines().next().unwrap_or("");
    serde_json::from_str::<Value>(line).map_err(|e| e.to_string())
}
