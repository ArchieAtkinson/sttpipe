use std::sync::{Arc, Weak};

use serde_json::{json, Map, Value};

use super::*;

impl ControlQueue {
    pub(crate) fn enqueue(&self, action: ControlAction) -> Result<(), String> {
        let sender = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        match sender.as_ref() {
            Some(sender) => sender
                .send(action)
                .map_err(|_| "control queue is closed".to_string()),
            None => Err("control queue is closed".to_string()),
        }
    }
}

impl Daemon {
    pub(crate) fn spawn_control_queue(weak: Weak<Daemon>) -> std::io::Result<ControlQueue> {
        let (sender, receiver) = std::sync::mpsc::channel::<ControlAction>();
        let handle = std::thread::Builder::new()
            .name("sttpipe-control".to_string())
            .spawn(move || {
                while let Ok(action) = receiver.recv() {
                    let Some(daemon) = weak.upgrade() else {
                        break;
                    };
                    match action {
                        ControlAction::Start(generation) => {
                            daemon.start_session_if_idle(generation);
                        }
                        ControlAction::Stop(generation) => {
                            daemon.stop_session_if_recording(generation);
                        }
                    }
                }
            })?;
        Ok(ControlQueue {
            sender: std::sync::Mutex::new(Some(sender)),
            handle: std::sync::Mutex::new(Some(handle)),
        })
    }

    pub fn dispatch_control_action(&self, action: ControlAction) {
        match action {
            ControlAction::Stop(generation) => {
                // Stopping does not wait on plugin workers, so it runs
                // synchronously on the returning worker.
                self.stop_session_if_recording(generation);
            }
            ControlAction::Start(generation) => {
                let Some(queue) = self.control.get() else {
                    let inner = self.lock();
                    (inner.log)(
                        "plugin session-toggle start ignored: control queue is not available",
                    );
                    return;
                };
                if let Err(error) = queue.enqueue(ControlAction::Start(generation)) {
                    let inner = self.lock();
                    (inner.log)(&format!("plugin session-toggle start ignored: {error}"));
                }
            }
        }
    }

    pub(crate) fn finish_session_start(&self) {
        loop {
            let next = {
                let mut inner = self.lock();
                if inner.closed {
                    inner.startup_pending = false;
                    inner.deferred_events.clear();
                    None
                } else if let Some(event) = inner.deferred_events.pop_front() {
                    Some(event)
                } else {
                    inner.startup_pending = false;
                    None
                }
            };
            match next {
                Some(event) => self.handle_engine_event_mode(event, true),
                None => break,
            }
        }
    }

    pub fn prepare(&self) {
        let result = self.engine().ensure_stt();
        if let Err(error) = result {
            let inner = self.lock();
            (inner.log)(&format!("stt worker failed to start: {error}"));
        }
    }

    pub fn close(&self) {
        let engine = {
            let mut inner = self.lock();
            inner.closed = true;
            inner.startup_pending = false;
            inner.deferred_events.clear();
            inner.pending_controls.clear();
            self.engine()
        };
        if let Some(queue) = self.control.get() {
            let sender = queue
                .sender
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            drop(sender);
            let is_control_thread = std::thread::current().name() == Some("sttpipe-control");
            if !is_control_thread {
                let handle = queue
                    .handle
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take();
                if let Some(handle) = handle {
                    let _ = handle.join();
                }
            }
        }
        engine.close();
    }

    pub fn set_broadcaster(&self, hub: Arc<dyn TokenPublisher>) {
        self.lock().hub = Some(hub);
    }

