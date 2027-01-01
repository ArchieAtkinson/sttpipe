use crate::stream::{Action, Transformer};
use crate::tokens::Token;
use std::sync::Arc;

pub struct TextPipeline {
    plugins: Vec<(u64, Box<dyn Transformer>)>,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl TextPipeline {
    pub fn new(plugins: Vec<Box<dyn Transformer>>, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        let mut active = Vec::with_capacity(plugins.len());
        for (index, plugin) in plugins.into_iter().enumerate() {
            active.push((index as u64, plugin));
        }
        Self {
            plugins: active,
            log,
        }
    }

    #[cfg(test)]
    pub fn active_len(&self) -> usize {
        self.plugins.len()
    }

    fn position(&self, id: u64) -> Option<usize> {
        self.plugins
            .iter()
            .position(|(plugin_id, _)| *plugin_id == id)
    }

    fn disable(&mut self, id: u64, err: &str) {
        let Some(index) = self.position(id) else {
            return;
        };
        let name = self.plugins[index].1.name().to_string();
        self.plugins.remove(index);
        (self.log)(&format!("text plugin {name} disabled: {err}"));
    }

    fn run_feed(&mut self, ids: &[u64], tokens: Vec<Token>) -> (Vec<Token>, Vec<Action>) {
        let mut current = tokens;
        let mut actions: Vec<Action> = Vec::new();
        for &id in ids {
            if self.position(id).is_none() {
                continue;
            }
            let mut produced_tokens: Vec<Token> = Vec::new();
            let mut produced_actions: Vec<Action> = Vec::new();
            let mut failed: Option<String> = None;
            for token in &current {
                let index = match self.position(id) {
                    Some(index) => index,
                    None => break,
                };
                match self.plugins[index].1.feed(token.clone()) {
                    Ok(result) => {
                        produced_tokens.extend(result.tokens);
                        produced_actions.extend(result.actions);
                    }
                    Err(err) => {
                        failed = Some(err);
                        break;
                    }
                }
            }
            if let Some(err) = failed {
                self.disable(id, &err);
                continue;
            }
            current = produced_tokens;
            actions.extend(produced_actions);
        }
        (current, actions)
    }

    pub fn feed(&mut self, token: Token) -> (Vec<Token>, Vec<Action>) {
        let ids: Vec<u64> = self.plugins.iter().map(|(id, _)| *id).collect();
        self.run_feed(&ids, vec![token])
    }

    pub fn flush(&mut self) -> (Vec<Token>, Vec<Action>) {
        let snapshot: Vec<u64> = self.plugins.iter().map(|(id, _)| *id).collect();
        let mut tokens: Vec<Token> = Vec::new();
        let mut actions: Vec<Action> = Vec::new();
        for (index, &id) in snapshot.iter().enumerate() {
            let Some(position) = self.position(id) else {
                continue;
            };
            let result = self.plugins[position].1.flush();
            match result {
                Ok(result) => {
                    let downstream: Vec<u64> = snapshot[index + 1..]
                        .iter()
                        .copied()
                        .filter(|downstream_id| self.position(*downstream_id).is_some())
                        .collect();
                    let (out_tokens, out_actions) = self.run_feed(&downstream, result.tokens);
                    tokens.extend(out_tokens);
                    actions.extend(result.actions);
                    actions.extend(out_actions);
                }
                Err(err) => {
                    self.disable(id, &err);
                }
            }
        }
        (tokens, actions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::{Action, TransformResult, Transformer};
    use crate::tag::Tag;
    use crate::tokens::Token;
    use serde_json::Map;
    use std::sync::{Arc, Mutex};

    fn tok(text: &str) -> Token {
        Token {
            text: text.to_string(),
            segment: 0,
            tag: Some(Tag::prose()),
            t0_sample: Some(0),
            t1_sample: Some(100),
        }
    }

    struct Upper;
    impl Transformer for Upper {
        fn name(&self) -> &str {
            "Upper"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            Ok(TransformResult {
                tokens: vec![Token {
                    text: token.text.to_uppercase(),
                    ..token
                }],
                actions: vec![],
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    struct HoldFirst {
        held: Option<Token>,
    }
    impl HoldFirst {
        fn new() -> Self {
            Self { held: None }
        }
    }
    impl Transformer for HoldFirst {
        fn name(&self) -> &str {
            "HoldFirst"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            if self.held.is_none() {
                self.held = Some(token);
                return Ok(TransformResult::default());
            }
            let out = vec![self.held.take().unwrap(), token];
            Ok(TransformResult {
                tokens: out,
                actions: vec![],
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            match self.held.take() {
                Some(held) => Ok(TransformResult {
                    tokens: vec![held],
                    actions: vec![],
                }),
                None => Ok(TransformResult::default()),
            }
        }
    }

    struct DropAndAct;
    impl Transformer for DropAndAct {
        fn name(&self) -> &str {
            "DropAndAct"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            if token.text.trim() == "marker" {
                return Ok(TransformResult {
                    tokens: vec![],
                    actions: vec![Action::Trigger {
                        command: "session-toggle".to_string(),
                        args: Map::new(),
                    }],
                });
            }
            Ok(TransformResult {
                tokens: vec![token],
                actions: vec![],
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Ok(TransformResult::default())
        }
    }

    struct Broken;
    impl Transformer for Broken {
        fn name(&self) -> &str {
            "Broken"
        }
        fn feed(&mut self, _token: Token) -> Result<TransformResult, String> {
            Err("boom".to_string())
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Err("boom".to_string())
        }
    }

    fn no_log() -> Arc<dyn Fn(&str) + Send + Sync> {
        Arc::new(|_: &str| {})
    }

    #[test]
    fn pipeline_transforms_in_order() {
        let mut pipe =
            TextPipeline::new(vec![Box::new(Upper), Box::new(HoldFirst::new())], no_log());
        let (tokens, actions) = pipe.feed(tok("a"));
        assert!(tokens.is_empty());
        assert!(actions.is_empty());
        let (tokens, actions) = pipe.feed(tok("b"));
        let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["A", "B"]);
        assert!(actions.is_empty());
    }

    #[test]
    fn pipeline_flush_releases_held_token() {
        let mut pipe = TextPipeline::new(vec![Box::new(HoldFirst::new())], no_log());
        let (tokens, actions) = pipe.feed(tok("a"));
        assert!(tokens.is_empty());
        assert!(actions.is_empty());
        let (tokens, actions) = pipe.flush();
        let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["a"]);
        assert!(actions.is_empty());
    }

    #[test]
    fn pipeline_collects_actions_and_drops_tokens() {
        let mut pipe = TextPipeline::new(vec![Box::new(DropAndAct)], no_log());
        let (tokens, actions) = pipe.feed(tok("marker "));
        assert!(tokens.is_empty());
        assert_eq!(
            actions,
            vec![Action::Trigger {
                command: "session-toggle".to_string(),
                args: Map::new(),
            }]
        );
    }

    #[test]
    fn pipeline_disables_failing_plugin_and_passes_tokens() {
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = logs.clone();
        let log: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| {
            captured.lock().unwrap().push(line.to_string());
        });
        let mut pipe = TextPipeline::new(vec![Box::new(Broken), Box::new(Upper)], log);
        let (tokens, _) = pipe.feed(tok("a"));
        let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["A"]);
        assert_eq!(pipe.active_len(), 1);
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("boom")));
        let (tokens, _) = pipe.feed(tok("b"));
        let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["B"]);
    }

    #[test]
    fn pipeline_flush_feeds_returned_tokens_downstream() {
        let mut pipe =
            TextPipeline::new(vec![Box::new(HoldFirst::new()), Box::new(Upper)], no_log());
        let _ = pipe.feed(tok("a"));
        let (tokens, _) = pipe.flush();
        let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["A"]);
    }

    struct FailOnFlush;
    impl Transformer for FailOnFlush {
        fn name(&self) -> &str {
            "FailOnFlush"
        }
        fn feed(&mut self, token: Token) -> Result<TransformResult, String> {
            Ok(TransformResult {
                tokens: vec![token],
                actions: vec![],
            })
        }
        fn flush(&mut self) -> Result<TransformResult, String> {
            Err("flush boom".to_string())
        }
    }

    #[test]
    fn pipeline_flush_disables_failing_plugin_and_passes_downstream() {
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = logs.clone();
        let log: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line: &str| {
            captured.lock().unwrap().push(line.to_string());
        });
        let mut pipe = TextPipeline::new(vec![Box::new(FailOnFlush), Box::new(Upper)], log);
        let (tokens, _) = pipe.feed(tok("a"));
        let texts: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["A"]);
        let _ = pipe.flush();
        assert_eq!(pipe.active_len(), 1);
        assert!(logs
            .lock()
            .unwrap()
            .iter()
            .any(|line| line == "text plugin FailOnFlush disabled: flush boom"));
    }
}
