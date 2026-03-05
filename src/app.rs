// SPDX-License-Identifier: MPL-2.0

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::config::{Config, SampleRate};
use crate::dbus::RecorderDaemonProxy;
use crate::fl;
use crate::recording::discover_monitor_source;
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
    active_recording_label: String,
    mic_level: f32,
    desktop_level: f32,
    mic_peak: f32,
    desktop_peak: f32,
    peak_held_at: Option<Instant>,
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

    // VU meter
    MicLevel(f32),
    DesktopLevel(f32),
    PeakDecayTick,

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

        let icon = self
            .core
            .applet
            .icon_button(icon_name)
            .on_press(Message::TogglePopup);

        if self.state == RecordingState::Recording {
            let mut row = widget::row().push(icon).spacing(4).align_y(cosmic::iced::Alignment::Center);
            if self.config.record_mic {
                row = row.push(vu_bar(self.mic_level, self.mic_peak));
            }
            if self.config.record_desktop {
                row = row.push(vu_bar(self.desktop_level, self.desktop_peak));
            }
            row.into()
        } else {
            icon.into()
        }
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
            subs.push(
                cosmic::iced::time::every(Duration::from_millis(100))
                    .map(|_| Message::PeakDecayTick),
            );
            if self.config.record_mic {
                subs.push(volume_monitor_subscription(None, false));
            }
            if self.config.record_desktop {
                subs.push(volume_monitor_subscription(None, true));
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
                        self.state = RecordingState::Recording;
                        self.elapsed_secs = 0;
                        self.mic_path = None;
                        self.desktop_path = None;
                        self.merged_path = None;
                        self.error_message = None;
                        self.mic_level = 0.0;
                        self.desktop_level = 0.0;
                        self.mic_peak = 0.0;
                        self.desktop_peak = 0.0;
                        self.peak_held_at = None;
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
                self.active_recording_label.clear();
            }

            Message::RecordingError(msg) => {
                self.error_message = Some(msg);
            }

            Message::DismissError => {
                self.error_message = None;
            }

            Message::MicLevel(level) => {
                self.mic_level = level;
                if level > self.mic_peak {
                    self.mic_peak = level;
                    self.peak_held_at = Some(Instant::now());
                }
            }

            Message::DesktopLevel(level) => {
                self.desktop_level = level;
                if level > self.desktop_peak {
                    self.desktop_peak = level;
                    self.peak_held_at = Some(Instant::now());
                }
            }

            Message::PeakDecayTick => {
                let decay = 0.05_f32;
                self.mic_peak = (self.mic_peak - decay).max(self.mic_level).max(0.0);
                self.desktop_peak = (self.desktop_peak - decay).max(self.desktop_level).max(0.0);
            }

            Message::Noop => {}
        }

        Task::none()
    }

    fn style(&self) -> Option<cosmic::iced_runtime::Appearance> {
        Some(cosmic::applet::style())
    }
}

// ── Volume monitor subscription ───────────────────────────────────────────────

/// `is_desktop` — if true, discovers the monitor source and spawns a desktop monitor;
/// if false, spawns a default-microphone monitor.
fn volume_monitor_subscription(
    _source_hint: Option<String>,
    is_desktop: bool,
) -> Subscription<Message> {
    struct MicMonitor;
    struct DesktopMonitor;

    if is_desktop {
        Subscription::run_with_id(
            std::any::TypeId::of::<DesktopMonitor>(),
            futures_util::stream::once(async move {
                let source = discover_monitor_source().await.ok();
                let (_child, rx) = match crate::volume_monitor::spawn_monitor(source).await
                {
                    Ok(pair) => pair,
                    Err(_) => return futures_util::stream::empty().left_stream(),
                };
                futures_util::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|level| (Message::DesktopLevel(level), rx))
                })
                .right_stream()
            })
            .flatten(),
        )
    } else {
        Subscription::run_with_id(
            std::any::TypeId::of::<MicMonitor>(),
            futures_util::stream::once(async move {
                let (_child, rx) =
                    match crate::volume_monitor::spawn_monitor(None).await {
                        Ok(pair) => pair,
                        Err(_) => return futures_util::stream::empty().left_stream(),
                    };
                futures_util::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|level| (Message::MicLevel(level), rx))
                })
                .right_stream()
            })
            .flatten(),
        )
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

// ── VU bar widget ─────────────────────────────────────────────────────────────

struct VuBar {
    level: f32,
    peak: f32,
}

impl<Message> cosmic::widget::canvas::Program<Message, cosmic::Theme, cosmic::Renderer> for VuBar {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: cosmic::iced::Rectangle,
        _cursor: cosmic::iced::advanced::mouse::Cursor,
    ) -> Vec<cosmic::widget::canvas::Geometry<cosmic::Renderer>> {
        use cosmic::iced::{Color, Point, Size};

        const BLOCKS: usize = 10;
        const GAP: f32 = 1.0;

        let mut frame = cosmic::widget::canvas::Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;

        // Horizontal layout: blocks go left to right.
        let block_w = (w - GAP * (BLOCKS as f32 - 1.0)) / BLOCKS as f32;
        let filled = (self.level * BLOCKS as f32).round() as usize;
        let peak_block = ((self.peak * BLOCKS as f32) as usize).min(BLOCKS - 1);

        for i in 0..BLOCKS {
            let x = i as f32 * (block_w + GAP);
            let top_left = Point::new(x, 0.0);
            let size = Size::new(block_w, h);

            // Block color based on position (0 = left/quiet, 9 = right/loud)
            let active_color = if i < 6 {
                Color::from_rgb8(0x3d, 0x9e, 0x3d) // green
            } else if i < 8 {
                Color::from_rgb8(0xc8, 0xa8, 0x00) // yellow
            } else {
                Color::from_rgb8(0xe0, 0x40, 0x40) // red
            };

            let color = if i < filled {
                active_color
            } else {
                Color { a: 0.2, ..active_color }
            };

            frame.fill_rectangle(top_left, size, color);

            // Peak hold: bright 1px line at the right edge of the peak block
            if i == peak_block && self.peak > 0.01 {
                frame.fill_rectangle(
                    Point::new(x + block_w - 1.0, 0.0),
                    Size::new(1.0, h),
                    active_color,
                );
            }
        }

        vec![frame.into_geometry()]
    }
}

/// Horizontal VU bar for use in the panel next to the icon.
fn vu_bar(level: f32, peak: f32) -> Element<'static, Message> {
    cosmic::widget::Canvas::new(VuBar { level, peak })
        .width(cosmic::iced::Length::Fixed(56.0))
        .height(cosmic::iced::Length::Fixed(8.0))
        .into()
}

/// Horizontal VU bar with a taller height for use inside popup views.
fn vu_bar_fixed(level: f32, peak: f32, height: f32) -> Element<'static, Message> {
    cosmic::widget::Canvas::new(VuBar { level, peak })
        .width(cosmic::iced::Length::Fixed(80.0))
        .height(cosmic::iced::Length::Fixed(height))
        .into()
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
                .push(widget::text::body(fl!("label-label")))
                .push(
                    widget::text_input(fl!("label-placeholder"), &self.custom_filename)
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
            widget::row()
                .push(widget::horizontal_space())
                .push(
                    widget::button::icon(
                        widget::icon::from_name("media-record-symbolic").size(48),
                    )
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
