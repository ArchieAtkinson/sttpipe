use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sttpipe_demo::export::export_gif;
use sttpipe_demo::frame::FrameRenderer;
use sttpipe_demo::scenario::Timeline;

static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

fn test_dir(name: &str) -> PathBuf {
    let index = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "sttpipe-demo-{name}-{}-{index}",
        std::process::id()
    ))
}

fn renderer() -> FrameRenderer {
    let timeline = Timeline::from_json(
        r##"{
            "width": 640,
            "height": 360,
            "fps": 10,
            "duration_ms": 400,
            "editor": {"filename": "notes.md", "text": "hello"},
            "events": [{"at_ms": 0, "kind": "tag", "tag": "prose"}]
        }"##,
    )
    .unwrap();
    FrameRenderer::new(timeline).unwrap()
}

fn temp_entries(parent: &Path) -> Vec<String> {
    fs::read_dir(parent)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn export_writes_every_frame_then_moves_the_encoded_gif_into_place() {
    let directory = test_dir("success");
    fs::create_dir_all(&directory).unwrap();
    let output = directory.join("demo.gif");
    let seen = RefCell::new(None);

    export_gif(&renderer(), &output, &|frames, fps, encoded| {
        let mut names: Vec<String> = fs::read_dir(frames)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        *seen.borrow_mut() = Some((names, fps));
        fs::write(encoded, b"GIF89a").unwrap();
        Ok(())
    })
    .unwrap();

    let (names, fps) = seen.into_inner().unwrap();
    assert_eq!(fps, 10);
    assert_eq!(names.len(), 4);
    assert_eq!(names.first().unwrap(), "frame-00000.png");
    assert_eq!(names.last().unwrap(), "frame-00003.png");
    assert_eq!(fs::read(&output).unwrap(), b"GIF89a");
    assert_eq!(
        temp_entries(&directory),
        vec!["demo.gif"],
        "no temporary files should remain"
    );
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn encoder_failure_leaves_no_output_or_temporary_files() {
    let directory = test_dir("failure");
    fs::create_dir_all(&directory).unwrap();
    let output = directory.join("demo.gif");

    let error = export_gif(&renderer(), &output, &|_, _, _| {
        Err("encoder exploded".to_string())
    })
    .unwrap_err();

    assert!(error.contains("encoder exploded"), "{error}");
    assert!(!output.exists());
    assert!(temp_entries(&directory).is_empty());
    fs::remove_dir_all(directory).unwrap();
}
