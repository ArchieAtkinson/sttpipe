use serde_json::{Map, Value};

use crate::stream::{Action, ErrorSource, OutputOp};

use super::*;

impl Daemon {
    pub fn apply_actions(&self, actions: Vec<Action>) {
        self.apply_actions_with_session(None, actions);
    }

    /// Applies plugin actions only when they belong to the current session.
    pub fn apply_actions_for_session(&self, session: u64, actions: Vec<Action>) {
        self.apply_actions_with_session(Some(session), actions);
    }

    fn apply_actions_with_session(&self, session: Option<u64>, actions: Vec<Action>) {
        let controls: Vec<ControlAction> = {
            let mut inner = self.lock();
            if inner.closed {
                return;
            }
            if let Some(session) = session {
                if session != inner.session_generation {
                    return;
                }
            }
            if let Err((message, source)) = inner.apply_actions_inner(actions) {
                inner.fail_inner(&message, source, true);
            }
            inner.take_control_actions()
        };
        for control in controls {
            self.dispatch_control_action(control);
        }
    }

    pub fn fatal_plugin_failure(&self, message: String) {
        let (was_recording, _) = {
            let mut inner = self.lock();
            let was = inner.state == RECORDING;
            inner.fail_inner(&message, ErrorSource::Plugin, true);
            (was, ())
        };
        if was_recording {
            self.engine().cancel_session();
        }
    }
}

impl Inner {
    pub(crate) fn apply_actions_inner(
        &mut self,
        actions: Vec<Action>,
    ) -> Result<(), (String, ErrorSource)> {
        for action in actions {
            self.apply_action_inner(action)?;
        }
        Ok(())
    }

    fn apply_action_inner(&mut self, action: Action) -> Result<(), (String, ErrorSource)> {
        match action {
            Action::Append { text } => {
                if self.state == IDLE {
                    if !text.is_empty() {
                        self.emit_append(None, &text);
                    }
                } else {
                    let open = self
                        .segment
                        .as_ref()
                        .map(|segment| !segment.output.closed())
                        .unwrap_or(false);
                    if !open {
                        (self.log)("plugin append action ignored: no open segment");
                    } else {
                        self.emit_token_text_direct(&text);
                    }
                }
            }
            Action::Remove { count } => {
                self.apply_remove_replace("remove", count, None)?;
            }
            Action::Replace { count, text } => {
                self.apply_remove_replace("replace", count, Some(&text))?;
            }
            Action::Trigger { command, args } => {
                self.apply_trigger(&command, &args)?;
            }
            Action::Command { name, args } => {
                self.dispatch_command(&name, args);
            }
            Action::Event {
                name,
                data,
                at_sample,
            } => {
                if let Some(at) = at_sample {
                    if self.state == IDLE {
                        (self.log)(&format!(
                            "plugin event {:?} ignored: no active session",
                            name
                        ));
                        return Ok(());
                    }
                    if at < self.last_event_sample {
                        (self.log)(&format!(
                            "plugin event {:?} ignored: stale sample {}",
                            name, at
                        ));
                        return Ok(());
                    }
                    self.emit_event(&name, at, data);
                } else {
                    let at = self.sample;
                    self.emit_event(&name, at, data);
                }
            }
            Action::Boundary {
                paragraph_end,
                next_tag,
                after,
            } => {
                if self.state != RECORDING || self.stopping || self.segment.is_none() {
                    (self.log)("plugin boundary action ignored: not recording");
                    return Ok(());
                }
                let at = self.sample;
                let target = match next_tag {
                    Some(name) if !name.is_empty() => Some(Tag::new(name)),
                    Some(_) => {
                        (self.log)("plugin boundary action ignored: empty tag");
                        return Ok(());
                    }
                    None => self.tag.clone(),
                };
                self.boundaries.push_back(Boundary {
                    at_sample: at,
                    next_tag: target,
                    paragraph_end,
                    after,
                });
            }
        }
        Ok(())
    }

    fn apply_remove_replace(
        &mut self,
        kind: &str,
        count: usize,
        text: Option<&str>,
    ) -> Result<(), (String, ErrorSource)> {
        let open = self
            .segment
            .as_ref()
            .map(|segment| !segment.output.closed())
            .unwrap_or(false);
        if !open {
            (self.log)(&format!("plugin {kind} action ignored: no open segment"));
            return Ok(());
        }
        let id = self.segment.as_ref().unwrap().id;
        let result = {
            let segment = self.segment.as_mut().unwrap();
            if kind == "remove" {
                segment.output.remove(count)
            } else {
                segment.output.replace(count, text.unwrap())
            }
        };
        match result {
            Ok((delete, retype)) => {
                if delete > 0 {
                    self.sink.output(OutputOp::Replace {
                        segment: id,
                        count: delete,
                        text: retype,
                    });
                } else if !retype.is_empty() {
                    self.push_output(id, &retype);
                }
            }
            Err(error) => {
                (self.log)(&format!("plugin {kind} action ignored: {error}"));
            }
        }
        Ok(())
    }

    fn apply_trigger(
        &mut self,
        command: &str,
        args: &Map<String, Value>,
    ) -> Result<(), (String, ErrorSource)> {
        match command {
            "tag" => {
                let name = match args.get("name") {
                    Some(Value::String(name)) => name.clone(),
                    Some(Value::Null) | None => String::new(),
                    Some(other) => other.to_string(),
                };
                if name.is_empty() {
                    (self.log)("plugin trigger tag ignored: empty tag");
                    return Ok(());
                }
                self.tag_inner(&name)?;
            }
            "session-toggle" => {
                self.pending_controls.push_back(Control::SessionToggle);
            }
            "output_mode" => {
                if let Err(message) = self.set_output_mode(args) {
                    (self.log)(&format!("plugin trigger output_mode ignored: {message}"));
                }
            }
            other if other.starts_with("draft.") => {
                if let Err(error) = self.apply_draft_command(other, args) {
                    (self.log)(&format!("plugin trigger draft command ignored: {error}"));
                }
            }
            other => {
                (self.log)(&format!("unknown plugin trigger command: {:?}", other));
            }
        }
        Ok(())
    }
}
