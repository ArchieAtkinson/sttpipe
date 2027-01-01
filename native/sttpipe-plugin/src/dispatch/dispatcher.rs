use super::consumer::{ConsumerWorker, LuaConsumer};
use super::queue::{BarrierSignal, CLOSE_WAIT, SHUTDOWN_WAIT};
use super::{ActionSink, Message};
use crate::host::LogFn;
use serde_json::Value as JsonValue;
use std::sync::Arc;
use std::time::{Duration, Instant};
use sttpipe_dictation::stream::{CoreSink, Event, OutputOp};

pub struct Dispatcher {
    workers: Vec<ConsumerWorker>,
    session: Arc<std::sync::atomic::AtomicU64>,
}

impl Dispatcher {
    pub fn new(workers: Vec<LuaConsumer>, actions: Arc<dyn ActionSink>, log: LogFn) -> Self {
        let session = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let workers = workers
            .into_iter()
            .map(|consumer| ConsumerWorker::spawn(consumer, actions.clone(), log.clone()))
            .collect();
        Self { workers, session }
    }

    pub fn command(&self, name: &str, args: JsonValue) {
        use std::sync::atomic::Ordering;
        let session = self.session.load(Ordering::SeqCst);
        for worker in &self.workers {
            if !worker.accepts_command(name) {
                continue;
            }
            worker.queue.enqueue(Message::Command {
                name: name.to_string(),
                args: args.clone(),
                session,
            });
        }
    }

    /// Waits up to `timeout` for all queued and in-flight work to finish.
    pub fn drain(&self, timeout: Duration) -> bool {
        let now = Instant::now();
        let deadline = now
            .checked_add(timeout)
            .unwrap_or_else(|| now + Duration::from_secs(365 * 24 * 3600));
        for worker in &self.workers {
            if !worker.queue.wait_idle(deadline, &worker.shared) {
                return false;
            }
        }
        true
    }

    /// Waits until every consumer worker has processed messages queued before
    /// this call, including any stdout actions they returned.
    pub fn flush_plugin_events(&self) -> bool {
        if self.workers.is_empty() {
            return true;
        }
        let signal = Arc::new(BarrierSignal::new(self.workers.len()));
        for worker in &self.workers {
            worker.queue.enqueue(Message::Barrier {
                signal: Arc::clone(&signal),
            });
        }
        signal.wait(CLOSE_WAIT)
    }

    pub fn close(&self) {
        self.close_with_timeout(CLOSE_WAIT);
    }

    fn close_with_timeout(&self, drain_wait: Duration) {
        // Bound the wait for queued work and in-flight spawned jobs so their
        // JobDone/on_job results are not dropped before shutdown.
        let drained = self.drain(drain_wait);
        if !drained {
            for worker in &self.workers {
                worker.shared.cancel();
            }
        }
        for worker in &self.workers {
            worker.queue.enqueue(Message::Shutdown);
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        if !drained {
            for worker in &self.workers {
                let _ = worker.shared.wait_no_jobs(deadline);
            }
        }
        for worker in &self.workers {
            if worker.finished.wait_until(deadline) {
                let handle = worker.handle.lock().unwrap().take();
                if let Some(handle) = handle {
                    let _ = handle.join();
                }
            }
        }
    }
}

impl CoreSink for Dispatcher {
    fn output(&self, op: OutputOp) {
        use std::sync::atomic::Ordering;
        match op {
            OutputOp::Command { name, args } => self.command(&name, args),
            other => {
                let session = self.session.load(Ordering::SeqCst);
                for worker in &self.workers {
                    worker.queue.enqueue(Message::Ops {
                        ops: vec![other.clone()],
                        session,
                    });
                }
            }
        }
    }

    fn event(&self, event: Event) {
        use std::sync::atomic::Ordering;
        self.session.store(event.session, Ordering::SeqCst);
        for worker in &self.workers {
            if worker.accepts_event(&event.name) {
                worker.queue.enqueue(Message::Event(event.clone()));
            }
        }
    }

    fn tick(&self, at_sample: i64) {
        use std::sync::atomic::Ordering;
        let session = self.session.load(Ordering::SeqCst);
        for worker in &self.workers {
            if worker.accepts_tick() {
                worker.queue.enqueue(Message::Tick { at_sample, session });
            }
        }
    }

    fn token(&self, token: &sttpipe_dictation::tokens::Token, at_sample: i64) {
        use std::sync::atomic::Ordering;
        let session = self.session.load(Ordering::SeqCst);
        for worker in &self.workers {
            if worker.accepts_token() {
                worker.queue.enqueue(Message::Token {
                    token: token.clone(),
                    at_sample,
                    session,
                });
            }
        }
    }

    fn tentative(&self, text: &str, at_sample: i64) {
        use std::sync::atomic::Ordering;
        let session = self.session.load(Ordering::SeqCst);
        for worker in &self.workers {
            if worker.accepts_tentative() {
                worker.queue.enqueue(Message::Tentative {
                    text: text.to_string(),
                    at_sample,
                    session,
                });
            }
        }
    }

    fn flush_plugin_events(&self) -> bool {
        Dispatcher::flush_plugin_events(self)
    }
}

#[cfg(test)]
#[path = "dispatcher_tests.rs"]
mod tests;
