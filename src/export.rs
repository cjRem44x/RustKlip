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
//!
//! Speed: the per-frame delay is divided by the speed multiplier. When that would
//! drop below what players honour (20 ms), frames are skipped instead.
//!
//! Colour FX: when the effect settings are not identity, frames are decoded,
//! graded in-process and piped to ffmpeg as raw RGBA instead of via the concat list.

use crate::fx::FxParams;
use crate::overlay::Raster;
use anyhow::{Context, Result};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

/// What an export is doing right now, polled by the UI.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    pub text: String,
    /// 0.0–1.0 when the amount of work is known, `None` to pulse.
    pub fraction: Option<f64>,
    /// Set by the UI to ask the export to stop.
    pub cancel: bool,
}

/// The export was cancelled through [`Progress::cancel`].
#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cancelled")
    }
}

impl std::error::Error for Cancelled {}

fn is_cancelled(step: &StepFn) -> bool {
    step.lock().unwrap().cancel
}

pub type StepFn = Arc<Mutex<Progress>>;

/// Everything drawn onto the frames: effects, then text/sticker overlays.
#[derive(Default)]
pub struct Render {
    pub fx: FxParams,
    /// Already rasterised for the output size.
    pub overlays: Vec<Raster>,
}

impl Render {
    fn is_identity(&self) -> bool {
        self.fx.is_identity() && self.overlays.is_empty()
    }
}

fn set_step(step: &StepFn, msg: &str) {
    set_progress(step, msg, None);
}

