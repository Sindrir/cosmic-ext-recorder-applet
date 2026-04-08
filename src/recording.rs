// SPDX-License-Identifier: MPL-2.0

use std::path::{Path, PathBuf};

use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use tokio::process::{Child, Command};

use crate::config::DesktopSource;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingState {
    Idle,
    Recording,
    Paused,
    Stopped,
}

impl Default for RecordingState {
    fn default() -> Self {
        Self::Idle
    }
}

#[derive(thiserror::Error, Debug, Clone)]
pub enum RecordingError {
    #[error("Failed to spawn pw-record: {0}")]
    Spawn(String),
    #[error("Failed to discover monitor source: {0}")]
    MonitorDiscovery(String),
    #[error("Signal error: {0}")]
    Signal(String),
    #[error("Missing dependencies: {0}")]
    MissingDeps(String),
    #[error("Rename failed: {0}")]
    Rename(String),
    #[error("Merge failed: {0}")]
    Merge(String),
    #[error("Concatenation failed: {0}")]
    Concat(String),
}

/// A recording session that supports segment-based pause/resume.
///
/// On pause, pw-record processes are SIGINT'd so they finalize WAV headers.
/// On resume, new pw-record processes are spawned writing to new segment files.
/// On stop, segments are concatenated into final output files.
pub struct RecordingSession {
    /// Current pw-record processes (None when paused).
    pub mic: Option<Child>,
    pub desktop: Option<Child>,

    /// Whether each track is enabled.
    pub record_mic: bool,
    pub record_desktop: bool,

    /// Segment file paths produced so far (in order), including the current one.
    pub mic_segments: Vec<PathBuf>,
    pub desktop_segments: Vec<PathBuf>,

    /// Base path stem without segment suffix (e.g. `/path/to/2024-01-01_mic`).
    pub mic_base: PathBuf,
    pub desktop_base: PathBuf,

    /// Cached monitor node name for AllOutput desktop mode (discovered once at start).
    pub monitor_source: Option<String>,

    /// Sample rate for spawning new pw-record instances.
    pub sample_rate: u32,

    /// None = default system mic.
    pub mic_source: Option<String>,

    /// Drives which desktop source to use on resume.
    pub desktop_source: DesktopSource,
}

impl Drop for RecordingSession {
    fn drop(&mut self) {
        // Best-effort cleanup: SIGINT any live pw-record processes.
        for child in [self.mic.as_ref(), self.desktop.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(id) = child.id() {
                let pid = Pid::from_raw(id as i32);
                let _ = signal::kill(pid, Signal::SIGINT);
            }
        }
    }
}

impl RecordingSession {
    /// Stop pw-record processes with SIGINT, wait for exit.
    ///
    /// pw-record finalizes WAV headers on SIGINT natively, so no post-fix needed.
    async fn graceful_stop(&mut self) -> Result<(), RecordingError> {
        if self.mic.is_none() && self.desktop.is_none() {
            return Ok(());
        }

        // SIGINT to stop recording.
        for child in [self.mic.as_ref(), self.desktop.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(id) = child.id() {
                let _ = signal::kill(Pid::from_raw(id as i32), Signal::SIGINT);
            }
        }

        // Wait for clean exit.
        if let Some(ref mut c) = self.mic {
            let _ = c.wait().await;
        }
        if let Some(ref mut c) = self.desktop {
            let _ = c.wait().await;
        }

        self.mic = None;
        self.desktop = None;

        Ok(())
    }

    /// Pause: stop pw-record processes gracefully, keeping segment files.
    pub async fn pause(&mut self) -> Result<(), RecordingError> {
        self.graceful_stop().await
    }

