mod consumer;
mod convert;
mod dispatcher;
mod queue;

pub use consumer::LuaConsumer;
pub use dispatcher::Dispatcher;

use crate::host::{Job, JobResult};
use queue::BarrierSignal;
use serde_json::Value as JsonValue;
use sttpipe_dictation::stream::{Action, Event, OutputOp};
use sttpipe_dictation::tokens::Token;

pub enum Message {
    Ops {
        ops: Vec<OutputOp>,
        session: u64,
    },
    Event(Event),
    Tick {
        at_sample: i64,
        session: u64,
    },
    Token {
        token: Token,
        at_sample: i64,
        session: u64,
    },
    Tentative {
        text: String,
        at_sample: i64,
        session: u64,
    },
    Command {
        name: String,
        args: JsonValue,
        session: u64,
    },
    JobDone {
        job: Job,
        result: JobResult,
    },
    PluginMessage {
        from: String,
        message: JsonValue,
        session: u64,
    },
    Barrier {
        signal: std::sync::Arc<BarrierSignal>,
    },
    Shutdown,
}

pub trait ActionSink: Send + Sync {
    fn apply(&self, actions: Vec<Action>);
    /// Applies actions returned while handling a message from `session`.
    /// Transports that track session generations override this to drop stale
    /// actions; simple test sinks can keep the default.
    fn apply_for_session(&self, _session: u64, actions: Vec<Action>) {
        self.apply(actions);
    }
    fn fatal(&self, message: String);
}
