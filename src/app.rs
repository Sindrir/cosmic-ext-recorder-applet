// SPDX-License-Identifier: MPL-2.0

use std::path::PathBuf;
use std::time::Duration;

use crate::audio_devices::{AudioDevice, DeviceKind};
use crate::config::{Config, DesktopSource, SampleRate};
use crate::dbus::RecorderDaemonProxy;
use crate::fl;
use crate::recording::discover_monitor_source;
use crate::recording::RecordingState;
use crate::volume_monitor::MonitorTarget;
use crate::vu_bar::{vu_bar_popup, PeakMeter};
use cosmic::applet::{menu_button, padded_control};
use cosmic::cosmic_config::{self, CosmicConfigEntry};
use cosmic::iced::{window::Id, Limits, Subscription};
use cosmic::iced_winit::commands::popup::{destroy_popup, get_popup};
use cosmic::prelude::*;
use cosmic::widget;
use cosmic::widget::divider;
use cosmic::widget::segmented_button;
use futures_util::StreamExt;
use zbus;

/// Red filled circle with red ring — classic record icon.
const RECORDING_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <circle cx="8" cy="8" r="6" fill="none" stroke="#e61a1a" stroke-width="1.5"/>
  <circle cx="8" cy="8" r="3.5" fill="#e61a1a"/>
</svg>"##;

/// Desaturated red circle — start/record button for the popup.
/// Same inner circle size as RECORDING_SVG (r=4.5 in a 16x16 viewBox).
const START_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <circle cx="8" cy="8" r="4.5" fill="#b04040"/>
</svg>"##;

/// Build a pause SVG with the given bar color (hex like "#ffffff").
fn paused_svg(bar_color: &str) -> Vec<u8> {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">
  <circle cx="8" cy="8" r="6" fill="none" stroke="#e61a1a" stroke-width="1.5"/>
  <rect x="5" y="4.5" width="2.2" height="7" rx="0.5" fill="{bar_color}"/>
  <rect x="8.8" y="4.5" width="2.2" height="7" rx="0.5" fill="{bar_color}"/>
</svg>"##
    )
    .into_bytes()
}

#[derive(Default)]
pub struct AppModel {
    core: cosmic::Core,
    popup: Option<Id>,
    config: Config,
    config_handler: Option<cosmic_config::Config>,
    state: RecordingState,
    elapsed_secs: u64,
    custom_filename: String,
    rename_input: String,
    mic_path: Option<PathBuf>,
    desktop_path: Option<PathBuf>,
    merged_path: Option<PathBuf>,
    error_message: Option<String>,
    settings_open: bool,
    sources_open: bool,
    available_mics: Vec<AudioDevice>,
    available_desktop_sources: Vec<AudioDevice>,
    devices_loading: bool,
    sample_rate_model: segmented_button::SingleSelectModel,
    active_recording_label: String,
    mic: PeakMeter,
    desktop: PeakMeter,
}

#[derive(Debug, Clone)]
pub enum Message {
    TogglePopup,
    PopupClosed(Id),
    UpdateConfig(Config),

    // Recording controls — sent to daemon via D-Bus
    StartRecording,
    PauseRecording,
    ResumeRecording,
    StopRecording,

    // Signals received from daemon
    DaemonStateChanged(String),
    DaemonRecordingStopped {
        merged_path: String,
        mic_path: String,
        desktop_path: String,
    },

    // Timer
    TimerTick,

    // Filename / rename
    CustomFilenameChanged(String),
    RenameInputChanged(String),
    RenameRecording,
    RenameDone,
    DismissStoppedPrompt,

    // Settings accordion
    ToggleSettings,
    SampleRateChanged(segmented_button::Entity),

    // Sources accordion
    ToggleSources,
    RefreshDevices,
    DevicesLoaded(Vec<AudioDevice>),
    MicSourceChanged(Option<String>),
    DesktopSourceChanged(DesktopSource),

    // Config toggles
    ToggleRecordMic(bool),
    ToggleRecordDesktop(bool),
    ToggleKeepIndividualFiles(bool),
    ToggleTranscribeOnStop(bool),

    // Errors
    RecordingError(String),
    DismissError,

    // VU meter
    MicLevel(f32),
    DesktopLevel(f32),
    PeakDecayTick,
    /// No-op frame advance — keeps the popup canvas commit loop alive.
    Redraw,

    /// No-op — returned from Tasks whose result is handled via D-Bus signals.
    Noop,
}

impl cosmic::Application for AppModel {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;

    const APP_ID: &'static str = "dev.sindrir.CosmicExtRecorderApplet";

    fn core(&self) -> &cosmic::Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(
        core: cosmic::Core,
        _flags: Self::Flags,
    ) -> (Self, Task<cosmic::Action<Self::Message>>) {
        let (config, config_handler) = match cosmic_config::Config::new(Self::APP_ID, Config::VERSION)
        {
            Ok(ctx) => {
                let cfg = match Config::get_entry(&ctx) {
                    Ok(c) => c,
                    Err((_, c)) => c,
                };
                (cfg, Some(ctx))
            }
            Err(_) => (Config::default(), None),
        };

        let sample_rate_model = build_rate_model(config.sample_rate);
        let app = AppModel {
            core,
            config_handler,
            sample_rate_model,
            config,
            ..Default::default()
        };

        (app, Task::none())
    }

