    use super::*;
    use crate::tokens::SttToken;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::time::Duration;

    const WORKER: &str = r#"
import base64, json, sys
print(json.dumps({"event": "ready"}), flush=True)
segment = None
seen = 0
for line in sys.stdin:
    cmd = json.loads(line)
    if cmd["cmd"] == "begin":
        segment = cmd["segment"]
        seen = 0
        print(json.dumps({"event": "ready"}), flush=True)
    elif cmd["cmd"] == "audio":
        seen += len(base64.b64decode(cmd["pcm"])) // 4
        print(json.dumps({"event": "update", "segment": segment,
                          "committed": "x" * seen, "tentative": "?",
                          "tokens": [{"text": "x", "t0_ms": 0, "t1_ms": 100}]}), flush=True)
    elif cmd["cmd"] == "end":
        print(json.dumps({"event": "final", "segment": segment,
                          "text": "x" * seen + ".",
                          "tokens": [{"text": "done", "t0_ms": 100, "t1_ms": 200}]}), flush=True)
    elif cmd["cmd"] == "shutdown":
        break
"#;

    const WORKER_NO_TOKENS: &str = r#"
import base64, json, sys
print(json.dumps({"event": "ready"}), flush=True)
segment = None
for line in sys.stdin:
    cmd = json.loads(line)
    if cmd["cmd"] == "begin":
        segment = cmd["segment"]
    elif cmd["cmd"] == "audio":
        print(json.dumps({"event": "update", "segment": segment,
                          "committed": "a", "tentative": ""}), flush=True)
    elif cmd["cmd"] == "end":
        print(json.dumps({"event": "final", "segment": segment,
                          "text": "a"}), flush=True)
    elif cmd["cmd"] == "shutdown":
        break