    /// Spawn new pw-record instances writing to fresh segment files.
    pub async fn resume(&mut self) -> Result<(), RecordingError> {
        let rate_arg = format!("--rate={}", self.sample_rate);

        if self.record_mic {
            let seg = self.mic_segments.len();
            let path = PathBuf::from(format!("{}_seg{seg}.wav", self.mic_base.display()));
            let mut cmd = Command::new("pw-record");
            if let Some(ref src) = self.mic_source {
                cmd.arg(format!("--target={src}"));
            }
            cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
            let child = cmd
                .spawn()
                .map_err(|e| RecordingError::Spawn(e.to_string()))?;
            self.mic_segments.push(path);
            self.mic = Some(child);
        }

        if self.record_desktop {
            let seg = self.desktop_segments.len();
            let path = PathBuf::from(format!("{}_seg{seg}.wav", self.desktop_base.display()));
            let (node_name, use_capture_sink) = match &self.desktop_source {
                DesktopSource::AllOutput => (
                    self.monitor_source
                        .as_deref()
                        .ok_or_else(|| {
                            RecordingError::MonitorDiscovery("No cached monitor source".into())
                        })?
                        .to_string(),
                    true,
                ),
                DesktopSource::Sink(name) => (name.clone(), true),
                DesktopSource::App(name) => (name.clone(), false),
            };
            let mut cmd = Command::new("pw-record");
            cmd.arg("--target").arg(&node_name);
            if use_capture_sink {
                cmd.arg("-P").arg(r#"{"stream.capture.sink":true}"#);
            }
            cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
            let child = cmd
                .spawn()
                .map_err(|e| RecordingError::Spawn(e.to_string()))?;
            self.desktop_segments.push(path);
            self.desktop = Some(child);
        }

        Ok(())
    }

    /// Stop: gracefully stop any live pw-record processes.
    pub async fn stop(&mut self) -> Result<(), RecordingError> {
        self.graceful_stop().await
    }
}

/// Discover the default audio sink node name for desktop audio capture.
///
/// Uses `wpctl inspect @DEFAULT_SINK@` to get the sink's `node.name`.
/// Pass the returned name to `pw-record --target=<node.name> -P '{"stream.capture.sink":true}'`
/// to capture from that sink's monitor ports (desktop loopback).
pub async fn discover_monitor_source() -> Result<String, RecordingError> {
    let output = Command::new("wpctl")
        .arg("inspect")
        .arg("@DEFAULT_SINK@")
        .output()
        .await
        .map_err(|e| RecordingError::MonitorDiscovery(e.to_string()))?;

    if !output.status.success() {
        return Err(RecordingError::MonitorDiscovery(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        // Lines look like: `  * node.name = "bluez_output.50_C2_ED_..."` or
        //                   `    node.name = "alsa_output.pci-..."`
        let trimmed = line.trim().trim_start_matches("* ");
        if let Some(rest) = trimmed.strip_prefix("node.name") {
            let after_eq = rest.trim().trim_start_matches('=').trim();
            if let Some(inner) = after_eq.strip_prefix('"') {
                if let Some(end) = inner.find('"') {
                    let name = &inner[..end];
                    if !name.is_empty() {
                        return Ok(name.to_string());
                    }
                }
            }
        }
    }

    Err(RecordingError::MonitorDiscovery(
        "wpctl inspect @DEFAULT_SINK@ did not contain node.name".into(),
    ))
}

/// Spawn recording processes and create a new recording session.
pub async fn spawn_recording(
    record_mic: bool,
    record_desktop: bool,
    mic_base: PathBuf,
    desktop_base: PathBuf,
    sample_rate: u32,
    mic_source: Option<String>,
    desktop_source: DesktopSource,
) -> Result<RecordingSession, RecordingError> {
    let rate_arg = format!("--rate={sample_rate}");

    // Resolve desktop monitor node name (discovery only needed for AllOutput).
    let monitor_source = if record_desktop {
        match &desktop_source {
            DesktopSource::AllOutput => Some(discover_monitor_source().await?),
            DesktopSource::Sink(_) | DesktopSource::App(_) => None,
        }
    } else {
        None
    };

    // Spawn mic.
    let mut mic_segments = Vec::new();
    let mic = if record_mic {
        let path = PathBuf::from(format!("{}_seg0.wav", mic_base.display()));
        let mut cmd = Command::new("pw-record");
        if let Some(ref src) = mic_source {
            cmd.arg(format!("--target={src}"));
        }
        cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        mic_segments.push(path);
        Some(child)
    } else {
        None
    };

    // Spawn desktop.
    let mut desktop_segments = Vec::new();
    let desktop = if record_desktop {
        let path = PathBuf::from(format!("{}_seg0.wav", desktop_base.display()));
        let (node_name, use_capture_sink) = match &desktop_source {
            DesktopSource::AllOutput => (
                monitor_source.as_deref().unwrap().to_string(),
                true,
            ),
            DesktopSource::Sink(name) => (name.clone(), true),
            DesktopSource::App(name) => (name.clone(), false),
        };
        let mut cmd = Command::new("pw-record");
        cmd.arg("--target").arg(&node_name);
        if use_capture_sink {
            cmd.arg("-P").arg(r#"{"stream.capture.sink":true}"#);
        }
        cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        desktop_segments.push(path);
        Some(child)
    } else {
        None
    };

    Ok(RecordingSession {
        mic,
        desktop,
        record_mic,
        record_desktop,
        mic_segments,
        desktop_segments,
        mic_base,
        desktop_base,
        monitor_source,
        sample_rate,
        mic_source,
        desktop_source,
    })
}

/// Concatenate WAV segment files into a single output file.
///
/// If only one segment exists, it is simply renamed.
/// If multiple segments exist, ffmpeg's concat demuxer is used (`-c copy`, lossless).
/// Segment files are removed after successful concatenation.
pub async fn concat_segments(
    segments: &[PathBuf],
    output: &Path,
) -> Result<(), RecordingError> {
    if segments.is_empty() {
        return Ok(());
    }

    if segments.len() == 1 {
        tokio::fs::rename(&segments[0], output)
            .await
            .map_err(|e| RecordingError::Concat(e.to_string()))?;
        return Ok(());
    }

    // Write concat list file for ffmpeg.
    let list_path = output.with_extension("concat.txt");
    let list_content: String = segments
        .iter()
        .map(|p| format!("file '{}'\n", p.display()))
        .collect();
    tokio::fs::write(&list_path, &list_content)
        .await
        .map_err(|e| RecordingError::Concat(e.to_string()))?;

    let result = Command::new("ffmpeg")
        .arg("-y")
        .arg("-f")
        .arg("concat")
        .arg("-safe")
        .arg("0")
        .arg("-i")
        .arg(&list_path)
        .arg("-c")
        .arg("copy")
        .arg(output)
        .output()
        .await
        .map_err(|e| RecordingError::Concat(e.to_string()))?;

    // Always clean up the list file.
    let _ = tokio::fs::remove_file(&list_path).await;

    if !result.status.success() {
        return Err(RecordingError::Concat(
            String::from_utf8_lossy(&result.stderr)
                .lines()
                .last()
                .unwrap_or("unknown ffmpeg error")
                .to_string(),
        ));
    }

    // Clean up segment files.
    for seg in segments {
        let _ = tokio::fs::remove_file(seg).await;
    }

    Ok(())
}

/// Mix mic and desktop recordings into a single file using ffmpeg.
///
/// Uses `amix` with `normalize=0` so volumes are summed rather than halved.
pub async fn merge_recordings(
    mic_path: &PathBuf,
    desktop_path: &PathBuf,
    merged_path: &PathBuf,
) -> Result<(), RecordingError> {
    let output = Command::new("ffmpeg")
        .arg("-y")
        .arg("-i").arg(mic_path)
        .arg("-i").arg(desktop_path)
        .arg("-filter_complex")
        .arg("[0:a][1:a]amix=inputs=2:duration=longest:normalize=0[aout]")
        .arg("-map").arg("[aout]")
        .arg(merged_path)
        .output()
        .await
        .map_err(|e| RecordingError::Merge(e.to_string()))?;

    if !output.status.success() {
        return Err(RecordingError::Merge(
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .last()
                .unwrap_or("unknown ffmpeg error")
                .to_string(),
        ));
    }

    Ok(())
}

/// Check that required external tools are available.
pub async fn check_dependencies() -> Result<(), RecordingError> {
    let mut missing = Vec::new();

    if Command::new("wpctl")
        .arg("--version")
        .output()
        .await
        .is_err()
    {
        missing.push("wpctl");
    }

    if Command::new("pw-record")
        .arg("--help")
        .output()
        .await
        .is_err()
    {
        missing.push("pw-record");
    }

    if Command::new("ffmpeg")
        .arg("-version")
        .output()
        .await
        .is_err()
    {
        missing.push("ffmpeg");
    }

    if missing.is_empty() {
        Ok(())
    } else {
        Err(RecordingError::MissingDeps(missing.join(", ")))
    }
}