    fn on_close_requested(&self, id: Id) -> Option<Message> {
        Some(Message::PopupClosed(id))
    }

    fn view(&self) -> Element<'_, Self::Message> {
        let icon_handle = match self.state {
            RecordingState::Recording => {
                cosmic::widget::icon::from_svg_bytes(RECORDING_SVG)
            }
            RecordingState::Paused => {
                let srgba = cosmic::theme::active().cosmic().background.on;
                let color = format!(
                    "#{:02x}{:02x}{:02x}",
                    (srgba.red * 255.0) as u8,
                    (srgba.green * 255.0) as u8,
                    (srgba.blue * 255.0) as u8,
                );
                cosmic::widget::icon::from_svg_bytes(paused_svg(&color))
            }
            _ => {
                return self
                    .core
                    .applet
                    .icon_button("audio-input-microphone-symbolic")
                    .on_press(Message::TogglePopup)
                    .into();
            }
        };
        self.core
            .applet
            .icon_button_from_handle(icon_handle)
            .on_press(Message::TogglePopup)
            .into()
    }

    fn view_window(&self, _id: Id) -> Element<'_, Self::Message> {
        let content = match self.state {
            RecordingState::Idle => self.view_idle(),
            RecordingState::Recording => self.view_recording(),
            RecordingState::Paused => self.view_paused(),
            RecordingState::Stopped => self.view_stopped(),
        };
        self.core.applet.popup_container(content).into()
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subs = vec![
            self.core()
                .watch_config::<Config>(Self::APP_ID)
                .map(|u| Message::UpdateConfig(u.config)),
            daemon_subscription(),
        ];

        if self.state == RecordingState::Recording {
            subs.push(
                cosmic::iced::time::every(Duration::from_secs(1)).map(|_| Message::TimerTick),
            );
            // Drive peak-hold decay at ~60 Hz (stable regardless of focus).
            subs.push(
                cosmic::iced::time::every(Duration::from_millis(16))
                    .map(|_| Message::PeakDecayTick),
            );
            // Keep the popup canvas commit loop alive via frame callbacks.
            subs.push(
                cosmic::iced::window::wayland_frames().map(|_| Message::Redraw),
            );
            if self.config.record_mic {
                let target = match &self.config.mic_source {
                    None => MonitorTarget::DefaultMic,
                    Some(name) => MonitorTarget::Mic(name.clone()),
                };
                subs.push(mic_monitor_subscription(target));
            }
            if self.config.record_desktop {
                let target = match &self.config.desktop_source {
                    DesktopSource::AllOutput => MonitorTarget::DesktopAll,
                    DesktopSource::Sink(name) => MonitorTarget::DesktopSink(name.clone()),
                    DesktopSource::App(name) => MonitorTarget::DesktopApp(name.clone()),
                };
                subs.push(desktop_monitor_subscription(target));
            }
        }

        Subscription::batch(subs)
    }

    fn update(&mut self, message: Self::Message) -> Task<cosmic::Action<Self::Message>> {
        match message {
            Message::TogglePopup => {
                return if let Some(p) = self.popup.take() {
                    destroy_popup(p)
                } else {
                    let new_id = Id::unique();
                    self.popup.replace(new_id);
                    let mut popup_settings = self.core.applet.get_popup_settings(
                        self.core.main_window_id().unwrap(),
                        new_id,
                        None,
                        None,
                        None,
                    );
                    popup_settings.positioner.size_limits = Limits::NONE
                        .max_width(372.0)
                        .min_width(300.0)
                        .min_height(200.0)
                        .max_height(1080.0);
                    get_popup(popup_settings)
                };
            }

            Message::PopupClosed(id) => {
                if self.popup.as_ref() == Some(&id) {
                    self.popup = None;
                }
            }

            Message::UpdateConfig(config) => {
                self.sample_rate_model = build_rate_model(config.sample_rate);
                self.config = config;
            }

            Message::ToggleSettings => {
                self.settings_open = !self.settings_open;
            }

            Message::ToggleSources => {
                self.sources_open = !self.sources_open;
                if self.sources_open {
                    self.devices_loading = true;
                    return Task::perform(
                        crate::audio_devices::list_audio_devices(),
                        |result| {
                            cosmic::Action::App(match result {
                                Ok(devices) => Message::DevicesLoaded(devices),
                                Err(e) => Message::RecordingError(e),
                            })
                        },
                    );
                }
            }

            Message::RefreshDevices => {
                self.devices_loading = true;
                return Task::perform(
                    crate::audio_devices::list_audio_devices(),
                    |result| {
                        cosmic::Action::App(match result {
                            Ok(devices) => Message::DevicesLoaded(devices),
                            Err(e) => Message::RecordingError(e),
                        })
                    },
                );
            }

            Message::DevicesLoaded(devices) => {
                self.available_mics = devices
                    .iter()
                    .filter(|d| d.kind == DeviceKind::MicSource)
                    .cloned()
                    .collect();
                self.available_desktop_sources = devices
                    .iter()
                    .filter(|d| {
                        matches!(d.kind, DeviceKind::RunningApp | DeviceKind::OutputSink)
                    })
                    .cloned()
                    .collect();
                self.devices_loading = false;
            }

            Message::MicSourceChanged(source) => {
                self.config.mic_source = source;
                self.save_config();
            }

            Message::DesktopSourceChanged(source) => {
                self.config.desktop_source = source;
                self.save_config();
            }

            Message::SampleRateChanged(id) => {
                self.sample_rate_model.activate(id);
                if let Some(&rate) = self.sample_rate_model.data::<SampleRate>(id) {
                    self.config.sample_rate = rate;
                    self.save_config();
                }
            }

            Message::ToggleRecordMic(val) => {
                self.config.record_mic = val;
                self.save_config();
            }

            Message::ToggleRecordDesktop(val) => {
                self.config.record_desktop = val;
                self.save_config();
            }

            Message::ToggleKeepIndividualFiles(val) => {
                self.config.keep_individual_files = val;
                self.save_config();
            }

            Message::ToggleTranscribeOnStop(val) => {
                self.config.transcribe_on_stop = val;
                self.save_config();
            }

            Message::CustomFilenameChanged(val) => {
                self.custom_filename = val;
            }

            Message::StartRecording => {
                let base_name = if self.custom_filename.trim().is_empty() {
                    chrono::Local::now().format("%Y-%m-%dT%H-%M-%S").to_string()
                } else {
                    self.custom_filename.trim().to_string()
                };

                self.active_recording_label = base_name.clone();

                return Task::perform(
                    async move {
                        let conn = zbus::Connection::session().await?;
                        let proxy = RecorderDaemonProxy::new(&conn).await?;
                        proxy.start(&base_name).await
                    },
                    |result| {
                        cosmic::Action::App(match result {
                            Ok(()) => Message::Noop,
                            Err(e) => Message::RecordingError(e.to_string()),
                        })
                    },
                );
            }

            Message::PauseRecording => {
                return Task::perform(
                    async {
                        let conn = zbus::Connection::session().await?;
                        let proxy = RecorderDaemonProxy::new(&conn).await?;
                        proxy.pause().await
                    },
                    |result| {
                        cosmic::Action::App(match result {
                            Ok(()) => Message::Noop,
                            Err(e) => Message::RecordingError(e.to_string()),
                        })
                    },
                );
            }

            Message::ResumeRecording => {
                return Task::perform(
                    async {
                        let conn = zbus::Connection::session().await?;
                        let proxy = RecorderDaemonProxy::new(&conn).await?;
                        proxy.resume().await
                    },
                    |result| {
                        cosmic::Action::App(match result {
                            Ok(()) => Message::Noop,
                            Err(e) => Message::RecordingError(e.to_string()),
                        })
                    },
                );
            }

            Message::StopRecording => {
                return Task::perform(
                    async {
                        let conn = zbus::Connection::session().await?;
                        let proxy = RecorderDaemonProxy::new(&conn).await?;
                        proxy.stop().await
                    },
                    |result| {
                        cosmic::Action::App(match result {
                            Ok(()) => Message::Noop,
                            Err(e) => Message::RecordingError(e.to_string()),
                        })
                    },
                );
            }

            // ── Daemon signal handlers ────────────────────────────────────────

            Message::DaemonStateChanged(state) => {
                match state.as_str() {
                    "Recording" => {
                        // Only reset on fresh start (from Idle), not on resume (from Paused).
                        if self.state != RecordingState::Paused {
                            self.elapsed_secs = 0;
                            self.mic_path = None;
                            self.desktop_path = None;
                            self.merged_path = None;
                            self.error_message = None;
                            self.mic = PeakMeter::default();
                            self.desktop = PeakMeter::default();
                        }
                        self.state = RecordingState::Recording;
                    }
                    "Paused" => {
                        self.state = RecordingState::Paused;
                    }
                    _ => {
                        // "Idle" or unknown — reset if we weren't already showing
                        // the Stopped view (which the applet manages locally).
                        if self.state != RecordingState::Stopped {
                            self.state = RecordingState::Idle;
                            self.active_recording_label.clear();
                        }
                    }
                }
            }

            Message::DaemonRecordingStopped {
                merged_path,
                mic_path,
                desktop_path,
            } => {
                self.state = RecordingState::Stopped;
                self.merged_path =
                    if merged_path.is_empty() { None } else { Some(PathBuf::from(merged_path)) };
                self.mic_path =
                    if mic_path.is_empty() { None } else { Some(PathBuf::from(mic_path)) };
                self.desktop_path =
                    if desktop_path.is_empty() { None } else { Some(PathBuf::from(desktop_path)) };
                self.rename_input.clear();
            }

            // ── Timer ─────────────────────────────────────────────────────────

            Message::TimerTick => {
                if self.state == RecordingState::Recording {
                    self.elapsed_secs += 1;
                }
            }

            // ── Rename ────────────────────────────────────────────────────────

            Message::RenameInputChanged(val) => {
                self.rename_input = val;
            }

            Message::RenameRecording => {
                let new_name = self.rename_input.trim().to_string();
                if new_name.is_empty() {
                    self.state = RecordingState::Idle;
                    return Task::none();
                }

                let mic_path = self.mic_path.clone();
                let desktop_path = self.desktop_path.clone();
                let merged_path = self.merged_path.clone();
                let keep_individual_files = self.config.keep_individual_files;
                let transcribe_on_stop = self.config.transcribe_on_stop;

                return Task::perform(
                    async move {
                        use crate::recording::RecordingError;

                        let appended =
                            |old: &std::path::Path, suffix: &str| -> std::path::PathBuf {
                                let dir =
                                    old.parent().unwrap_or(std::path::Path::new("."));
                                let stem = old
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("recording");
                                let base = stem.strip_suffix(suffix).unwrap_or(stem);
                                dir.join(format!("{base}_{new_name}{suffix}.wav"))
                            };

                        let new_mic: Option<PathBuf> = if let Some(ref old) = mic_path {
                            if old.exists() {
                                let new = appended(old, "_mic");
                                tokio::fs::rename(old, &new)
                                    .await
                                    .map_err(|e| RecordingError::Rename(e.to_string()))?;
                                Some(new)
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        let new_desktop: Option<PathBuf> = if let Some(ref old) = desktop_path {
                            if old.exists() {
                                let new = appended(old, "_desktop");
                                tokio::fs::rename(old, &new)
                                    .await
                                    .map_err(|e| RecordingError::Rename(e.to_string()))?;
                                Some(new)
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        let new_merged: Option<PathBuf> = if let Some(ref old) = merged_path {
                            if old.exists() {
                                let new_path = if keep_individual_files {
                                    appended(old, "_merged")
                                } else {
                                    let dir = old.parent().unwrap_or(std::path::Path::new("."));
                                    let stem = old
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("recording");
                                    dir.join(format!("{stem}_{new_name}.wav"))
                                };
                                tokio::fs::rename(old, &new_path)
                                    .await
                                    .map_err(|e| RecordingError::Rename(e.to_string()))?;
                                Some(new_path)
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        if transcribe_on_stop {
                            trigger_transcription_job(new_mic, new_desktop, new_merged).await;
                        }

                        Ok::<_, RecordingError>(())
                    },
                    |result| {
                        cosmic::Action::App(match result {
                            Ok(()) => Message::RenameDone,
                            Err(e) => Message::RecordingError(e.to_string()),
                        })
                    },
                );
            }

            Message::RenameDone => {
                self.state = RecordingState::Idle;
                self.mic_path = None;
                self.desktop_path = None;
                self.merged_path = None;
                self.custom_filename.clear();
                self.rename_input.clear();
                self.active_recording_label.clear();
            }

            Message::DismissStoppedPrompt => {
                let mic = self.mic_path.clone();
                let desktop = self.desktop_path.clone();
                let merged = self.merged_path.clone();
                let transcribe = self.config.transcribe_on_stop;

                self.state = RecordingState::Idle;
                self.mic_path = None;
                self.desktop_path = None;
                self.merged_path = None;
                self.custom_filename.clear();
                self.rename_input.clear();
                self.active_recording_label.clear();

                if transcribe {
                    return Task::perform(
                        async move {
                            trigger_transcription_job(mic, desktop, merged).await;
                        },
                        |_| cosmic::Action::App(Message::Noop),
                    );
                }
            }

            Message::RecordingError(msg) => {
                self.error_message = Some(msg);
            }

            Message::DismissError => {
                self.error_message = None;
            }

            Message::MicLevel(level) => {
                self.mic.update(level);
            }

            Message::DesktopLevel(level) => {
                self.desktop.update(level);
            }

            Message::PeakDecayTick => {
                // ~60fps timer: 0.008/frame ≈ 0.5/s decay rate.
                self.mic.decay(0.008);
                self.desktop.decay(0.008);
            }

            Message::Redraw => {}

            Message::Noop => {}
        }

        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced_runtime::Appearance> {
        Some(cosmic::applet::style())
    }
}

// ── Volume monitor subscriptions ─────────────────────────────────────────────

fn mic_monitor_subscription(target: MonitorTarget) -> Subscription<Message> {
    struct MicMonitor;
    let id_key = match &target {
        MonitorTarget::DefaultMic => String::new(),
        MonitorTarget::Mic(n) => n.clone(),
        _ => String::new(),
    };
    Subscription::run_with_id(
        (std::any::TypeId::of::<MicMonitor>(), id_key),
        futures_util::stream::once(async move {
            let source = match target {
                MonitorTarget::Mic(name) => Some(name),
                _ => None,
            };
            let (child, rx) =
                match crate::volume_monitor::spawn_monitor(source, false).await {
                    Ok(pair) => pair,
                    Err(_) => return futures_util::stream::empty().left_stream(),
                };
            futures_util::stream::unfold((rx, child), |(mut rx, child)| async move {
                let level = crate::volume_monitor::recv_latest(&mut rx).await?;
                Some((Message::MicLevel(level), (rx, child)))
            })
            .right_stream()
        })
        .flatten(),
    )
}

fn desktop_monitor_subscription(target: MonitorTarget) -> Subscription<Message> {
    struct DesktopMonitor;
    let id_key = match &target {
        MonitorTarget::DesktopAll => "all".to_string(),
        MonitorTarget::DesktopSink(n) => format!("sink:{n}"),
        MonitorTarget::DesktopApp(n) => format!("app:{n}"),
        _ => "all".to_string(),
    };
    Subscription::run_with_id(
        (std::any::TypeId::of::<DesktopMonitor>(), id_key),
        futures_util::stream::once(async move {
            let (source, capture_sink) = match target {
                MonitorTarget::DesktopAll => {
                    match crate::recording::discover_monitor_source().await {
                        Ok(src) => (src, true),
                        Err(_) => return futures_util::stream::empty().left_stream(),
                    }
                }
                MonitorTarget::DesktopSink(name) => (name, true),
                MonitorTarget::DesktopApp(name) => (name, false),
                _ => return futures_util::stream::empty().left_stream(),
            };
            let (child, rx) =
                match crate::volume_monitor::spawn_monitor(Some(source), capture_sink).await {
                    Ok(pair) => pair,
                    Err(_) => return futures_util::stream::empty().left_stream(),
                };
            futures_util::stream::unfold((rx, child), |(mut rx, child)| async move {
                let level = crate::volume_monitor::recv_latest(&mut rx).await?;
                Some((Message::DesktopLevel(level), (rx, child)))
            })
            .right_stream()
        })
        .flatten(),
    )
}

// ── Daemon D-Bus subscription ─────────────────────────────────────────────────

fn daemon_subscription() -> Subscription<Message> {
    struct DaemonSub;

    Subscription::run_with_id(
        std::any::TypeId::of::<DaemonSub>(),
        futures_util::stream::once(async {
            let (tx, rx) = tokio::sync::mpsc::channel::<Message>(32);
            tokio::spawn(daemon_task(tx));
            futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|msg| (msg, rx))
            })
        })
        .flatten(),
    )
}

async fn daemon_task(tx: tokio::sync::mpsc::Sender<Message>) {
    loop {
        if let Err(e) = daemon_stream(&tx).await {
            tx.send(Message::RecordingError(format!("Daemon: {e}")))
                .await
                .ok();
        }
        // Brief pause before reconnecting.
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

async fn daemon_stream(tx: &tokio::sync::mpsc::Sender<Message>) -> Result<(), String> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| e.to_string())?;
    let proxy = RecorderDaemonProxy::new(&conn)
        .await
        .map_err(|e| e.to_string())?;

    // Sync initial state so the icon is correct on startup.
    if let Ok(state) = proxy.current_state().await {
        tx.send(Message::DaemonStateChanged(state)).await.ok();
    }

    let mut state_stream = proxy
        .receive_state_changed()
        .await
        .map_err(|e| e.to_string())?;
    let mut stopped_stream = proxy
        .receive_recording_stopped()
        .await
        .map_err(|e| e.to_string())?;
    let mut error_stream = proxy
        .receive_recording_error()
        .await
        .map_err(|e| e.to_string())?;

    loop {
        tokio::select! {
            Some(sig) = state_stream.next() => {
                if let Ok(args) = sig.args() {
                    tx.send(Message::DaemonStateChanged(args.state().to_string())).await.ok();
                }
            }
            Some(sig) = stopped_stream.next() => {
                if let Ok(args) = sig.args() {
                    tx.send(Message::DaemonRecordingStopped {
                        merged_path: args.merged_path().to_string(),
                        mic_path: args.mic_path().to_string(),
                        desktop_path: args.desktop_path().to_string(),
                    }).await.ok();
                }
            }
            Some(sig) = error_stream.next() => {
                if let Ok(args) = sig.args() {
                    tx.send(Message::RecordingError(args.message().to_string())).await.ok();
                }
            }
            else => break,
        }
    }

    Ok(())
}

// ── VU bar widget ─────────────────────────────────────────────────────────────

/// Map linear RMS amplitude (0.0–1.0) to a perceptual display value (0.0–1.0).
/// Uses a −60 dBFS floor so that normal speech levels visibly move the bar.

// ── Helpers ───────────────────────────────────────────────────────────────────

fn build_rate_model(rate: SampleRate) -> segmented_button::SingleSelectModel {
    segmented_button::Model::builder()
        .insert(|b| {
            let b = b.text("16 kHz").data(SampleRate::Hz16000);
            if rate == SampleRate::Hz16000 { b.activate() } else { b }
        })
        .insert(|b| {
            let b = b.text("44.1 kHz").data(SampleRate::Hz44100);
            if rate == SampleRate::Hz44100 { b.activate() } else { b }
        })
        .insert(|b| {
            let b = b.text("48 kHz").data(SampleRate::Hz48000);
            if rate == SampleRate::Hz48000 { b.activate() } else { b }
        })
        .build()
}

// ── View helpers ─────────────────────────────────────────────────────────────

impl AppModel {
    fn save_config(&self) {
        if let Some(ref handler) = self.config_handler {
            if let Err(e) = self.config.write_entry(handler) {
                eprintln!("Failed to save config: {e}");
            }
        }
    }

    /// Build the Sources accordion header label.
    /// Shows active non-default sources appended after "Sources · ".
    fn sources_label(&self) -> String {
        let mic_name = self.config.mic_source.as_ref().map(|node| {
            self.available_mics
                .iter()
                .find(|d| &d.node_name == node)
                .map(|d| d.display_name.clone())
                .unwrap_or_else(|| node.clone())
        });

        let desktop_name = match &self.config.desktop_source {
            DesktopSource::AllOutput => None,
            DesktopSource::App(node) | DesktopSource::Sink(node) => Some(
                self.available_desktop_sources
                    .iter()
                    .find(|d| &d.node_name == node)
                    .map(|d| d.display_name.clone())
                    .unwrap_or_else(|| node.clone()),
            ),
        };

        let parts: Vec<String> = [mic_name, desktop_name].into_iter().flatten().collect();
        if parts.is_empty() {
            fl!("sources")
        } else {
            format!("{} · {}", fl!("sources"), parts.join(", "))
        }
    }

    fn view_sources_content(&self) -> cosmic::widget::Column<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let mut col = widget::column();

        if self.devices_loading {
            col = col.push(padded_control(widget::text::body(fl!("source-loading"))));
            return col;
        }

        // Microphone picker (only when record_mic is enabled).
        if self.config.record_mic {
            col = col.push(padded_control(
                widget::text::caption(fl!("source-microphone")),
            ));

            // "System default" option.
            let default_selected = self.config.mic_source.is_none();
            let default_row = widget::row()
                .push(widget::text::body(fl!("source-system-default")))
                .push(widget::horizontal_space())
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center);
            let default_row = if default_selected {
                default_row.push(
                    widget::icon::from_name("object-select-symbolic")
                        .size(16)
                        .symbolic(true),
                )
            } else {
                default_row
            };
            col = col.push(
                menu_button(default_row).on_press(Message::MicSourceChanged(None)),
            );

            for device in &self.available_mics {
                let node_name = device.node_name.clone();
                let is_selected = self.config.mic_source.as_deref() == Some(&device.node_name);
                let row = widget::row()
                    .push(widget::text::body(&device.display_name))
                    .push(widget::horizontal_space())
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center);
                let row = if is_selected {
                    row.push(
                        widget::icon::from_name("object-select-symbolic")
                            .size(16)
                            .symbolic(true),
                    )
                } else {
                    row
                };
                col = col.push(
                    menu_button(row).on_press(Message::MicSourceChanged(Some(node_name))),
                );
            }
        }

        // Desktop audio picker (only when record_desktop is enabled).
        if self.config.record_desktop {
            if self.config.record_mic {
                let div = padded_control(divider::horizontal::default())
                    .padding([spacing.space_xxs, spacing.space_s]);
                col = col.push(div);
            }

            col = col.push(padded_control(
                widget::text::caption(fl!("source-desktop")),
            ));

            // "All output" option.
            let all_selected = self.config.desktop_source == DesktopSource::AllOutput;
            let all_row = widget::row()
                .push(widget::text::body(fl!("source-all-output")))
                .push(widget::horizontal_space())
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center);
            let all_row = if all_selected {
                all_row.push(
                    widget::icon::from_name("object-select-symbolic")
                        .size(16)
                        .symbolic(true),
                )
            } else {
                all_row
            };
            col = col.push(
                menu_button(all_row)
                    .on_press(Message::DesktopSourceChanged(DesktopSource::AllOutput)),
            );

            for device in &self.available_desktop_sources {
                let node_name = device.node_name.clone();
                let is_selected = match &self.config.desktop_source {
                    DesktopSource::App(n) | DesktopSource::Sink(n) => n == &device.node_name,
                    DesktopSource::AllOutput => false,
                };
                let new_source = match device.kind {
                    DeviceKind::RunningApp => DesktopSource::App(node_name.clone()),
                    DeviceKind::OutputSink => DesktopSource::Sink(node_name.clone()),
                    DeviceKind::MicSource => continue,
                };
                let row = widget::row()
                    .push(widget::text::body(&device.display_name))
                    .push(widget::horizontal_space())
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center);
                let row = if is_selected {
                    row.push(
                        widget::icon::from_name("object-select-symbolic")
                            .size(16)
                            .symbolic(true),
                    )
                } else {
                    row
                };
                col = col.push(
                    menu_button(row).on_press(Message::DesktopSourceChanged(new_source)),
                );
            }
        }

        // Refresh button.
        let div = padded_control(divider::horizontal::default())
            .padding([spacing.space_xxs, spacing.space_s]);
        col = col.push(div);
        col = col.push(
            menu_button(
                widget::row()
                    .push(
                        widget::icon::from_name("view-refresh-symbolic")
                            .size(16)
                            .symbolic(true),
                    )
                    .push(widget::text::body(fl!("source-refresh")))
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center),
            )
            .on_press(Message::RefreshDevices),
        );

        col
    }

    fn format_elapsed(&self) -> String {
        let secs = self.elapsed_secs;
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        let s = secs % 60;
        if h > 0 {
            format!("{h:02}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        }
    }

    fn view_idle(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let div = || {
            padded_control(divider::horizontal::default())
                .padding([spacing.space_xxs, spacing.space_s])
        };

        let mut col = widget::column();

        if let Some(ref err) = self.error_message {
            col = col.push(padded_control(
                widget::row()
                    .push(widget::text::body(err.as_str()))
                    .push(widget::horizontal_space())
                    .push(widget::button::text(fl!("dismiss")).on_press(Message::DismissError))
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center),
            ));
            col = col.push(div());
        }

        col = col.push(padded_control(
            widget::row()
                .push(widget::text::body(fl!("label-label")))
                .push(
                    widget::text_input(fl!("label-placeholder"), &self.custom_filename)
                        .on_input(Message::CustomFilenameChanged),
                )
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center),
        ));

        col = col.push(div());

        // Sources accordion — above Settings
        let src_chevron = if self.sources_open { "go-up-symbolic" } else { "go-down-symbolic" };
        col = col.push(
            menu_button(
                widget::row()
                    .push(widget::text::body(self.sources_label()))
                    .push(widget::horizontal_space())
                    .push(widget::icon::from_name(src_chevron).size(16).symbolic(true))
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center),
            )
            .on_press(Message::ToggleSources),
        );

        if self.sources_open {
            col = col.push(self.view_sources_content());
        }

        col = col.push(div());
        // Settings accordion
        let chevron = if self.settings_open { "go-up-symbolic" } else { "go-down-symbolic" };
        col = col.push(
            menu_button(
                widget::row()
                    .push(widget::text::body(fl!("settings")))
                    .push(widget::horizontal_space())
                    .push(widget::icon::from_name(chevron).size(16).symbolic(true))
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center),
            )
            .on_press(Message::ToggleSettings),
        );

        if self.settings_open {
            col = col.push(div());
            col = col.push(padded_control(
                widget::row()
                    .push(widget::text::body(fl!("record-microphone")))
                    .push(widget::horizontal_space())
                    .push(widget::toggler(self.config.record_mic).on_toggle(Message::ToggleRecordMic))
                    .align_y(cosmic::iced::Alignment::Center),
            ));
            col = col.push(padded_control(
                widget::row()
                    .push(widget::text::body(fl!("record-desktop")))
                    .push(widget::horizontal_space())
                    .push(
                        widget::toggler(self.config.record_desktop)
                            .on_toggle(Message::ToggleRecordDesktop),
                    )
                    .align_y(cosmic::iced::Alignment::Center),
            ));
            col = col.push(padded_control(
                widget::row()
                    .push(widget::text::body(fl!("keep-individual-files")))
                    .push(widget::horizontal_space())
                    .push(
                        widget::toggler(self.config.keep_individual_files)
                            .on_toggle(Message::ToggleKeepIndividualFiles),
                    )
                    .align_y(cosmic::iced::Alignment::Center),
            ));
            col = col.push(padded_control(
                widget::row()
                    .push(widget::text::body(fl!("transcribe-on-stop")))
                    .push(widget::horizontal_space())
                    .push(
                        widget::toggler(self.config.transcribe_on_stop)
                            .on_toggle(Message::ToggleTranscribeOnStop),
                    )
                    .align_y(cosmic::iced::Alignment::Center),
            ));
            col = col.push(padded_control(
                widget::column()
                    .push(widget::text::body(fl!("sample-rate")))
                    .push(
                        cosmic::widget::segmented_control::horizontal(&self.sample_rate_model)
                            .on_activate(Message::SampleRateChanged),
                    )
                    .spacing(spacing.space_xxs),
            ));
        }

        col = col.push(div());
        col = col.push(padded_control(
            widget::row()
                .push(widget::horizontal_space())
                .push(
                    widget::button::custom(
                        widget::icon::from_svg_bytes(START_SVG).icon().size(48),
                    )
                    .class(cosmic::theme::Button::Icon)
                    .on_press(Message::StartRecording),
                )
                .push(widget::horizontal_space()),
        ));

        col.padding([8, 0, 8, 0]).into()
    }

    fn view_recording(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let div = padded_control(divider::horizontal::default())
            .padding([spacing.space_xxs, spacing.space_s]);

        let mut col = widget::column();

        if let Some(ref err) = self.error_message {
            col = col.push(padded_control(widget::text::body(err.as_str())));
            col = col.push(div);
        }

        let mut row = widget::row()
            .push(widget::icon::from_name("media-record-symbolic").size(16))
            .spacing(8)
            .align_y(cosmic::iced::Alignment::Center);

        if !self.active_recording_label.is_empty() {
            row = row.push(widget::text::body(&self.active_recording_label));
        }

        row = row
            .push(widget::horizontal_space())
            .push(widget::text::title3(self.format_elapsed()))
            .push(
                widget::button::icon(
                    widget::icon::from_name("media-playback-pause-symbolic").size(22),
                )
                .on_press(Message::PauseRecording),
            )
            .push(
                widget::button::icon(
                    widget::icon::from_name("media-playback-stop-symbolic").size(22),
                )
                .on_press(Message::StopRecording),
            );

        col = col.push(padded_control(row));

        let has_custom_source = self.config.mic_source.is_some()
            || self.config.desktop_source != DesktopSource::AllOutput;
        if has_custom_source {
            col = col.push(padded_control(widget::text::caption(self.sources_label())));
        }

        // VU meters
        if self.config.record_mic || self.config.record_desktop {
            let spacing = cosmic::theme::spacing();
            let div = padded_control(divider::horizontal::default())
                .padding([spacing.space_xxs, spacing.space_s]);
            col = col.push(div);

            if self.config.record_mic {
                col = col.push(padded_control(widget::text::caption(fl!("mic-label"))));
                col = col.push(
                    padded_control(vu_bar_popup(self.mic.level, self.mic.peak))
                        .padding([0, spacing.space_s]),
                );
            }
            if self.config.record_desktop {
                col = col.push(padded_control(widget::text::caption(fl!("desktop-label"))));
                col = col.push(
                    padded_control(vu_bar_popup(self.desktop.level, self.desktop.peak))
                        .padding([0, spacing.space_s]),
                );
            }
        }

        col.padding([8, 0, 8, 0]).into()
    }

    fn view_paused(&self) -> Element<'_, Message> {
        let mut col = widget::column();

        let mut row = widget::row()
            .push(widget::text::body(fl!("paused")))
            .spacing(8)
            .align_y(cosmic::iced::Alignment::Center);

        if !self.active_recording_label.is_empty() {
            row = row.push(widget::text::body(&self.active_recording_label));
        }

        row = row
            .push(widget::horizontal_space())
            .push(widget::text::title3(self.format_elapsed()))
            .push(
                widget::button::icon(
                    widget::icon::from_name("media-playback-start-symbolic").size(22),
                )
                .on_press(Message::ResumeRecording),
            )
            .push(
                widget::button::icon(
                    widget::icon::from_name("media-playback-stop-symbolic").size(22),
                )
                .on_press(Message::StopRecording),
            );

        col = col.push(padded_control(row));

        col.padding([8, 0, 8, 0]).into()
    }

    fn view_stopped(&self) -> Element<'_, Message> {
        let spacing = cosmic::theme::spacing();
        let div = || {
            padded_control(divider::horizontal::default())
                .padding([spacing.space_xxs, spacing.space_s])
        };

        let mut col = widget::column();

        col = col.push(padded_control(widget::text::title4(fl!("recording-saved"))));

        if let Some(ref p) = self.merged_path {
            col = col.push(div());
            col = col.push(padded_control(
                widget::column()
                    .push(widget::text::body(fl!("merged-label")))
                    .push(widget::text::caption(p.display().to_string()))
                    .spacing(2),
            ));
        }
        if let Some(ref p) = self.mic_path {
            col = col.push(padded_control(widget::text::caption(p.display().to_string())));
        }
        if let Some(ref p) = self.desktop_path {
            col = col.push(padded_control(widget::text::caption(p.display().to_string())));
        }

        col = col.push(div());
        col = col.push(padded_control(
            widget::row()
                .push(widget::text::body(fl!("rename-label")))
                .push(
                    widget::text_input(fl!("rename-placeholder"), &self.rename_input)
                        .on_input(Message::RenameInputChanged)
                        .on_submit(|_| Message::RenameRecording),
                )
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center),
        ));
        col = col.push(div());
        col = col.push(padded_control(
            widget::row()
                .push(
                    widget::button::suggested(fl!("rename-confirm"))
                        .on_press(Message::RenameRecording),
                )
                .push(
                    widget::button::standard(fl!("dismiss"))
                        .on_press(Message::DismissStoppedPrompt),
                )
                .spacing(8),
        ));

        col.padding([8, 0, 8, 0]).into()
    }
}

