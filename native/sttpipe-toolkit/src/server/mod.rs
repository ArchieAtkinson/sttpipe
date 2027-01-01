mod broadcaster;
mod connection;
mod sink;

pub use broadcaster::{Broadcaster, token_message};
pub use connection::Server;
pub use sink::BroadcastSink;

/// Default capacity of one subscriber's outbound queue, in stream messages.
pub const SUBSCRIBER_QUEUE_CAPACITY: usize = 256;
/// Maximum accepted length of one request line, including its newline.
pub const MAX_REQUEST_LINE_BYTES: usize = 64 * 1024;
/// Maximum concurrent socket connections accepted before new ones are closed.
pub const MAX_CONNECTIONS: usize = 64;
const SUBSCRIBER_WRITE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

pub use sttpipe_protocol::client::send_command;
