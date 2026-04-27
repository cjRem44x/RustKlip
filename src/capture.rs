//! Screen capture via the XDG Screencast portal (Wayland/PipeWire) and GStreamer.
//!
//! Flow: `start_recording` → portal picker → GStreamer H.264/MKV to a temp file →
//! `RecordHandle::stop` (SIGINT) → `StoppedRecording::extract_frames` (ffmpeg JPEG dump).

use anyhow::{Context, Result};
use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

pub struct RecordHandle {
    child: Arc<Mutex<Option<Child>>>,
    video_path: PathBuf,
    framerate: u32,
    _tmp_dir: Arc<TempDir>,
}

pub struct StoppedRecording {
    video_path: PathBuf,
    framerate: u32,
    _video_tmp: Arc<TempDir>,
}

impl RecordHandle {
    pub fn stop(self) -> StoppedRecording {
        if let Ok(mut g) = self.child.lock() {
            if let Some(mut child) = g.take() {
                // SIGINT causes gst-launch to flush and finalize the container;
                // SIGTERM/SIGKILL leave the MKV truncated and unreadable.
                unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT); }
                let _ = child.wait();
            }
        }
        StoppedRecording {
            video_path: self.video_path,
            framerate: self.framerate,
            _video_tmp: self._tmp_dir,
        }
    }
}

impl StoppedRecording {
    pub async fn extract_frames(self) -> Result<(PathBuf, Arc<TempDir>, u32)> {
        let frames_tmp = Arc::new(TempDir::new()?);
        let frames_path = frames_tmp.path().to_path_buf();
        let pattern = frames_path.join("%09d.jpg");
        let video_path = self.video_path.clone();
        let framerate = self.framerate;

        tokio::task::spawn_blocking(move || {
            let status = Command::new("ffmpeg")
                .args([
                    "-i", video_path.to_str().unwrap(),
                    "-r", &framerate.to_string(),
                    "-q:v", "2",
                    pattern.to_str().unwrap(),
                    "-y",
                ])
                .status()?;
            anyhow::ensure!(status.success(), "ffmpeg frame extraction failed");
            anyhow::Ok(())
        }).await??;

        // Drop the MKV temp dir now — frames are extracted and we no longer need
        // two full copies of the recording on disk at once.
        drop(self._video_tmp);
        Ok((frames_path, frames_tmp, framerate))
    }
}

pub async fn start_recording(framerate: u32) -> Result<RecordHandle> {
    // Detect best encoder FIRST, off-thread, before touching the portal.
    // Calling blocking gst-inspect-1.0 inside async would stall the executor.
    let encoder = tokio::task::spawn_blocking(best_encoder)
        .await
        .unwrap_or_else(|_| "vah264enc".to_string());
    eprintln!("[rustklip] Using encoder: {encoder}");

    // --- Portal handshake ---
    eprintln!("[rustklip] Connecting to screencast portal…");
    let proxy = Screencast::new().await.context("screencast portal unavailable")?;

    eprintln!("[rustklip] Creating session…");
    let session = proxy.create_session().await.context("create_session failed")?;

    eprintln!("[rustklip] Selecting sources (portal picker will appear)…");
    proxy
        .select_sources(
            &session,
            CursorMode::Hidden,
            SourceType::Monitor | SourceType::Window,
            false,
            None,
            ashpd::desktop::PersistMode::DoNot,
        )
        .await
        .context("select_sources failed")?;

    eprintln!("[rustklip] Waiting for user to confirm…");
    let response = proxy
        .start(&session, None)
        .await
        .context("start failed")?
        .response()
        .context("portal returned no response — did you cancel?")?;

    let stream = response.streams().first().context("no streams in portal response")?;
    let node_id = stream.pipe_wire_node_id();
    eprintln!("[rustklip] Got PipeWire node {node_id}, launching GStreamer…");

    let tmp_dir = Arc::new(TempDir::new()?);
    let video_path = tmp_dir.path().join("recording.mkv");

    let mut cmd = Command::new("gst-launch-1.0");
    cmd.arg("-q")
        .arg("pipewiresrc").arg(format!("path={node_id}"))
        .arg("!").arg("videoconvert")
        .arg("!").arg("videorate")
        .arg("!").arg(format!("video/x-raw,framerate={framerate}/1"));

    // Append encoder elements
    for arg in encoder_args(&encoder) {
        cmd.arg(arg);
    }

    cmd.arg("!").arg("h264parse")
        .arg("!").arg("matroskamux")
        .arg("!").arg("filesink")
        .arg(format!("location={}", video_path.display()));

    let child = cmd.spawn().context("failed to spawn gst-launch-1.0")?;

    let handle = RecordHandle {
        child: Arc::new(Mutex::new(Some(child))),
        video_path: video_path.clone(),
        framerate,
        _tmp_dir: tmp_dir,
    };

    // Wait until the MKV file has data (encoder is running)
    eprintln!("[rustklip] Waiting for encoder to start…");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let size = std::fs::metadata(&video_path).map(|m| m.len()).unwrap_or(0);
        if size > 4096 { break; }
        if std::time::Instant::now() > deadline {
            return Err(anyhow::anyhow!(
                "encoder '{encoder}' did not produce output within 8s — check gst-launch output"
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }

    eprintln!("[rustklip] Recording started.");
    Ok(handle)
}

fn best_encoder() -> String {
    for enc in ["vah264enc", "x264enc"] {
        let ok = Command::new("gst-inspect-1.0")
            .arg(enc)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            return enc.to_string();
        }
    }
    "x264enc".to_string()
}

fn encoder_args(encoder: &str) -> Vec<&'static str> {
    match encoder {
        "vah264enc" => vec!["!", "vah264enc"],
        _           => vec!["!", "x264enc", "speed-preset=ultrafast", "tune=zerolatency"],
    }
}
