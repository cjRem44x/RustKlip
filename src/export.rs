//! GIF and animated WebP export via ffmpeg.
//!
//! GIF uses a two-pass approach: palettegen (full-stats, 256 colours) then
//! paletteuse with sierra2_4a dithering for near-photographic quality at
//! a reasonable file size.  WebP is a single pass with libwebp.
//!
//! Both functions accept a `StepFn` shared string that is updated with progress
//! messages so the UI can display them without blocking the GTK thread.

use anyhow::Result;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

pub type StepFn = Arc<Mutex<String>>;

fn set_step(step: &StepFn, msg: &str) {
    *step.lock().unwrap() = msg.to_string();
}

fn ensure_ext(path: &Path, ext: &str) -> PathBuf {
    if path.extension().map_or(true, |e| e != ext) {
        let mut p = path.to_path_buf();
        p.set_extension(ext);
        p
    } else {
        path.to_path_buf()
    }
}

// ffmpeg concat demuxer format: each entry has an explicit per-frame duration
// so the output timing is exact regardless of the source frame-rate metadata.
fn write_concat_list(frames: &[PathBuf], duration_secs: f64) -> Result<tempfile::NamedTempFile> {
    let mut f = tempfile::NamedTempFile::new()?;
    for frame in frames {
        writeln!(f, "file '{}'", frame.display())?;
        writeln!(f, "duration {duration_secs:.6}")?;
    }
    Ok(f)
}

/// High-quality GIF via ffmpeg two-pass palettegen.
/// delay_ms: per-frame duration in milliseconds.
pub fn make_gif(frames: &[PathBuf], output: &Path, delay_ms: u32, step: StepFn) -> Result<()> {
    let output = ensure_ext(output, "gif");
    let duration = delay_ms as f64 / 1000.0;
    let list = write_concat_list(frames, duration)?;
    let list_path = list.path().to_str().unwrap().to_string();

    let palette = tempfile::Builder::new().suffix(".png").tempfile()?;
    let palette_path = palette.path().to_str().unwrap().to_string();

    set_step(&step, "Generating palette…");
    run("ffmpeg", &[
        "-y", "-f", "concat", "-safe", "0",
        "-i", &list_path,
        "-vf", "palettegen=max_colors=256:stats_mode=full",
        &palette_path,
    ])?;

    set_step(&step, "Encoding GIF…");
    run("ffmpeg", &[
        "-y",
        "-f", "concat", "-safe", "0", "-i", &list_path,
        "-i", &palette_path,
        "-lavfi", "paletteuse=dither=sierra2_4a",
        "-loop", "0",
        output.to_str().unwrap(),
    ])?;

    set_step(&step, "Done");
    Ok(())
}


pub fn make_webp(frames: &[PathBuf], output: &Path, delay_ms: u32, step: StepFn) -> Result<()> {
    let output = ensure_ext(output, "webp");
    let duration = delay_ms as f64 / 1000.0;
    let list = write_concat_list(frames, duration)?;

    set_step(&step, "Encoding WebP…");
    run("ffmpeg", &[
        "-y", "-f", "concat", "-safe", "0",
        "-i", list.path().to_str().unwrap(),
        "-c:v", "libwebp", "-loop", "0",
        output.to_str().unwrap(),
    ])?;

    set_step(&step, "Done");
    Ok(())
}

fn run<S: AsRef<std::ffi::OsStr>>(cmd: &str, args: &[S]) -> Result<()> {
    let status = Command::new(cmd).args(args).status()?;
    anyhow::ensure!(status.success(), "{cmd} exited with {status}");
    Ok(())
}
