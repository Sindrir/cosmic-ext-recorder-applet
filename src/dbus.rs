// SPDX-License-Identifier: MPL-2.0

use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::Mutex;
use zbus::object_server::SignalEmitter;

use crate::config::Config as AppConfig;
use crate::recording::{self, RecordingProcesses, RecordingState};
use cosmic::cosmic_config::CosmicConfigEntry;

pub const DBUS_NAME: &str = "dev.sindreo.CosmicExtRecorderApplet";
pub const DBUS_PATH: &str = "/dev/sindreo/CosmicExtRecorderApplet";

// ── Server-side state ────────────────────────────────────────────────────────

#[derive(Default)]
pub struct DaemonInner {
    pub state: RecordingState,
    /// Taken out when stop begins — acts as a re-entry guard.
    pub processes: Option<RecordingProcesses>,
    pub mic_path: Option<PathBuf>,
    pub desktop_path: Option<PathBuf>,
    pub keep_individual_files: bool,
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

#[zbus::interface(name = "dev.sindreo.CosmicExtRecorderApplet1")]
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

        let mic_path = output_dir.join(format!("{base_name}_mic.wav"));
        let desktop_path = output_dir.join(format!("{base_name}_desktop.wav"));

        let procs = recording::spawn_recording(
            config.record_mic,
            config.record_desktop,
            mic_path.clone(),
            desktop_path.clone(),
            config.sample_rate.as_u32(),
        )
        .await
        .map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;

        inner.processes = Some(procs);
        inner.mic_path = if config.record_mic { Some(mic_path) } else { None };
        inner.desktop_path = if config.record_desktop { Some(desktop_path) } else { None };
        inner.keep_individual_files = config.keep_individual_files;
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
        if let Some(ref p) = inner.processes {
            p.pause().map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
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
        if let Some(ref p) = inner.processes {
            p.resume().map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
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
        // Take the processes out — this acts as a re-entry guard.
        let (mut procs, mic_path, desktop_path, keep_individual_files) = {
            let mut inner = self.inner.lock().await;
            if inner.processes.is_none() {
                return Ok(());
            }
            (
                inner.processes.take().unwrap(),
                inner.mic_path.clone(),
                inner.desktop_path.clone(),
                inner.keep_individual_files,
            )
        };

        let conn = ctxt.connection().clone();
        let inner_arc = self.inner.clone();

        tokio::spawn(async move {
            let stop_err = procs.stop().await.err();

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

            if let Some(e) = stop_err {
                Self::recording_error(&signal_ctxt, &e.to_string()).await.ok();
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
        });

        Ok(())
    }
}

// ── Client proxy (used by the applet) ────────────────────────────────────────
//
// Properties are NOT declared here to avoid naming conflicts with the
// auto-generated signal receiver. State is read via the `current_state` method.

#[zbus::proxy(
    interface = "dev.sindreo.CosmicExtRecorderApplet1",
    default_service = "dev.sindreo.CosmicExtRecorderApplet",
    default_path = "/dev/sindreo/CosmicExtRecorderApplet",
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
    fn recording_error(&self, message: &str) -> zbus::Result<()>;
}
