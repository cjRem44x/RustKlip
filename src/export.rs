//! GIF and animated WebP export via ffmpeg.
//!
//! GIF uses the same single-pass split trick as the user's shrink_gif.sh:
//!   fps_filter, scale → split[s0][s1] → [s0]palettegen(stats_mode=diff)[p]
//!                                      → [s1][p]paletteuse(bayer,diff_mode=rectangle)
//!
//! diff_mode=rectangle only re-encodes the changed bounding box each frame — the
//! biggest single win for screen recordings with static backgrounds (50-80% smaller).
//! bayer dithering produces repeating patterns that LZW compresses better than sierra2.
//! fps cap drops frames before encode; scale caps resolution.
//!
//! WebP: single pass, libwebp quality 75 / compression level 6, optional downscale.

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

/// Single-pass GIF encode matching the shrink_gif.sh pipeline.
///
/// `delay_ms`: per-frame display time (sets input stream fps via concat demuxer).
/// `max_width`: cap output width; 0 = no limit. Height scales proportionally.
/// `fps_cap`: drop frames to this rate before encode; 0 = no cap.
///            Only applied when the input fps (derived from delay_ms) is higher —
///            never upsamples.
pub fn make_gif(
    frames: &[PathBuf],
    output: &Path,
    delay_ms: u32,
    max_width: u32,
    fps_cap: u32,
    step: StepFn,
) -> Result<()> {
    let output = ensure_ext(output, "gif");
    let duration = delay_ms as f64 / 1000.0;
    let list = write_concat_list(frames, duration)?;

    // Input fps from concat frame duration. Only add fps filter when it would drop frames.
    let input_fps = (1000.0 / delay_ms as f64).round() as u32;
    let fps_prefix = if fps_cap > 0 && fps_cap < input_fps {
        format!("fps={fps_cap},")
    } else {
        String::new()
    };

    // \, escapes the comma inside min() from the filtergraph separator.
    let scale_part = if max_width > 0 {
        format!("scale=min(iw\\,{max_width}):-2:flags=lanczos,")
    } else {
        String::new()
    };

    // Single-pass split: one stream branch generates the palette, the other consumes it.
    // This is identical to the fast_encode() approach in shrink_gif.sh.
    let vf = format!(
        "{fps_prefix}{scale_part}\
         split[s0][s1];\
         [s0]palettegen=max_colors=256:stats_mode=diff[p];\
         [s1][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle"
    );

    set_step(&step, "Encoding GIF…");
    run("ffmpeg", &[
        "-y", "-f", "concat", "-safe", "0",
        "-i", list.path().to_str().unwrap(),
        "-vf", &vf,
        "-loop", "0",
        output.to_str().unwrap(),
    ])?;

    set_step(&step, "Done");
    Ok(())
}

/// Animated WebP via libwebp at quality 75, compression level 6.
/// `max_width`: cap output width in pixels; 0 = no limit.
pub fn make_webp(
    frames: &[PathBuf],
    output: &Path,
    delay_ms: u32,
    max_width: u32,
    step: StepFn,
) -> Result<()> {
    let output = ensure_ext(output, "webp");
    let duration = delay_ms as f64 / 1000.0;
    let list = write_concat_list(frames, duration)?;
    let list_str = list.path().to_str().unwrap().to_string();
    let out_str = output.to_str().unwrap().to_string();

    let mut args: Vec<String> = vec![
        "-y".into(), "-f".into(), "concat".into(), "-safe".into(), "0".into(),
        "-i".into(), list_str,
    ];

    if max_width > 0 {
        args.push("-vf".into());
        args.push(format!("scale=min(iw\\,{max_width}):-2:flags=lanczos"));
    }

    args.extend([
        "-c:v".into(), "libwebp".into(),
        "-quality".into(), "75".into(),
        "-compression_level".into(), "6".into(),
        "-loop".into(), "0".into(),
        out_str,
    ]);

    set_step(&step, "Encoding WebP…");
    run("ffmpeg", &args)?;
    set_step(&step, "Done");
    Ok(())
}

fn run<S: AsRef<std::ffi::OsStr>>(cmd: &str, args: &[S]) -> Result<()> {
    let status = Command::new(cmd).args(args).status()?;
    anyhow::ensure!(status.success(), "{cmd} exited with {status}");
    Ok(())
}
