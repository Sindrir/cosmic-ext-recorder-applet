// SPDX-License-Identifier: MPL-2.0

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;
use zbus::object_server::SignalEmitter;

use crate::config::Config as AppConfig;
use crate::recording::{self, RecordingSession, RecordingState};
use cosmic::cosmic_config::CosmicConfigEntry;

pub const DBUS_NAME: &str = "dev.sindrir.CosmicExtRecorderApplet";
pub const DBUS_PATH: &str = "/dev/sindrir/CosmicExtRecorderApplet";

// ── Server-side state ────────────────────────────────────────────────────────

#[derive(Default)]
pub struct DaemonInner {
    pub state: RecordingState,
    /// Taken out when stop begins — acts as a re-entry guard.
    pub session: Option<RecordingSession>,
    /// Final output paths (after concatenation).
    pub mic_path: Option<PathBuf>,
    pub desktop_path: Option<PathBuf>,
    pub keep_individual_files: bool,
    pub transcribe_on_stop: bool,
}

// ── Server interface ─────────────────────────────────────────────────────────

pub struct RecorderInterface {
    inner: Arc<Mutex<DaemonInner>>,
}

impl RecorderInterface {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(DaemonInner::default())),
        }
    }
}

#[zbus::interface(name = "dev.sindrir.CosmicExtRecorderApplet1")]
impl RecorderInterface {
    // ── Signals ──────────────────────────────────────────────────────────────

