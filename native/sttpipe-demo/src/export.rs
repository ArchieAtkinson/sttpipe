use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use tiny_skia::Pixmap;

use crate::frame::FrameRenderer;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub type Encoder<'a> = dyn Fn(&Path, u32, &Path) -> Result<(), String> + 'a;

/// Renders every frame as a PNG, asks `encoder` to turn them into a GIF, and
/// moves the result into place. Temporary files live beside the output so the
/// final rename stays on one filesystem and cannot leave a partial GIF.
pub fn export_gif(
    renderer: &FrameRenderer,
    output: &Path,
    encoder: &Encoder<'_>,
) -> Result<(), String> {
    let timeline = renderer.timeline();
    export_frames(
        timeline.frame_count(),
        timeline.scenario().fps,
        |index| renderer.render(timeline.frame_time_ms(index)),
        output,
        encoder,
    )
}

/// Like [`export_gif`], for any frame source: `render` is asked for one pixmap
/// per frame index.
pub fn export_frames(
    frame_count: usize,
    fps: u32,
    mut render: impl FnMut(usize) -> Result<Pixmap, String>,
    output: &Path,
    encoder: &Encoder<'_>,
) -> Result<(), String> {
    let parent = output
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
    let temporary = create_temp_dir(parent)?;

    let result = (|| {
        let frames = temporary.join("frames");
        fs::create_dir(&frames)
            .map_err(|error| format!("cannot create {}: {error}", frames.display()))?;
        for index in 0..frame_count {
            let pixmap = render(index)?;
            let path = frames.join(format!("frame-{index:05}.png"));
            pixmap
                .save_png(&path)
                .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
        }

        let encoded = temporary.join("encoded.gif");
        encoder(&frames, fps, &encoded)?;
        fs::rename(&encoded, output).map_err(|error| {
            format!(
                "cannot move {} to {}: {error}",
                encoded.display(),
                output.display()
            )
        })
    })();

    let _ = fs::remove_dir_all(&temporary);
    result
}

pub fn encode_with_ffmpeg(frames: &Path, fps: u32, output: &Path) -> Result<(), String> {
    let input = frames.join("frame-%05d.png");
    let filter =
        "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5";
    let result = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-framerate"])
        .arg(fps.to_string())
        .arg("-i")
        .arg(&input)
        .args(["-filter_complex", filter, "-loop", "0", "-f", "gif"])
        .arg(output)
        .output()
        .map_err(|error| format!("failed to run ffmpeg (required to encode GIFs): {error}"))?;

    if result.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&result.stderr);
        let message = stderr.trim();
        if message.is_empty() {
            Err(format!("ffmpeg exited with {}", result.status))
        } else {
            Err(format!("ffmpeg failed: {message}"))
        }
    }
}

fn create_temp_dir(parent: &Path) -> Result<PathBuf, String> {
    loop {
        let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".sttpipe-demo-{}-{sequence}", std::process::id()));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "cannot create temporary directory {}: {error}",
                    candidate.display()
                ))
            }
        }
    }
}
