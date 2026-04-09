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

pub fn make_mp4(frames: &[PathBuf], output: &Path, framerate: u32, loop_count: u32, step: StepFn) -> Result<()> {
    let output = ensure_ext(output, "mp4");
    let duration = 1.0 / framerate as f64;

    set_step(&step, "Writing frame list…");
    let mut list = tempfile::NamedTempFile::new()?;
    for _ in 0..loop_count {
        for frame in frames {
            writeln!(list, "file '{}'", frame.display())?;
            writeln!(list, "duration {duration:.6}")?;
        }
    }

    set_step(&step, "Encoding MP4…");
    run("ffmpeg", &[
        "-y", "-f", "concat", "-safe", "0",
        "-i", list.path().to_str().unwrap(),
        "-vcodec", "h264",
        "-vf", "crop=trunc(in_w/2)*2:trunc(in_h/2)*2",
        "-pix_fmt", "yuvj420p",
        "-crf", "18",
        output.to_str().unwrap(),
    ])?;

    set_step(&step, "Done");
    Ok(())
}

pub fn make_webp(frames: &[PathBuf], output: &Path, framerate: u32, step: StepFn) -> Result<()> {
    let output = ensure_ext(output, "webp");
    let duration = 1.0 / framerate as f64;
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
