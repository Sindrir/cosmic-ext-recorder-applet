// SPDX-License-Identifier: MPL-2.0

use std::path::PathBuf;

use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;
use tokio::process::{Child, Command};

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
    #[error("Failed to spawn parec: {0}")]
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
}

pub struct RecordingProcesses {
    pub mic: Option<Child>,
    pub desktop: Option<Child>,
}

impl Drop for RecordingProcesses {
    fn drop(&mut self) {
        // Best-effort cleanup: send SIGINT so parec finalizes WAV headers.
        // Resume first in case the processes are SIGSTOP'd (signal not delivered to stopped procs).
        for child in [self.mic.as_ref(), self.desktop.as_ref()]
            .into_iter()
            .flatten()
        {
            if let Some(id) = child.id() {
                let pid = Pid::from_raw(id as i32);
                let _ = signal::kill(pid, Signal::SIGCONT);
                let _ = signal::kill(pid, Signal::SIGINT);
            }
        }
    }
}

impl RecordingProcesses {
    fn send_signal(&self, sig: Signal) -> Result<(), RecordingError> {
        if let Some(ref child) = self.mic {
            if let Some(id) = child.id() {
                signal::kill(Pid::from_raw(id as i32), sig)
                    .map_err(|e| RecordingError::Signal(e.to_string()))?;
            }
        }
        if let Some(ref child) = self.desktop {
            if let Some(id) = child.id() {
                signal::kill(Pid::from_raw(id as i32), sig)
                    .map_err(|e| RecordingError::Signal(e.to_string()))?;
            }
        }
        Ok(())
    }

    pub fn pause(&self) -> Result<(), RecordingError> {
        self.send_signal(Signal::SIGSTOP)
    }

    pub fn resume(&self) -> Result<(), RecordingError> {
        self.send_signal(Signal::SIGCONT)
    }

    pub async fn stop(&mut self) -> Result<(), RecordingError> {
        // Resume first in case processes are paused (SIGINT won't be delivered to stopped procs)
        let _ = self.send_signal(Signal::SIGCONT);
        self.send_signal(Signal::SIGINT)?;

        // Wait for processes to finalize WAV headers
        if let Some(ref mut child) = self.mic {
            let _ = child.wait().await;
        }
        if let Some(ref mut child) = self.desktop {
            let _ = child.wait().await;
        }
        Ok(())
    }
}

/// Discover the PulseAudio monitor source name for desktop audio capture.
///
/// Returns `<default-sink>.monitor` — the PulseAudio monitor source name.
/// This is passed to `parec --device`, which speaks the PulseAudio API and
/// natively understands monitor sources.
pub async fn discover_monitor_source() -> Result<String, RecordingError> {
    let output = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .await
        .map_err(|e| RecordingError::MonitorDiscovery(e.to_string()))?;

    if !output.status.success() {
        return Err(RecordingError::MonitorDiscovery(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }

    let sink = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if sink.is_empty() {
        return Err(RecordingError::MonitorDiscovery(
            "pactl returned empty sink name".into(),
        ));
    }

    Ok(format!("{sink}.monitor"))
}

/// Spawn recording processes based on configuration.
pub async fn spawn_recording(
    record_mic: bool,
    record_desktop: bool,
    mic_path: PathBuf,
    desktop_path: PathBuf,
    sample_rate: u32,
) -> Result<RecordingProcesses, RecordingError> {
    let rate_arg = format!("--rate={sample_rate}");

    let mic = if record_mic {
        let child = Command::new("parec")
            .arg("--file-format=wav")
            .arg(&rate_arg)
            .arg("--channels=1")
            .arg(&mic_path)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        Some(child)
    } else {
        None
    };

    let desktop = if record_desktop {
        let monitor = discover_monitor_source().await?;
        let child = Command::new("parec")
            .arg("--device")
            .arg(&monitor)
            .arg("--file-format=wav")
            .arg(&rate_arg)
            .arg("--channels=1")
            .arg(&desktop_path)
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        Some(child)
    } else {
        None
    };

    Ok(RecordingProcesses { mic, desktop })
}

/// Mix mic and desktop recordings into a single file using ffmpeg.
///
/// Uses `amix` with `normalize=0` so volumes are summed rather than halved.
/// Returns the merged output path, or None if ffmpeg is unavailable.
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

    if Command::new("pactl")
        .arg("--version")
        .output()
        .await
        .is_err()
    {
        missing.push("pactl");
    }

    if Command::new("parec")
        .arg("--help")
        .output()
        .await
        .is_err()
    {
        missing.push("parec");
    }

    if missing.is_empty() {
        Ok(())
    } else {
        Err(RecordingError::MissingDeps(missing.join(", ")))
    }
}