fn set_progress(step: &StepFn, msg: &str, fraction: Option<f64>) {
    let mut p = step.lock().unwrap();
    p.text = msg.to_string();
    p.fraction = fraction;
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

/// Shortest per-frame delay we emit; browsers clamp anything faster to ~100 ms.
const MIN_DELAY_MS: f64 = 20.0;

/// A frame to encode and its index in the editor's timeline (overlay ranges
/// and sticker animation are keyed on that index).
type Indexed = (usize, PathBuf);

/// Apply the speed multiplier: returns the frames to encode and their delay in ms.
/// Frames are skipped when the sped-up delay would fall below `MIN_DELAY_MS`
/// (or the user's own delay, if that is already lower).
fn plan_timing(frames: &[PathBuf], delay_ms: u32, speed: f64) -> (Vec<Indexed>, f64) {
    let speed = if speed.is_finite() && speed > 0.0 { speed } else { 1.0 };
    let base = delay_ms.max(1) as f64;
    let eff = base / speed;
    let floor = MIN_DELAY_MS.min(base);
    let all = frames.iter().cloned().enumerate();
    if eff >= floor || frames.len() <= 1 {
        return (all.collect(), eff);
    }
    let k = (floor / eff).ceil() as usize;
    (all.step_by(k).collect(), eff * k as f64)
}

/// Where ffmpeg reads frames from.
enum Input {
    /// Untouched source files listed in a concat demuxer file.
    Concat(tempfile::NamedTempFile),
    /// Processed raw RGBA frames written to ffmpeg's stdin.
    /// `src` is the first frame's size (others are resized to match); `out` is
    /// the size after crop/rotate.
    Raw { frames: Vec<Indexed>, src: (u32, u32), out: (u32, u32), render: Render },
}

impl Input {
    fn new(frames: Vec<Indexed>, delay_ms: f64, render: Render) -> Result<Self> {
        if render.is_identity() {
            let paths: Vec<PathBuf> = frames.into_iter().map(|(_, p)| p).collect();
            return Ok(Input::Concat(write_concat_list(&paths, delay_ms / 1000.0)?));
        }
        let (_, first) = frames.first().context("no frames to export")?;
        let src = image::image_dimensions(first)
            .with_context(|| format!("reading {}", first.display()))?;
        let out = render.fx.output_dims(src.0, src.1);
        Ok(Input::Raw { frames, src, out, render })
    }

    fn args(&self, delay_ms: f64) -> Vec<String> {
        match self {
            Input::Concat(list) => vec![
                "-f".into(), "concat".into(), "-safe".into(), "0".into(),
                "-i".into(), list.path().to_string_lossy().into_owned(),
            ],
            Input::Raw { out: (width, height), .. } => vec![
                "-f".into(), "rawvideo".into(), "-pix_fmt".into(), "rgba".into(),
                "-s".into(), format!("{width}x{height}"),
                "-framerate".into(), format!("{:.6}", 1000.0 / delay_ms),
                "-i".into(), "-".into(),
            ],
        }
    }

    /// Run ffmpeg with `args` (which must include `self.args()`), feeding raw
    /// frames if needed. Polls `step` for cancellation and kills ffmpeg if asked.
    fn run_ffmpeg(&self, args: &[String], step: &StepFn) -> Result<()> {
        let raw = matches!(self, Input::Raw { .. });
        let mut child = Command::new("ffmpeg")
            .args(args)
            .stdin(if raw { Stdio::piped() } else { Stdio::null() })
            .stderr(Stdio::piped())
            .spawn()
            .context("spawning ffmpeg")?;
        let log = child.stderr.take().map(tail_stderr);
        let stdin = child.stdin.take();

        std::thread::scope(|scope| {
            // Frames are fed from another thread so this one can watch for Cancel
            // even while a write is blocked on a busy ffmpeg.
            let feeder = stdin.map(|stdin| scope.spawn(move || self.feed(stdin, step)));
            let mut cancelled = false;
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Ok(None) => {}
                    Err(e) => break Err(e),
                }
                if !cancelled && is_cancelled(step) {
                    cancelled = true;
                    // Unblocks the feeder too: its next write fails.
                    let _ = child.kill();
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            };
            let feed = match feeder.map(|h| h.join()) {
                None | Some(Ok(Ok(()))) => Ok(()),
                Some(Ok(Err(e))) => Err(e),
                Some(Err(_)) => Err(anyhow::anyhow!("frame renderer crashed")),
            };
            let last = log.and_then(|h| h.join().ok()).unwrap_or_default();
            if cancelled || is_cancelled(step) {
                return Err(Cancelled.into());
            }
            let status = status.context("waiting for ffmpeg")?;
            // ffmpeg's own error wins over a feed error: when ffmpeg dies early,
            // writing frames fails with a meaningless "broken pipe".
            if !status.success() {
                anyhow::bail!(if last.is_empty() { format!("ffmpeg exited with {status}") } else { format!("ffmpeg: {last}") });
            }
            feed
        })
    }

    /// Render and write every raw frame to ffmpeg's stdin, then close it.
    fn feed(&self, mut stdin: std::process::ChildStdin, step: &StepFn) -> Result<()> {
        let Input::Raw { frames, src, out, render } = self else { return Ok(()) };
        let compiled = render.fx.compile();
        let (w, h) = *src;
        let n = frames.len();
        for (i, (idx, path)) in frames.iter().enumerate() {
            if is_cancelled(step) {
                return Err(Cancelled.into());
            }
            set_progress(step, &format!("Rendering frame {}/{n}", i + 1), Some(i as f64 / n as f64));
            let mut img = image::open(path)
                .with_context(|| format!("reading {}", path.display()))?
                .into_rgba8();
            if img.dimensions() != (w, h) {
                img = image::imageops::resize(&img, w, h, image::imageops::FilterType::Triangle);
            }
            let mut img = compiled.process(img, crate::fx::seed_for(path));
            for overlay in &render.overlays {
                overlay.composite(&mut img, *idx);
            }
            anyhow::ensure!(img.dimensions() == *out, "frame size changed during processing");
            stdin.write_all(&img)?;
        }
        set_step(step, "Finishing…");
        Ok(())
    }
}