    pub(crate) fn start_session_if_idle(&self, expected_generation: u64) -> Value {
        let should_start = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            if inner.state != IDLE || inner.session_generation != expected_generation {
                (inner.log)("plugin session-toggle start ignored: session changed");
                return inner.reply(true, None, Map::new());
            }
            inner.prepare_start();
            true
        };
        if should_start {
            self.do_start_session()
        } else {
            let inner = self.lock();
            inner.reply(true, None, Map::new())
        }
    }

    pub(crate) fn stop_session_if_recording(&self, expected_generation: u64) -> Value {
        let should_stop = {
            let mut inner = self.lock();
            if inner.closed {
                return inner.reply(false, Some("daemon is closed"), Map::new());
            }
            if inner.state != RECORDING
                || inner.stopping
                || inner.session_generation != expected_generation
            {
                return inner.reply(true, None, Map::new());
            }
            inner.begin_stopping();
            true
        };
        if should_stop {
            self.do_stop_session()
        } else {
            let inner = self.lock();
            inner.reply(true, None, Map::new())
        }
    }

    pub(crate) fn do_start_session(&self) -> Value {
        let result = self.engine().start_session();
        match result {
            Ok(()) => {
                let closed = {
                    let inner = self.lock();
                    inner.closed
                };
                if closed {
                    self.engine().cancel_session();
                    let mut inner = self.lock();
                    inner.startup_pending = false;
                    inner.deferred_events.clear();
                    return inner.reply(false, Some("daemon is closed"), Map::new());
                }
                let sink = {
                    let inner = self.lock();
                    inner.sink.clone()
                };
                if !sink.flush_plugin_events() {
                    let inner = self.lock();
                    (inner.log)("plugin session-start actions timed out");
                }
                let closed = {
                    let inner = self.lock();
                    inner.closed
                };
                if closed {
                    let mut inner = self.lock();
                    inner.startup_pending = false;
                    inner.deferred_events.clear();
                    return inner.reply(false, Some("daemon is closed"), Map::new());
                }
                self.finish_session_start();
                let inner = self.lock();
                if inner.closed {
                    inner.reply(false, Some("daemon is closed"), Map::new())
                } else {
                    inner.reply(true, None, Map::new())
                }
            }
            Err(error) => {
                let inner = self.lock();
                inner.reply(false, Some(&error.message), Map::new())
            }
        }
    }

    pub(crate) fn do_stop_session(&self) -> Value {
        self.engine().stop_session();
        let inner = self.lock();
        inner.reply(true, None, Map::new())
    }
}

impl Inner {
    pub(crate) fn prepare_start(&mut self) {
        self.segment = None;
        self.boundaries.clear();
        self.final_tokens.clear();
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        self.stopping = false;
        self.stop_at = None;
        self.sample = 0;
        self.last_level_sample = 0;
        self.last_activity_sample = 0;
        self.input_level = 0.0;
        self.buffering = false;
        self.pending_output = None;
        self.startup_pending = false;
        self.deferred_events.clear();
    }

    pub(crate) fn on_recording(&mut self) {
        self.session_generation = self.session_generation.wrapping_add(1);
        self.last_event_sample = 0;
        self.session_draft_finalized = 0;
        self.startup_pending = true;
        self.deferred_events.clear();
        self.state = RECORDING.to_string();
        self.stopping = false;
        self.stop_at = None;
        self.sample = 0;
        self.last_level_sample = 0;
        self.last_activity_sample = 0;
        self.input_level = 0.0;
        self.boundaries.clear();
        self.final_tokens.clear();
        self.committed.clear();
        self.tentative.clear();
        self.final_text = None;
        self.final_timings.clear();
        self.final_revised = false;
        self.buffering = false;
        self.pending_output = None;
        self.display.clear_all();
        self.error = None;
        let id = self.next_segment_id;
        self.next_segment_id += 1;
        let tag = self.tag.clone();
        self.segment = Some(Segment {
            id,
            tag: tag.clone(),
            start_sample: 0,
            output: SegmentOutput::new(tag.clone(), self.formatter.clone()),
            buffered: Vec::new(),
            transformer_touched: false,
        });
        self.publish_status();
        let data = value_map(vec![("tag", tag_value(&tag))]);
        self.emit_event("session_start", 0, data);
        let data = value_map(vec![("action", json!("start"))]);
        self.emit_event("session_toggle", 0, data);
        (self.log)(&format!("session started tag={}", tag_label(&tag)));
    }

    pub(crate) fn begin_stopping(&mut self) {
        self.stopping = true;
        self.input_level = 0.0;
        let at = self.sample;
        self.publish_status();
        let data = value_map(vec![("action", json!("stop"))]);
        self.emit_event("session_toggle", at, data);
        self.stop_at = Some(at);
        (self.log)("session stop requested");
    }

    pub(crate) fn take_control_actions(&mut self) -> Vec<ControlAction> {
        let generation = self.session_generation;
        let action = if self.state == IDLE {
            Some(ControlAction::Start(generation))
        } else if self.state == RECORDING && !self.stopping {
            Some(ControlAction::Stop(generation))
        } else {
            None
        };
        let had_controls = !self.pending_controls.is_empty();
        self.pending_controls.clear();
        match (had_controls, action) {
            (true, Some(action)) => vec![action],
            _ => Vec::new(),
        }
    }
}
