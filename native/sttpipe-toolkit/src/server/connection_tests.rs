    use super::*;
    use crate::formatting::Tag;
    use crate::server::send_command;
    use crate::stream::{Event, OutputOp};
    use crate::tokens::Token;
    use serde_json::{json, Map, Value};
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_dir() -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "sttpipe-server-test-{}-{}",
            std::process::id(),
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    type Handler = Arc<dyn Fn(Value) -> Value + Send + Sync>;

    #[derive(Default)]
    struct FakeState {
        state: String,
        current_tag: String,
        calls: Vec<(String, String)>,
    }

    impl FakeState {
        fn new() -> Self {
            Self {
                state: "idle".to_string(),
                current_tag: "prose".to_string(),
                calls: Vec::new(),
            }
        }

        fn reply(&self, extra: Option<(&str, Value)>) -> Value {
            let mut map = Map::new();
            map.insert("ok".to_string(), Value::Bool(true));
            map.insert("state".to_string(), Value::String(self.state.clone()));
            map.insert("tag".to_string(), Value::String(self.current_tag.clone()));
            map.insert("input_level".to_string(), json!(0.0));
            map.insert(
                "display".to_string(),
                json!({"demo.mode": {"type": "badge", "text": "idle"}}),
            );
            if let Some((key, value)) = extra {
                map.insert(key.to_string(), value);
            }
            Value::Object(map)
        }
    }

    fn fake_handler(state: Arc<Mutex<FakeState>>) -> Handler {
        Arc::new(move |request: Value| {
            let mut state = state.lock().unwrap();
            let cmd = request.get("cmd").and_then(Value::as_str);
            match cmd {
                Some("status") => {
                    state.calls.push(("status".to_string(), String::new()));
                    state.reply(None)
                }
                Some("timeline") => {
                    state.calls.push(("timeline".to_string(), String::new()));
                    state.reply(Some((
                        "events",
                        json!([{"name": "tag", "at_sample": 16000, "at_ms": 1000.0, "data": {"name": "thought"}}]),
                    )))
                }
                Some("display") => {
                    state.calls.push(("display".to_string(), String::new()));
                    json!({"ok": true, "items": {"demo.mode": {"type": "badge", "text": "idle"}}})
                }
                Some("session-toggle") => {
                    state.calls.push(("toggle".to_string(), String::new()));
                    state.state = if state.state == "idle" {
                        "recording".to_string()
                    } else {
                        "idle".to_string()
                    };
                    state.reply(None)
                }
                Some("tag") => {
                    let name = request
                        .get("tag")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    state.calls.push(("tag".to_string(), name.clone()));
                    state.current_tag = name;
                    state.reply(None)
                }
                Some("command") => {
                    let name = request
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let args = request
                        .get("args")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    state.calls.push(("command".to_string(), name));
                    state.reply(Some(("args", args)))
                }
                other => {
                    let mut map = Map::new();
                    map.insert("ok".to_string(), Value::Bool(false));
                    map.insert(
                        "error".to_string(),
                        Value::String(format!("unknown command: {}", other.unwrap_or(""))),
                    );
                    Value::Object(map)
                }
            }
        })
    }

    struct Running {
        dir: PathBuf,
        sock: PathBuf,
        server: Arc<Server>,
        broadcaster: Arc<Broadcaster>,
        join: Option<thread::JoinHandle<()>>,
    }

    impl Running {
        fn start(handler: Handler) -> Self {
            Self::start_with(handler, Arc::new(Broadcaster::new()))
        }

        fn start_with(handler: Handler, broadcaster: Arc<Broadcaster>) -> Self {
            Self::start_in(temp_dir(), handler, broadcaster)
        }

        fn start_in(dir: PathBuf, handler: Handler, broadcaster: Arc<Broadcaster>) -> Self {
            let sock = dir.join("vb.sock");
            let server = Arc::new(
                Server::bind_with_broadcaster(&sock, handler, Arc::clone(&broadcaster)).unwrap(),
            );
            let serve = Arc::clone(&server);
            let join = thread::spawn(move || serve.serve_forever());
            Self {
                dir,
                sock,
                server,
                broadcaster,
                join: Some(join),
            }
        }

        fn sock(&self) -> &Path {
            &self.sock
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            self.server.shutdown();
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn send(sock: &Path, command: &str, fields: Map<String, Value>) -> Value {
        send_command(sock, command, Duration::from_secs(2), fields).unwrap()
    }

    fn read_line(reader: &mut BufReader<UnixStream>) -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(!line.trim().is_empty(), "connection closed without a line");
        serde_json::from_str(line.trim()).unwrap()
    }

    fn assert_closed_without_reply(reader: &mut BufReader<UnixStream>) {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => {}
            Ok(_) => panic!("expected closed connection, got reply: {line:?}"),
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            Err(error) => panic!("unexpected read error: {error}"),
        }
    }

    #[test]
    fn roundtrip_control_and_queries() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state.clone()));
        assert_eq!(
            send(running.sock(), "status", Map::new()),
            json!({
                "ok": true,
                "state": "idle",
                "tag": "prose",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
            })
        );
        assert_eq!(
            send(running.sock(), "timeline", Map::new()),
            json!({
                "ok": true,
                "state": "idle",
                "tag": "prose",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
                "events": [{"name": "tag", "at_sample": 16000, "at_ms": 1000.0, "data": {"name": "thought"}}],
            })
        );
        assert_eq!(
            send(running.sock(), "display", Map::new()),
            json!({"ok": true, "items": {"demo.mode": {"type": "badge", "text": "idle"}}})
        );
        assert_eq!(
            send(running.sock(), "session-toggle", Map::new()),
            json!({
                "ok": true,
                "state": "recording",
                "tag": "prose",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
            })
        );
        let mut fields = Map::new();
        fields.insert("tag".to_string(), json!("thought"));
        assert_eq!(
            send(running.sock(), "tag", fields),
            json!({
                "ok": true,
                "state": "recording",
                "tag": "thought",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
            })
        );
        let mut fields = Map::new();
        fields.insert("name".to_string(), json!("end-paragraph"));
        fields.insert("args".to_string(), json!({"force": true}));
        assert_eq!(
            send(running.sock(), "command", fields),
            json!({
                "ok": true,
                "state": "recording",
                "tag": "thought",
                "input_level": 0.0,
                "display": {"demo.mode": {"type": "badge", "text": "idle"}},
                "args": {"force": true},
            })
        );
        assert_eq!(
            state.lock().unwrap().calls,
            vec![
                ("status".to_string(), String::new()),
                ("timeline".to_string(), String::new()),
                ("display".to_string(), String::new()),
                ("toggle".to_string(), String::new()),
                ("tag".to_string(), "thought".to_string()),
                ("command".to_string(), "end-paragraph".to_string()),
            ]
        );
    }

    #[test]
    fn unknown_command() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        assert_eq!(
            send(running.sock(), "bogus", Map::new()),
            json!({"ok": false, "error": "unknown command: bogus"})
        );
    }

    #[test]
    fn requests_are_serialized() {
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let done = Arc::new(AtomicBool::new(false));
        let done_handler = done.clone();
        let handler: Handler = Arc::new(move |request: Value| {
            let cmd = request.get("cmd").and_then(Value::as_str);
            match cmd {
                Some("command") => {
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    done_handler.store(true, Ordering::SeqCst);
                    json!({"ok": true, "state": "idle", "tag": "prose"})
                }
                Some("status") => json!({"ok": true, "state": "idle", "tag": "prose"}),
                other => json!({"ok": false, "error": format!("unknown command: {}", other.unwrap_or(""))}),
            }
        });
        let running = Running::start(handler);
        let sock = running.sock().to_path_buf();

        let first_sock = sock.clone();
        let first = thread::spawn(move || {
            let mut fields = Map::new();
            fields.insert("name".to_string(), json!("blocking"));
            send_command(&first_sock, "command", Duration::from_secs(2), fields)
        });
        entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let second_sock = sock.clone();
        let second = thread::spawn(move || {
            send_command(&second_sock, "status", Duration::from_secs(2), Map::new())
        });
        thread::sleep(Duration::from_millis(200));
        assert!(!done.load(Ordering::SeqCst));
        assert!(!second.is_finished());
        release_tx.send(()).unwrap();
        let first_result = first.join().unwrap().unwrap();
        let second_result = second.join().unwrap().unwrap();
        assert!(done.load(Ordering::SeqCst));
        assert_eq!(first_result, json!({"ok": true, "state": "idle", "tag": "prose"}));
        assert_eq!(second_result, json!({"ok": true, "state": "idle", "tag": "prose"}));
    }

    #[test]
    fn client_disconnect_is_ignored() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client.write_all(b"{\"cmd\": \"status\"}\n").unwrap();
        drop(client);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(
            send(running.sock(), "status", Map::new())["state"],
            json!("idle")
        );
    }

    #[test]
    fn request_without_newline_replies_once() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client.write_all(b"{\"cmd\": \"status\"}").unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        let text = String::from_utf8(response).unwrap();
        assert_eq!(text.lines().count(), 1, "response: {text:?}");
        let value: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(value["state"], json!("idle"));
    }

    #[test]
    fn multiple_requests_on_one_connection() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"{\"cmd\":\"status\"}\n{\"cmd\":\"display\"}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        assert_eq!(read_line(&mut reader)["state"], json!("idle"));
        assert_eq!(
            read_line(&mut reader)["items"]["demo.mode"]["type"],
            json!("badge")
        );
    }

    #[test]
    fn subscribe_streams_selected_topics() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let broadcaster = Arc::clone(&running.broadcaster);
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"{\"cmd\":\"subscribe\",\"topics\":[\"events\",\"tokens\"]}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        assert_eq!(
            read_line(&mut reader),
            json!({"ok": true, "topics": ["events", "tokens"]})
        );

        broadcaster.publish_output(&OutputOp::Append {
            segment: Some(0),
            text: "not-selected".to_string(),
        });
        let mut data = Map::new();
        data.insert("name".to_string(), json!("thought"));
        let event = Event::lifecycle(
            "tag",
            16000,
            "recording",
            Some(Tag::new("thought")),
            data,
            json!({}),
        );
        broadcaster.publish_event(&event);
        broadcaster.publish_token(&Token {
            text: "hi".to_string(),
            segment: 1,
            tag: Some(Tag::new("thought")),
            t0_sample: Some(8000),
            t1_sample: Some(16000),
        });
        assert_eq!(
            read_line(&mut reader),
            json!({
                "type": "event",
                "name": "tag",
                "at_sample": 16000,
                "at_ms": 1000.0,
                "state": "recording",
                "tag": "thought",
                "data": {"name": "thought"},
            })
        );
        assert_eq!(
            read_line(&mut reader),
            json!({
                "type": "token",
                "text": "hi",
                "segment": 1,
                "tag": "thought",
                "t0_sample": 8000,
                "t1_sample": 16000,
                "t0_ms": 500.0,
                "t1_ms": 1000.0,
            })
        );
    }

    #[test]
    fn subscribe_defaults_to_all_topics_and_streams_output() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let broadcaster = Arc::clone(&running.broadcaster);
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client.write_all(b"{\"cmd\":\"subscribe\"}\n").unwrap();
        let mut reader = BufReader::new(client);
        assert_eq!(
            read_line(&mut reader),
            json!({"ok": true, "topics": ["events", "tokens", "output"]})
        );
        broadcaster.publish_output(&OutputOp::Append {
            segment: Some(2),
            text: "hello".to_string(),
        });
        assert_eq!(
            read_line(&mut reader),
            json!({"type": "output", "op": "append", "segment": 2, "text": "hello"})
        );
    }

    #[test]
    fn subscribe_rejects_unknown_topic() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"{\"cmd\":\"subscribe\",\"topics\":[\"bogus\"]}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        let reply = read_line(&mut reader);
        assert_eq!(reply["ok"], json!(false));
        assert!(reply["error"]
            .as_str()
            .unwrap()
            .contains("unknown subscribe topic: bogus"));
    }

    #[test]
    fn stale_socket_file_is_replaced() {
        let dir = temp_dir();
        let sock = dir.join("vb.sock");
        fs::write(&sock, "stale").unwrap();
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start_in(dir, fake_handler(state), Arc::new(Broadcaster::new()));
        assert_eq!(
            send(running.sock(), "status", Map::new())["state"],
            json!("idle")
        );
    }

    #[test]
    fn socket_mode_is_0600() {
        let dir = temp_dir();
        let sock = dir.join("vb.sock");
        let state = Arc::new(Mutex::new(FakeState::new()));
        let server = Server::bind(&sock, fake_handler(state)).unwrap();
        let mode = fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn malformed_json_reply_keeps_connection_usable() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(b"not json\n{\"cmd\":\"status\"}\n")
            .unwrap();
        let mut reader = BufReader::new(client);
        let error = read_line(&mut reader);
        assert_eq!(error["ok"], json!(false));
        assert!(error["error"].as_str().unwrap().contains("expected"));
        let status = read_line(&mut reader);
        assert_eq!(status["ok"], json!(true));
        assert_eq!(status["state"], json!("idle"));
    }

    #[test]
    fn subscribe_rejects_non_array_and_non_string_topics() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut client = UnixStream::connect(running.sock()).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .write_all(
                b"{\"cmd\":\"subscribe\",\"topics\":\"events\"}\n\
                  {\"cmd\":\"subscribe\",\"topics\":[\"events\",7]}\n\
                  {\"cmd\":\"status\"}\n",
            )
            .unwrap();
        let mut reader = BufReader::new(client);
        for _ in 0..2 {
            let reply = read_line(&mut reader);
            assert_eq!(reply["ok"], json!(false));
            assert_eq!(
                reply["error"],
                json!("subscribe topics must be a list of strings")
            );
        }
        assert_eq!(read_line(&mut reader)["state"], json!("idle"));
    }

    #[test]
    fn oversized_request_line_errors_and_server_remains_usable() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        for terminate in [true, false] {
            let mut client = UnixStream::connect(running.sock()).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            client
                .set_write_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut payload = format!(
                "{{\"cmd\":\"status\",\"pad\":\"{}\"",
                "x".repeat(MAX_REQUEST_LINE_BYTES + 1024)
            );
            if terminate {
                payload.push_str("}\n");
            }
            let _ = client.write_all(payload.as_bytes());
            let mut reader = BufReader::new(client);
            let reply = read_line(&mut reader);
            assert_eq!(reply["ok"], json!(false));
            assert_eq!(
                reply["error"],
                json!("request line exceeds maximum size")
            );
            assert_closed_without_reply(&mut reader);
        }
        assert_eq!(
            send(running.sock(), "status", Map::new())["state"],
            json!("idle")
        );
    }

    struct ChunkReader<'a> {
        data: &'a [u8],
        pos: usize,
        chunk: usize,
    }

    impl Read for ChunkReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let available = self.fill_buf()?;
            let count = available.len().min(buf.len());
            buf[..count].copy_from_slice(&available[..count]);
            self.consume(count);
            Ok(count)
        }
    }

    impl BufRead for ChunkReader<'_> {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            let end = (self.pos + self.chunk).min(self.data.len());
            Ok(&self.data[self.pos..end])
        }

        fn consume(&mut self, amount: usize) {
            self.pos = (self.pos + amount).min(self.data.len());
        }
    }

    #[test]
    fn read_bounded_line_boundaries_and_chunks() {
        // Exact fit including newline is accepted even when split across chunks.
        let mut reader = ChunkReader {
            data: b"abcdefg\n",
            pos: 0,
            chunk: 3,
        };
        match read_bounded_line(&mut reader, 8).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"abcdefg\n"),
            _ => panic!("expected exact-fit line"),
        }
        assert!(matches!(
            read_bounded_line(&mut reader, 8).unwrap(),
            LineRead::Eof
        ));

        // One byte over the including-newline limit is rejected.
        let mut reader = ChunkReader {
            data: b"abcdefgh\n",
            pos: 0,
            chunk: 3,
        };
        assert!(matches!(
            read_bounded_line(&mut reader, 8).unwrap(),
            LineRead::TooLong
        ));

        // Without a newline, max-1 bytes is accepted at EOF; max bytes is too long.
        let mut reader = ChunkReader {
            data: b"abcd",
            pos: 0,
            chunk: 2,
        };
        match read_bounded_line(&mut reader, 5).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"abcd"),
            _ => panic!("expected partial line at EOF"),
        }
        let mut reader = ChunkReader {
            data: b"abcde",
            pos: 0,
            chunk: 2,
        };
        assert!(matches!(
            read_bounded_line(&mut reader, 5).unwrap(),
            LineRead::TooLong
        ));

        // Overflow triggered mid-chunk consumes that chunk and leaves the
        // remaining bytes for the next read.
        let mut reader = ChunkReader {
            data: b"123456\nok\n",
            pos: 0,
            chunk: 2,
        };
        assert!(matches!(
            read_bounded_line(&mut reader, 5).unwrap(),
            LineRead::TooLong
        ));
        match read_bounded_line(&mut reader, 5).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"\n"),
            _ => panic!("expected leftover newline line"),
        }
        match read_bounded_line(&mut reader, 5).unwrap() {
            LineRead::Line(line) => assert_eq!(line, b"ok\n"),
            _ => panic!("expected following line"),
        }
    }

    #[test]
    fn connection_cap_rejects_extra_and_recovers() {
        let state = Arc::new(Mutex::new(FakeState::new()));
        let running = Running::start(fake_handler(state));
        let mut clients = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            let mut client = UnixStream::connect(running.sock()).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            client.write_all(b"{\"cmd\":\"status\"}\n").unwrap();
            {
                let mut reader = BufReader::new(client.try_clone().unwrap());
                assert_eq!(read_line(&mut reader)["state"], json!("idle"));
            }
            clients.push(client);
        }

        // One more connection is accepted then closed without a reply.
        let mut extra = UnixStream::connect(running.sock()).unwrap();
        extra
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let _ = extra.write_all(b"{\"cmd\":\"status\"}\n");
        let mut extra_reader = BufReader::new(extra.try_clone().unwrap());
        assert_closed_without_reply(&mut extra_reader);
        drop(extra_reader);
        drop(extra);

        // Existing connections remain usable.
        {
            let mut reader = BufReader::new(clients[0].try_clone().unwrap());
            clients[0].write_all(b"{\"cmd\":\"status\"}\n").unwrap();
            assert_eq!(read_line(&mut reader)["state"], json!("idle"));
        }

        // After closing existing connections, a new one is accepted.
        drop(clients);
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut recovered = false;
        while Instant::now() < deadline {
            if let Ok(reply) =
                send_command(running.sock(), "status", Duration::from_millis(500), Map::new())
            {
                assert_eq!(reply["state"], json!("idle"));
                recovered = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(recovered, "connection slot should free after clients close");
    }