/// Fire-and-forget: submit a transcription job for the given paths.
/// Falls back to `merged_path` as a single track if no individual files are present.
async fn trigger_transcription_job(
    mic_path: Option<PathBuf>,
    desktop_path: Option<PathBuf>,
    merged_path: Option<PathBuf>,
) {
    let Ok(conn) = zbus::Connection::session().await else {
        return;
    };

    let output_dir = mic_path
        .as_ref()
        .or(desktop_path.as_ref())
        .or(merged_path.as_ref())
        .and_then(|p| p.parent())
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    let mic_s = mic_path.as_ref().and_then(|p| p.to_str()).unwrap_or("").to_owned();
    let desktop_s = desktop_path.as_ref().and_then(|p| p.to_str()).unwrap_or("").to_owned();
    let merged_s = merged_path.as_ref().and_then(|p| p.to_str()).unwrap_or("").to_owned();

    let (mic_arg, desktop_arg): (Option<&str>, Option<&str>) =
        if !mic_s.is_empty() || !desktop_s.is_empty() {
            (
                if mic_s.is_empty() { None } else { Some(mic_s.as_str()) },
                if desktop_s.is_empty() { None } else { Some(desktop_s.as_str()) },
            )
        } else if !merged_s.is_empty() {
            (Some(merged_s.as_str()), None)
        } else {
            return;
        };

    let stages = ["transcribe", "diarize", "label", "summarize"];
    let _ = crate::dbus::submit_transcription_job(
        &conn,
        mic_arg,
        desktop_arg,
        &output_dir,
        &stages,
        "no",
    )
    .await;
}

