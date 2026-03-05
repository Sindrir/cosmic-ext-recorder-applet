// SPDX-License-Identifier: MPL-2.0

use std::path::PathBuf;
use std::time::Duration;

use crate::config::{Config, SampleRate};
use crate::dbus::RecorderDaemonProxy;
use crate::fl;
use crate::recording::RecordingState;
use cosmic::applet::{menu_button, padded_control};
use cosmic::cosmic_config::{self, CosmicConfigEntry};
use cosmic::iced::{window::Id, Limits, Subscription};
use cosmic::iced_winit::commands::popup::{destroy_popup, get_popup};
use cosmic::prelude::*;
use cosmic::widget;
use cosmic::widget::divider;
use cosmic::widget::segmented_button;
use futures_util::StreamExt;

#[derive(Default)]
pub struct AppModel {
    core: cosmic::Core,
    popup: Option<Id>,
    config: Config,
    state: RecordingState,
    elapsed_secs: u64,
    custom_filename: String,
    rename_input: String,
    mic_path: Option<PathBuf>,
    desktop_path: Option<PathBuf>,
    merged_path: Option<PathBuf>,
    error_message: Option<String>,
    settings_open: bool,
    sample_rate_model: segmented_button::SingleSelectModel,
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

    // Config toggles
    ToggleRecordMic(bool),
    ToggleRecordDesktop(bool),
    ToggleKeepIndividualFiles(bool),

    // Errors
    RecordingError(String),
    DismissError,

    /// No-op — returned from Tasks whose result is handled via D-Bus signals.
    Noop,
}

impl cosmic::Application for AppModel {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;

    const APP_ID: &'static str = "dev.sindreo.CosmicExtRecorderApplet";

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
        let config = cosmic_config::Config::new(Self::APP_ID, Config::VERSION)
            .map(|ctx| match Config::get_entry(&ctx) {
                Ok(c) => c,
                Err((_, c)) => c,
            })
            .unwrap_or_default();

        let sample_rate_model = build_rate_model(config.sample_rate);
        let app = AppModel {
            core,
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
        let icon_name = match self.state {
            RecordingState::Recording | RecordingState::Paused => "media-record-symbolic",
            _ => "audio-input-microphone-symbolic",
        };

        self.core
            .applet
            .icon_button(icon_name)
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

            Message::SampleRateChanged(id) => {
                self.sample_rate_model.activate(id);
                if let Some(&rate) = self.sample_rate_model.data::<SampleRate>(id) {
                    self.config.sample_rate = rate;
                }
            }

            Message::ToggleRecordMic(val) => {
                self.config.record_mic = val;
            }

            Message::ToggleRecordDesktop(val) => {
                self.config.record_desktop = val;
            }

            Message::ToggleKeepIndividualFiles(val) => {
                self.config.keep_individual_files = val;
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
                        self.state = RecordingState::Recording;
                        self.elapsed_secs = 0;
                        self.mic_path = None;
                        self.desktop_path = None;
                        self.merged_path = None;
                        self.error_message = None;
                    }
                    "Paused" => {
                        self.state = RecordingState::Paused;
                    }
                    _ => {
                        // "Idle" or unknown — reset if we weren't already showing
                        // the Stopped view (which the applet manages locally).
                        if self.state != RecordingState::Stopped {
                            self.state = RecordingState::Idle;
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

                        if let Some(ref old) = mic_path {
                            if old.exists() {
                                tokio::fs::rename(old, appended(old, "_mic"))
                                    .await
                                    .map_err(|e| RecordingError::Rename(e.to_string()))?;
                            }
                        }
                        if let Some(ref old) = desktop_path {
                            if old.exists() {
                                tokio::fs::rename(old, appended(old, "_desktop"))
                                    .await
                                    .map_err(|e| RecordingError::Rename(e.to_string()))?;
                            }
                        }
                        if let Some(ref old) = merged_path {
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
                                tokio::fs::rename(old, new_path)
                                    .await
                                    .map_err(|e| RecordingError::Rename(e.to_string()))?;
                            }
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

            Message::RenameDone | Message::DismissStoppedPrompt => {
                self.state = RecordingState::Idle;
                self.mic_path = None;
                self.desktop_path = None;
                self.merged_path = None;
                self.custom_filename.clear();
                self.rename_input.clear();
            }

            Message::RecordingError(msg) => {
                self.error_message = Some(msg);
            }

            Message::DismissError => {
                self.error_message = None;
            }

            Message::Noop => {}
        }

        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced_runtime::Appearance> {
        Some(cosmic::applet::style())
    }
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
                .push(widget::text::body(fl!("filename-label")))
                .push(
                    widget::text_input(fl!("filename-placeholder"), &self.custom_filename)
                        .on_input(Message::CustomFilenameChanged),
                )
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center),
        ));

        col = col.push(div());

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
            widget::button::suggested(fl!("start-recording")).on_press(Message::StartRecording),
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

        col = col.push(padded_control(
            widget::row()
                .push(widget::icon::from_name("media-record-symbolic").size(16))
                .push(widget::text::title3(self.format_elapsed()))
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center),
        ));

        col = col.push(padded_control(
            widget::row()
                .push(
                    widget::button::standard(fl!("pause-recording"))
                        .on_press(Message::PauseRecording),
                )
                .push(
                    widget::button::destructive(fl!("stop-recording"))
                        .on_press(Message::StopRecording),
                )
                .spacing(8),
        ));

        col.padding([8, 0, 8, 0]).into()
    }

    fn view_paused(&self) -> Element<'_, Message> {
        let mut col = widget::column();

        col = col.push(padded_control(
            widget::row()
                .push(widget::text::body(fl!("paused")))
                .push(widget::horizontal_space())
                .push(widget::text::title3(self.format_elapsed()))
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center),
        ));

        col = col.push(padded_control(
            widget::row()
                .push(
                    widget::button::suggested(fl!("resume-recording"))
                        .on_press(Message::ResumeRecording),
                )
                .push(
                    widget::button::destructive(fl!("stop-recording"))
                        .on_press(Message::StopRecording),
                )
                .spacing(8),
        ));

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