    /// Emitted whenever the daemon's recording state changes.
    /// `state` is one of: "Idle", "Recording", "Paused".
    #[zbus(signal)]
    pub async fn state_changed(ctxt: &SignalEmitter<'_>, state: &str) -> zbus::Result<()>;

    /// Emitted once after a recording session finishes and files are finalised.
    /// Empty string means the file was not produced (source disabled or error).
    #[zbus(signal)]
    pub async fn recording_stopped(
        ctxt: &SignalEmitter<'_>,
        merged_path: &str,
        mic_path: &str,
        desktop_path: &str,
    ) -> zbus::Result<()>;

    /// Emitted when transcription completes for a recording.
    #[zbus(signal)]
    pub async fn transcription_complete(
        ctxt: &SignalEmitter<'_>,
        audio_path: &str,
        text: &str,
    ) -> zbus::Result<()>;

    /// Emitted when a non-fatal error occurs (e.g. ffmpeg merge failed).
    #[zbus(signal)]
    pub async fn recording_error(ctxt: &SignalEmitter<'_>, message: &str) -> zbus::Result<()>;

    // ── Methods ───────────────────────────────────────────────────────────────

    /// Returns the current recording state: "Idle", "Recording", or "Paused".
    async fn current_state(&self) -> String {
        match self.inner.lock().await.state {
            RecordingState::Idle | RecordingState::Stopped => "Idle",
            RecordingState::Recording => "Recording",
            RecordingState::Paused => "Paused",
        }
        .to_string()
    }

    async fn start(
        &self,
        #[zbus(signal_context)] ctxt: SignalEmitter<'_>,
        base_name: String,
    ) -> zbus::fdo::Result<()> {
        let mut inner = self.inner.lock().await;

        if inner.state != RecordingState::Idle {
            return Err(zbus::fdo::Error::Failed("Already recording".into()));
        }

        // Read current config.
        let config = cosmic::cosmic_config::Config::new(crate::APP_ID, AppConfig::VERSION)
            .map(|ctx| match AppConfig::get_entry(&ctx) {
                Ok(c) => c,
                Err((_, c)) => c,
            })
            .unwrap_or_default();

        if !config.record_mic && !config.record_desktop {
            return Err(zbus::fdo::Error::Failed(
                "Enable at least one audio source.".into(),
            ));
        }

        recording::check_dependencies()
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;

        let output_dir = PathBuf::from(&config.output_directory);
        tokio::fs::create_dir_all(&output_dir)
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;

        // Base paths for segments (e.g. /path/to/2024-01-01_mic).
        let mic_base = output_dir.join(format!("{base_name}_mic"));
        let desktop_base = output_dir.join(format!("{base_name}_desktop"));

        let session = recording::spawn_recording(
            config.record_mic,
            config.record_desktop,
            mic_base,
            desktop_base,
            config.sample_rate.as_u32(),
        )
        .await
        .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;

        // Final output paths (after concatenation of segments).
        inner.mic_path = if config.record_mic {
            Some(output_dir.join(format!("{base_name}_mic.wav")))
        } else {
            None
        };
        inner.desktop_path = if config.record_desktop {
            Some(output_dir.join(format!("{base_name}_desktop.wav")))
        } else {
            None
        };
        inner.session = Some(session);
        inner.keep_individual_files = config.keep_individual_files;
        inner.transcribe_on_stop = config.transcribe_on_stop;
        inner.state = RecordingState::Recording;

        Self::state_changed(&ctxt, "Recording")
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;

        Ok(())
    }

    async fn pause(
        &self,
        #[zbus(signal_context)] ctxt: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let mut inner = self.inner.lock().await;
        if inner.state != RecordingState::Recording {
            return Ok(());
        }
        if let Some(ref mut session) = inner.session {
            session
                .pause()
                .await
                .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        }
        inner.state = RecordingState::Paused;
        drop(inner);

        Self::state_changed(&ctxt, "Paused")
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(())
    }

    async fn resume(
        &self,
        #[zbus(signal_context)] ctxt: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let mut inner = self.inner.lock().await;
        if inner.state != RecordingState::Paused {
            return Ok(());
        }
        if let Some(ref mut session) = inner.session {
            session
                .resume()
                .await
                .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        }
        inner.state = RecordingState::Recording;
        drop(inner);

        Self::state_changed(&ctxt, "Recording")
            .await
            .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        Ok(())
    }

    async fn stop(
        &self,
        #[zbus(signal_context)] ctxt: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        // Take the session out — this acts as a re-entry guard.
        let (mut session, mic_path, desktop_path, keep_individual_files, transcribe_on_stop) = {
            let mut inner = self.inner.lock().await;
            if inner.session.is_none() {
                return Ok(());
            }
            (
                inner.session.take().unwrap(),
                inner.mic_path.clone(),
                inner.desktop_path.clone(),
                inner.keep_individual_files,
                inner.transcribe_on_stop,
            )
        };

        let conn = ctxt.connection().clone();
        let inner_arc = self.inner.clone();

        tokio::spawn(async move {
            // Stop any live pw-record processes.
            let stop_err = session.stop().await.err();

            // Concatenate segments into final per-track files.
            let mic_concat_err = if let Some(ref path) = mic_path {
                recording::concat_segments(&session.mic_segments, path)
                    .await
                    .err()
            } else {
                None
            };

            let desktop_concat_err = if let Some(ref path) = desktop_path {
                recording::concat_segments(&session.desktop_segments, path)
                    .await
                    .err()
            } else {
                None
            };

            // Merge if both tracks are present.
            let merged_path = match (mic_path.as_ref(), desktop_path.as_ref()) {
                (Some(mic), Some(desk)) if mic.exists() && desk.exists() => {
                    let dir = mic.parent().unwrap_or(std::path::Path::new("."));
                    let base = mic
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("recording")
                        .trim_end_matches("_mic");
                    let out = if keep_individual_files {
                        dir.join(format!("{base}_merged.wav"))
                    } else {
                        dir.join(format!("{base}.wav"))
                    };
                    match recording::merge_recordings(mic, desk, &out).await {
                        Ok(()) => Some(out),
                        Err(_) => None,
                    }
                }
                _ => None,
            };

            // Delete individual tracks if merge succeeded and user wants merged-only.
            let individual_deleted = if merged_path.is_some() && !keep_individual_files {
                if let Some(ref p) = mic_path {
                    let _ = tokio::fs::remove_file(p).await;
                }
                if let Some(ref p) = desktop_path {
                    let _ = tokio::fs::remove_file(p).await;
                }
                true
            } else {
                false
            };

            {
                let mut inner = inner_arc.lock().await;
                inner.state = RecordingState::Idle;
                inner.mic_path = None;
                inner.desktop_path = None;
            }

            let signal_ctxt = SignalEmitter::new(&conn, DBUS_PATH).unwrap();

            // Report errors.
            if let Some(e) = stop_err {
                Self::recording_error(&signal_ctxt, &e.to_string())
                    .await
                    .ok();
            }
            if let Some(e) = mic_concat_err {
                Self::recording_error(&signal_ctxt, &format!("Mic concat: {e}"))
                    .await
                    .ok();
            }
            if let Some(e) = desktop_concat_err {
                Self::recording_error(&signal_ctxt, &format!("Desktop concat: {e}"))
                    .await
                    .ok();
            }

            let eff_mic = if individual_deleted {
                ""
            } else {
                mic_path.as_ref().and_then(|p| p.to_str()).unwrap_or("")
            };
            let eff_desktop = if individual_deleted {
                ""
            } else {
                desktop_path.as_ref().and_then(|p| p.to_str()).unwrap_or("")
            };
            let eff_merged = merged_path.as_ref().and_then(|p| p.to_str()).unwrap_or("");

            Self::recording_stopped(&signal_ctxt, eff_merged, eff_mic, eff_desktop)
                .await
                .ok();
            Self::state_changed(&signal_ctxt, "Idle").await.ok();

            // Trigger transcription via the transcriber daemon (fire-and-forget).
            if transcribe_on_stop {
                // Determine output directory from one of the track paths.
                let output_dir = mic_path
                    .as_ref()
                    .or(desktop_path.as_ref())
                    .and_then(|p| p.parent())
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();

                // Submit multi-track job with individual track files.
                let mic_for_job = if !individual_deleted { eff_mic } else { "" };
                let desktop_for_job = if !individual_deleted { eff_desktop } else { "" };

                // If individual files were deleted, fall back to merged file.
                let (mic_arg, desktop_arg) = if !mic_for_job.is_empty()
                    || !desktop_for_job.is_empty()
                {
                    (
                        if mic_for_job.is_empty() {
                            None
                        } else {
                            Some(mic_for_job)
                        },
                        if desktop_for_job.is_empty() {
                            None
                        } else {
                            Some(desktop_for_job)
                        },
                    )
                } else if !eff_merged.is_empty() {
                    // Only merged file available — submit as single track.
                    (Some(eff_merged), None)
                } else {
                    (None, None)
                };

                if mic_arg.is_some() || desktop_arg.is_some() {
                    let stages = vec!["transcribe", "diarize", "label", "summarize"];
                    match submit_transcription_job(
                        &conn,
                        mic_arg.as_deref(),
                        desktop_arg.as_deref(),
                        &output_dir,
                        &stages,
                        "no",
                    )
                    .await
                    {
                        Ok(job_id) => {
                            eprintln!("Transcription job submitted: {job_id}");
                        }
                        Err(e) => {
                            Self::recording_error(
                                &signal_ctxt,
                                &format!("Transcription job submission failed: {e}"),
                            )
                            .await
                            .ok();
                        }
                    }
                }
            }
        });

        Ok(())
    }
}

// ── Transcriber D-Bus client ──────────────────────────────────────────────────

const TRANSCRIBER_DBUS_NAME: &str = "dev.sindrir.Transcriber";
const TRANSCRIBER_DBUS_PATH: &str = "/dev/sindrir/Transcriber";

/// Submit a pipeline job to the transcriber daemon via SubmitJob.
/// Sends both mic and desktop tracks (when available) and the requested stages.
/// This triggers D-Bus activation if the daemon isn't running.
async fn submit_transcription_job(
    conn: &zbus::Connection,
    mic_path: Option<&str>,
    desktop_path: Option<&str>,
    output_dir: &str,
    stages: &[&str],
    language: &str,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let proxy = zbus::Proxy::new(
        conn,
        TRANSCRIBER_DBUS_NAME,
        TRANSCRIBER_DBUS_PATH,
        "dev.sindrir.Transcriber1",
    )
    .await?;

    let mut tracks = Vec::new();
    if let Some(mic) = mic_path {
        if !mic.is_empty() {
            tracks.push(serde_json::json!({
                "path": mic,
                "label": "mic",
                "speaker_hint": "self"
            }));
        }
    }
    if let Some(desktop) = desktop_path {
        if !desktop.is_empty() {
            tracks.push(serde_json::json!({
                "path": desktop,
                "label": "desktop"
            }));
        }
    }

    if tracks.is_empty() {
        return Err("No audio tracks to transcribe".into());
    }

    let job_json = serde_json::json!({
        "tracks": tracks,
        "stages": stages,
        "options": {
            "language": language,
            "output_dir": output_dir,
            "output_formats": ["txt", "json"]
        }
    });

    let job_id: String = proxy
        .call("SubmitJob", &(job_json.to_string(),))
        .await?;
    Ok(job_id)
}

/// Backward-compatible: call the transcriber daemon's Transcribe method.
/// This triggers D-Bus activation if the daemon isn't running.
#[allow(dead_code)]
async fn request_transcription(
    conn: &zbus::Connection,
    audio_path: &str,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let proxy = zbus::Proxy::new(
        conn,
        TRANSCRIBER_DBUS_NAME,
        TRANSCRIBER_DBUS_PATH,
        "dev.sindrir.Transcriber1",
    )
    .await?;

    let text: String = proxy.call("Transcribe", &(audio_path,)).await?;
    Ok(text)
}

// ── Client proxy (used by the applet) ────────────────────────────────────────
//
// Properties are NOT declared here to avoid naming conflicts with the
// auto-generated signal receiver. State is read via the `current_state` method.

#[zbus::proxy(
    interface = "dev.sindrir.CosmicExtRecorderApplet1",
    default_service = "dev.sindrir.CosmicExtRecorderApplet",
    default_path = "/dev/sindrir/CosmicExtRecorderApplet",
    gen_blocking = false
)]
pub trait RecorderDaemon {
    async fn start(&self, base_name: &str) -> zbus::Result<()>;
    async fn stop(&self) -> zbus::Result<()>;
    async fn pause(&self) -> zbus::Result<()>;
    async fn resume(&self) -> zbus::Result<()>;
    async fn current_state(&self) -> zbus::Result<String>;

    #[zbus(signal)]
    fn state_changed(&self, state: &str) -> zbus::Result<()>;

    #[zbus(signal)]
    fn recording_stopped(
        &self,
        merged_path: &str,
        mic_path: &str,
        desktop_path: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn transcription_complete(
        &self,
        audio_path: &str,
        text: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    fn recording_error(&self, message: &str) -> zbus::Result<()>;
}
