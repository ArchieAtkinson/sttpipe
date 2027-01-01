use super::*;

#[test]
fn stalled_subscriber_does_not_block_recording() {
    let hub = Arc::new(Broadcaster::with_capacity(4));
    let h = make_with_broadcaster(OutputMode::Stream, Vec::new(), |_| {}, Some(Arc::clone(&hub)));
    let dir = std::env::temp_dir().join(format!(
        "sttpipe-stalled-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let socket_path = dir.join("vb.sock");
    let handler_daemon = Arc::clone(&h.daemon);
    let handler: Arc<dyn Fn(Value) -> Value + Send + Sync> = Arc::new(move |request: Value| {
        match request.get("cmd").and_then(Value::as_str) {
            Some("session-toggle") => handler_daemon.session_toggle(),
            Some("status") => handler_daemon.status(),
            Some("display") => handler_daemon.display(),
            Some("tag") => {
                let name = request
                    .get("tag")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                handler_daemon.tag(name)
            }
            other => json!({"ok": false, "error": format!("unknown command: {}", other.unwrap_or(""))}),
        }
    });
    let server = Arc::new(
        Server::bind_with_broadcaster(&socket_path, handler, Arc::clone(&hub)).unwrap(),
    );
    let serve = Arc::clone(&server);
    let server_thread = std::thread::spawn(move || serve.serve_forever());

    let mut stalled = UnixStream::connect(&socket_path).unwrap();
    stalled
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    stalled
        .write_all(b"{\"cmd\":\"subscribe\",\"topics\":[\"events\",\"tokens\",\"output\"]}\n")
        .unwrap();
    let mut ack_reader = BufReader::new(stalled.try_clone().unwrap());
    let mut ack_line = String::new();
    ack_reader.read_line(&mut ack_line).unwrap();
    let ack: Value = serde_json::from_str(ack_line.trim()).unwrap();
    assert_eq!(ack["ok"], json!(true));
    // The subscriber now never reads again.

    let (tx, rx) = std::sync::mpsc::channel();
    let driver = std::thread::spawn(move || {
        h.start();
        h.capture.emit(16000);
        h.stt.update("hello ");
        let pad = "x".repeat(4096);
        let actions: Vec<Action> = (0..400)
            .map(|index| Action::Event {
                name: "flood".to_string(),
                data: value_map(vec![
                    ("index", json!(index)),
                    ("pad", json!(pad.clone())),
                ]),
                at_sample: None,
            })
            .collect();
        h.daemon.apply_actions(actions);
        h.stt.update("hello world");
        h.daemon.session_toggle();
        h.stt.final_text("hello world");
        let _ = tx.send((
            h.rendered(),
            h.daemon.status()["state"].clone(),
            h.daemon.status()["display"].clone(),
        ));
    });
    let (rendered, state, display) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("recording stalled on a slow subscriber");
    assert_eq!(state, json!("idle"));
    assert_eq!(display, json!({}));
    assert!(rendered.contains("hello world"), "rendered: {rendered:?}");
    driver.join().unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    while hub.subscriber_count() != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(hub.subscriber_count(), 0);

    server.shutdown();
    server_thread.join().unwrap();
    drop(ack_reader);
    let _ = stalled.shutdown(std::net::Shutdown::Both);
    let _ = std::fs::remove_dir_all(&dir);
}