"#;

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    struct TempScript {
        dir: PathBuf,
        path: PathBuf,
    }

    impl TempScript {
        fn new(name: &str, source: &str) -> Self {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!(
                "sttpipe-test-{}-{}",
                std::process::id(),
                n
            ));
            fs::create_dir_all(&dir).unwrap();
            let path = dir.join(name);
            fs::write(&path, source).unwrap();
            Self { dir, path }
        }

        fn command(&self) -> Vec<String> {
            vec![
                "python3".to_string(),
                self.path.to_string_lossy().into_owned(),
            ]
        }
    }

    impl Drop for TempScript {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn no_log() -> Arc<dyn Fn(&str) + Send + Sync> {
        Arc::new(|_| {})
    }

    #[test]
    fn stt_process_roundtrip_and_base64_audio() {
        let script = TempScript::new("worker.py", WORKER);
        let updates: Arc<Mutex<Vec<(u64, String, String, Vec<SttToken>)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let finals: Arc<Mutex<Vec<(u64, String, Vec<SttToken>)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        let callbacks = SttCallbacks {
            on_update: {
                let updates = updates.clone();
                Arc::new(move |segment, committed, tentative, tokens| {
                    updates
                        .lock()
                        .unwrap()
                        .push((segment, committed, tentative, tokens));
                })
            },
            on_final: {
                let finals = finals.clone();
                let done_tx = done_tx.clone();
                Arc::new(move |segment, text, tokens| {
                    finals.lock().unwrap().push((segment, text, tokens));
                    let _ = done_tx.send(());
                })
            },
            on_error: {
                let errors = errors.clone();
                Arc::new(move |message| errors.lock().unwrap().push(message))
            },
            on_ready: Some({
                let ready_tx = ready_tx.clone();
                Arc::new(move || {
                    let _ = ready_tx.send(());
                })
            }),
        };

        let mut worker = SttProcess::new(script.command(), no_log());
        worker.start(callbacks).unwrap();
        assert!(ready_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        worker.begin(
            3,
            json!({"mode": "cache_aware", "att_right": 6}),
        );
        worker.feed(3, &vec![0u8; 4 * 3]);
        worker.feed(3, &vec![0u8; 4 * 2]);
        worker.end(3);
        assert!(done_rx.recv_timeout(Duration::from_secs(3)).is_ok());
        assert!(errors.lock().unwrap().is_empty());
        let updates = updates.lock().unwrap();
        assert_eq!(
            updates.last(),
            Some(&(
                3,
                "xxxxx".to_string(),
                "?".to_string(),
                vec![SttToken {
                    text: "x".to_string(),
                    t0_ms: Some(0),
                    t1_ms: Some(100),
                }]
            ))
        );
        assert_eq!(
            *finals.lock().unwrap(),
            vec![(
                3,
                "xxxxx.".to_string(),
                vec![SttToken {
                    text: "done".to_string(),
                    t0_ms: Some(100),
                    t1_ms: Some(200),
                }]
            )]
        );
        worker.close();
        assert!(!worker.started());
    }

    #[test]
    fn missing_tokens_yields_empty_list() {
        let script = TempScript::new("worker.py", WORKER_NO_TOKENS);
        let updates: Arc<Mutex<Vec<(u64, String, String, Vec<SttToken>)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let finals: Arc<Mutex<Vec<(u64, String, Vec<SttToken>)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let errors: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();

        let callbacks = SttCallbacks {
            on_update: {
                let updates = updates.clone();
                Arc::new(move |segment, committed, tentative, tokens| {
                    updates
                        .lock()
                        .unwrap()
                        .push((segment, committed, tentative, tokens));
                })
            },
            on_final: {
                let finals = finals.clone();
                let done_tx = done_tx.clone();
                Arc::new(move |segment, text, tokens| {
                    finals.lock().unwrap().push((segment, text, tokens));
                    let _ = done_tx.send(());
                })
            },
            on_error: {
                let errors = errors.clone();
                Arc::new(move |message| errors.lock().unwrap().push(message))
            },
            on_ready: Some({
                let ready_tx = ready_tx.clone();
                Arc::new(move || {
                    let _ = ready_tx.send(());
                })
            }),
        };

        let mut worker = SttProcess::new(script.command(), no_log());
        worker.start(callbacks).unwrap();
        assert!(ready_rx.recv_timeout(Duration::from_secs(2)).is_ok());
        worker.begin(1, json!({"mode": "cache_aware", "att_right": 6}));
        worker.feed(1, &vec![0u8; 4 * 2]);
        worker.end(1);
        assert!(done_rx.recv_timeout(Duration::from_secs(3)).is_ok());
        assert!(errors.lock().unwrap().is_empty());
        assert_eq!(
            *updates.lock().unwrap(),
            vec![(1, "a".to_string(), "".to_string(), vec![])]
        );
        assert_eq!(
            *finals.lock().unwrap(),
            vec![(1, "a".to_string(), vec![])]
        );
        worker.close();
    }

    fn error_callbacks(
        errors: Arc<Mutex<Vec<String>>>,
    ) -> (SttCallbacks, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel();
        let callbacks = SttCallbacks {
            on_update: Arc::new(|_, _, _, _| {}),
            on_final: Arc::new(|_, _, _| {}),
            on_error: {
                let tx = tx.clone();
                Arc::new(move |message| {
                    let _ = tx.send(message.clone());
                    errors.lock().unwrap().push(message);
                })
            },
            on_ready: None,
        };
        (callbacks, rx)
    }

    #[test]
    fn non_json_line_reports_bad_stt_event_once() {
        let script = TempScript::new("worker.py", "import sys\nprint('not json', flush=True)\nsys.stdin.read()\n");
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (callbacks, rx) = error_callbacks(errors.clone());
        let mut worker = SttProcess::new(script.command(), no_log());
        worker.start(callbacks).unwrap();
        let message = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(message.contains("bad stt event"), "message: {message}");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(errors.lock().unwrap().len(), 1);
        worker.close();
    }

    #[test]
    fn non_object_json_line_reports_bad_stt_event_once() {
        let script = TempScript::new(
            "worker.py",
            "import sys\nprint('[1, 2]', flush=True)\nsys.stdin.read()\n",
        );
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (callbacks, rx) = error_callbacks(errors.clone());
        let mut worker = SttProcess::new(script.command(), no_log());
        worker.start(callbacks).unwrap();
        let message = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(message.contains("bad stt event"), "message: {message}");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(errors.lock().unwrap().len(), 1);
        worker.close();
    }

    #[test]
    fn exit_without_shutdown_reports_worker_exited() {
        let script = TempScript::new("worker.py", "pass\n");
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (callbacks, rx) = error_callbacks(errors.clone());
        let mut worker = SttProcess::new(script.command(), no_log());
        worker.start(callbacks).unwrap();
        let message = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(message, "stt worker exited");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(errors.lock().unwrap().len(), 1);
        worker.close();
    }

    #[test]
    fn error_event_without_message_uses_default() {
        let script = TempScript::new(
            "worker.py",
            "import sys\nprint('{\"event\": \"error\"}', flush=True)\nsys.stdin.read()\n",
        );
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (callbacks, rx) = error_callbacks(errors.clone());
        let mut worker = SttProcess::new(script.command(), no_log());
        worker.start(callbacks).unwrap();
        let message = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(message, "stt worker error");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(errors.lock().unwrap().len(), 1);
        worker.close();
    }