/// Echo ffmpeg's stderr to ours (as before) while keeping its last message,
/// so a failure can say why instead of just "exited with 1".
fn tail_stderr(stderr: std::process::ChildStderr) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        use std::io::Read;
        let mut last = String::new();
        let mut line = Vec::new();
        let mut keep = |line: &mut Vec<u8>| {
            let text = String::from_utf8_lossy(line).trim().to_string();
            // Skip the running "frame= … fps= …" stats; they're not errors.
            if !text.is_empty() && !text.starts_with("frame=") && !text.starts_with("size=") {
                last = text;
            }
            line.clear();
        };
        let (mut stderr, mut err, mut buf) = (stderr, std::io::stderr(), [0u8; 4096]);
        while let Ok(n @ 1..) = stderr.read(&mut buf) {
            let _ = err.write_all(&buf[..n]);
            for &b in &buf[..n] {
                if b == b'\n' || b == b'\r' { keep(&mut line) } else { line.push(b) }
            }
        }
        keep(&mut line);
        last
    })
}

/// Encode to a temporary file next to `output` and move it into place only on
/// success, so a cancelled or failed export neither leaves a broken file behind
/// nor clobbers an existing one.
fn encode_to(output: &Path, step: &StepFn, encode: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    if is_cancelled(step) {
        return Err(Cancelled.into());
    }
    let name = output.file_name().context("output has no file name")?.to_string_lossy();
    let ext = output.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
    // Keep the extension last: ffmpeg picks the format from it.
    let tmp = output.with_file_name(format!(".{name}.part-{}.{ext}", std::process::id()));
    let result = encode(&tmp).and_then(|()| {
        std::fs::rename(&tmp, output).with_context(|| format!("saving {}", output.display()))
    });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Single-pass GIF encode matching the shrink_gif.sh pipeline.
///
/// `delay_ms`: per-frame display time (sets input stream fps via concat demuxer).
/// `max_width`: cap output width; 0 = no limit. Height scales proportionally.
/// `fps_cap`: drop frames to this rate before encode; 0 = no cap.
///            Only applied when the input fps (derived from delay_ms) is higher —
///            never upsamples.
#[allow(clippy::too_many_arguments)]
pub fn make_gif(
    frames: &[PathBuf],
    output: &Path,
    delay_ms: u32,
    max_width: u32,
    fps_cap: u32,
    speed: f64,
    render: Render,
    step: StepFn,
) -> Result<PathBuf> {
    let output = ensure_ext(output, "gif");
    let (frames, delay) = plan_timing(frames, delay_ms, speed);
    let input = Input::new(frames, delay, render)?;

    // Input fps from frame delay. Only add fps filter when it would drop frames.
    let input_fps = (1000.0 / delay).round() as u32;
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
    let mut args: Vec<String> = vec!["-y".into()];
    args.extend(input.args(delay));
    args.extend(["-vf".into(), vf, "-loop".into(), "0".into()]);
    encode_to(&output, &step, |tmp| {
        args.push(tmp.to_string_lossy().into_owned());
        input.run_ffmpeg(&args, &step)
    })?;

    set_progress(&step, "Done", Some(1.0));
    Ok(output)
}

/// Animated WebP via libwebp at quality 75, compression level 6.
/// `max_width`: cap output width in pixels; 0 = no limit.
pub fn make_webp(
    frames: &[PathBuf],
    output: &Path,
    delay_ms: u32,
    max_width: u32,
    speed: f64,
    render: Render,
    step: StepFn,
) -> Result<PathBuf> {
    let output = ensure_ext(output, "webp");
    let (frames, delay) = plan_timing(frames, delay_ms, speed);
    let input = Input::new(frames, delay, render)?;
    let mut args: Vec<String> = vec!["-y".into()];
    args.extend(input.args(delay));

    if max_width > 0 {
        args.push("-vf".into());
        args.push(format!("scale=min(iw\\,{max_width}):-2:flags=lanczos"));
    }

    args.extend([
        "-c:v".into(), "libwebp".into(),
        "-quality".into(), "75".into(),
        "-compression_level".into(), "6".into(),
        "-loop".into(), "0".into(),
    ]);

    set_step(&step, "Encoding WebP…");
    encode_to(&output, &step, |tmp| {
        args.push(tmp.to_string_lossy().into_owned());
        input.run_ffmpeg(&args, &step)
    })?;
    set_progress(&step, "Done", Some(1.0));
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(n: usize) -> Vec<PathBuf> {
        (0..n).map(|i| PathBuf::from(format!("{i}.png"))).collect()
    }

    #[test]
    fn normal_speed_keeps_everything() {
        let (f, d) = plan_timing(&frames(10), 33, 1.0);
        assert_eq!(f.len(), 10);
        assert!((d - 33.0).abs() < 1e-9);
    }

    #[test]
    fn slow_down_stretches_delay() {
        let (f, d) = plan_timing(&frames(10), 33, 0.5);
        assert_eq!(f.len(), 10);
        assert!((d - 66.0).abs() < 1e-9);
    }

    #[test]
    fn fast_speed_skips_frames_below_min_delay() {
        // 33 ms / 4 = 8.25 ms -> skip every 3rd frame -> 24.75 ms
        let (f, d) = plan_timing(&frames(12), 33, 4.0);
        assert_eq!(f.len(), 4);
        assert!(d >= MIN_DELAY_MS);
        assert!((d - 24.75).abs() < 1e-9);
    }
}

#[cfg(test)]
mod ffmpeg_tests {
    use super::*;
    use crate::fx::Lut;

    fn have_ffmpeg() -> bool {
        Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).status().is_ok()
    }

    fn write_frames(dir: &Path, n: usize) -> Vec<PathBuf> {
        (0..n).map(|i| {
            let img = image::RgbImage::from_fn(32, 16, |x, _| {
                image::Rgb([(x * 8) as u8, (i * 40) as u8, 128])
            });
            let p = dir.join(format!("{i:03}.png"));
            img.save(&p).unwrap();
            p
        }).collect()
    }

    #[test]
    fn exports_with_fx_and_speed() {
        if !have_ffmpeg() { eprintln!("ffmpeg not found, skipping"); return; }
        let dir = tempfile::tempdir().unwrap();
        let frames = write_frames(dir.path(), 6);
        let fx = FxParams {
            lut: Lut::Thermal, r: 20, alpha: 80, split: 2, vignette: 40, grain: 30,
            saturation: 150, hue: 30, crop: Some([4, 2, 20, 11]), rotate: 90, flip_h: true,
            ..Default::default()
        };
        let step: StepFn = StepFn::default();

        let gif = dir.path().join("out.gif");
        let render = || Render { fx, overlays: Vec::new() };
        make_gif(&frames, &gif, 50, 0, 0, 2.0, render(), step.clone()).unwrap();
        assert!(std::fs::metadata(&gif).unwrap().len() > 0);

        let webp = dir.path().join("out.webp");
        make_webp(&frames, &webp, 50, 16, 0.5, render(), step.clone()).unwrap();
        assert!(std::fs::metadata(&webp).unwrap().len() > 0);

        // identity FX still takes the concat path
        let plain = dir.path().join("plain.gif");
        make_gif(&frames, &plain, 50, 0, 0, 1.0, Render::default(), step).unwrap();
        assert!(std::fs::metadata(&plain).unwrap().len() > 0);
    }

    #[test]
    fn reports_progress_and_ffmpeg_errors() {
        if !have_ffmpeg() { eprintln!("ffmpeg not found, skipping"); return; }
        let dir = tempfile::tempdir().unwrap();
        let frames = write_frames(dir.path(), 4);
        let graded = || Render { fx: FxParams { lut: Lut::Blue, ..Default::default() }, ..Default::default() };

        let step = StepFn::default();
        let out = make_gif(&frames, &dir.path().join("p"), 50, 0, 0, 1.0, graded(), step.clone()).unwrap();
        assert_eq!(out.extension().unwrap(), "gif");
        assert_eq!(step.lock().unwrap().fraction, Some(1.0));

        // Both the raw-pipe and concat paths surface ffmpeg's own message
        // rather than "broken pipe" / a bare exit code.
        let bad = Path::new("/nonexistent-rustklip-dir/out.gif");
        for render in [graded(), Render::default()] {
            let err = make_gif(&frames, bad, 50, 0, 0, 1.0, render, StepFn::default()).unwrap_err();
            let msg = err.to_string();
            assert!(msg.starts_with("ffmpeg: ") && !msg.contains("roken pipe"), "{msg}");
        }
    }

    /// Files in `dir` other than the source frames.
    fn outputs(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| !n.ends_with(".png"))
            .collect();
        v.sort();
        v
    }

    #[test]
    fn cancel_stops_export_and_keeps_existing_file() {
        if !have_ffmpeg() { eprintln!("ffmpeg not found, skipping"); return; }
        let dir = tempfile::tempdir().unwrap();
        let frames = write_frames(dir.path(), 60);
        let out = dir.path().join("out.gif");
        std::fs::write(&out, b"previous export").unwrap();
        let graded = || Render { fx: FxParams { lut: Lut::Blue, ..Default::default() }, ..Default::default() };

        // Raw (FX) path, then concat path: cancel as soon as work starts.
        for render in [graded(), Render::default()] {
            let step = StepFn::default();
            let watcher = {
                let step = step.clone();
                std::thread::spawn(move || loop {
                    let mut p = step.lock().unwrap();
                    if !p.text.is_empty() { p.cancel = true; break; }
                    drop(p);
                    std::thread::yield_now();
                })
            };
            let started = std::time::Instant::now();
            let err = make_gif(&frames, &out, 50, 0, 0, 1.0, render, step).unwrap_err();
            watcher.join().unwrap();
            assert!(err.is::<Cancelled>(), "{err:?}");
            assert!(started.elapsed() < std::time::Duration::from_secs(5));
            // No partial file, and the file already at the destination is untouched.
            assert_eq!(outputs(dir.path()), vec!["out.gif"]);
            assert_eq!(std::fs::read(&out).unwrap(), b"previous export");
        }

        // A normal export replaces it and leaves nothing else behind.
        make_gif(&frames, &out, 50, 0, 0, 1.0, graded(), StepFn::default()).unwrap();
        assert_eq!(outputs(dir.path()), vec!["out.gif"]);
        assert_ne!(std::fs::read(&out).unwrap(), b"previous export");
    }

    #[test]
    fn overlays_are_composited_on_their_frames_only() {
        use image::AnimationDecoder;
        if !have_ffmpeg() { eprintln!("ffmpeg not found, skipping"); return; }
        let dir = tempfile::tempdir().unwrap();
        let frames = write_frames(dir.path(), 6);
        // Solid green 8x8 sticker in the top-left corner, shown on frames 2..=3.
        let sticker = Raster {
            frames: vec![image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 255, 0, 255]))],
            x: 0, y: 0, start: 2, end: Some(3),
        };
        let text = crate::overlay::Overlay::text(1, "Hi").to_raster(32, 16);
        let render = Render { fx: FxParams::default(), overlays: vec![sticker, text] };
        let gif = dir.path().join("ov.gif");
        let step: StepFn = StepFn::default();
        make_gif(&frames, &gif, 100, 0, 0, 1.0, render, step).unwrap();

        let file = std::io::BufReader::new(std::fs::File::open(&gif).unwrap());
        let decoded: Vec<_> = image::codecs::gif::GifDecoder::new(file).unwrap()
            .into_frames().collect_frames().unwrap();
        assert_eq!(decoded.len(), 6);
        let green = |i: usize| {
            let p = decoded[i].buffer().get_pixel(2, 2);
            p[1] > 200 && p[0] < 60
        };
        assert!(!green(1) && green(2) && green(3) && !green(4));
    }
}
