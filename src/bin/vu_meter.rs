// SPDX-License-Identifier: MPL-2.0

//! Standalone COSMIC panel applet that shows VU-meter bars while a recording
//! is in progress.  Add this as a second panel item alongside the recorder
//! icon applet.  When idle the applet takes up no visible space.

use std::time::Duration;

use cosmic::iced::{window::Id, Subscription};
use cosmic::widget;
use cosmic::iced::time;
use cosmic_ext_recorder_applet::{
    config::Config,
    dbus::RecorderDaemonProxy,
    recording::discover_monitor_source,
    vu_bar::{PanelVuBars, PeakMeter},
};
use cosmic::cosmic_config::CosmicConfigEntry;
use futures_util::StreamExt;

const APP_ID: &str = "dev.sindrir.CosmicExtRecorderApplet.VuMeter";

// ── Messages ──────────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub enum Message {
    /// Recording state changed from daemon ("Idle", "Recording", "Paused").
    DaemonStateChanged(String),
    /// New RMS level from mic pw-record.
    MicLevel(f32),
    /// New RMS level from desktop pw-record.
    DesktopLevel(f32),
    /// Timer tick for peak hold decay (~60fps, stable regardless of focus).
    PeakDecayTick,
    /// No-op frame advance — keeps the wayland surface commit loop alive.
    Redraw,
    /// Config reloaded.
    UpdateConfig(Config),
    /// D-Bus reconnect error (ignored, daemon_subscription handles retries).
    _DaemonError(String),
}

// ── Model ─────────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct VuMeterModel {
    core: cosmic::Core,
    is_recording: bool,
    record_mic: bool,
    record_desktop: bool,
    mic: PeakMeter,
    desktop: PeakMeter,
}

impl cosmic::Application for VuMeterModel {
    type Message = Message;
    type Executor = cosmic::SingleThreadExecutor;
    type Flags = ();

    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &cosmic::Core {
        &self.core
    }
    fn core_mut(&mut self) -> &mut cosmic::Core {
        &mut self.core
    }

    fn init(
        core: cosmic::Core,
        _flags: (),
    ) -> (Self, cosmic::Task<cosmic::Action<Message>>) {
        let config = cosmic::cosmic_config::Config::new(
            cosmic_ext_recorder_applet::APP_ID,
            Config::VERSION,
        )
        .map(|ctx| Config::get_entry(&ctx).unwrap_or_default())
        .unwrap_or_default();

        let model = Self {
            core,
            record_mic: config.record_mic,
            record_desktop: config.record_desktop,
            ..Default::default()
        };
        (model, cosmic::Task::none())
    }

    fn style(&self) -> Option<cosmic::iced_runtime::Appearance> {
        Some(cosmic::applet::style())
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subs: Vec<Subscription<Message>> = vec![
            // Watch config changes (record_mic / record_desktop may flip).
            self.core()
                .watch_config::<Config>(cosmic_ext_recorder_applet::APP_ID)
                .map(|u| Message::UpdateConfig(u.config)),
            daemon_subscription(),
        ];

        if self.is_recording {
            // wayland_frames() fires each compositor frame callback — keeps the
            // surface commit loop alive so the panel doesn't freeze when focused.
            subs.push(
                cosmic::iced::window::wayland_frames().map(|_| Message::Redraw),
            );
            // Stable ~60fps decay timer: fires regardless of compositor focus/throttling.
            // This ensures peak decay continues even when another window is focused
            // and the compositor stops sending frame callbacks to the panel.
            subs.push(
                time::every(Duration::from_millis(16)).map(|_| Message::PeakDecayTick),
            );
            if self.record_mic {
                subs.push(mic_subscription());
            }
            if self.record_desktop {
                subs.push(desktop_subscription());
            }
        }

        Subscription::batch(subs)
    }

    fn update(
        &mut self,
        message: Self::Message,
    ) -> cosmic::Task<cosmic::Action<Message>> {
        match message {
            Message::DaemonStateChanged(s) => {
                self.is_recording = s == "Recording";
                if !self.is_recording {
                    self.mic = PeakMeter::default();
                    self.desktop = PeakMeter::default();
                }
            }
            Message::MicLevel(level) => {
                self.mic.update(level);
            }
            Message::DesktopLevel(level) => {
                self.desktop.update(level);
            }
            Message::PeakDecayTick => {
                // ~60fps via wayland_frames() → 0.008/frame ≈ 0.5/s decay rate.
                self.mic.decay(0.008);
                self.desktop.decay(0.008);
            }
            Message::UpdateConfig(cfg) => {
                self.record_mic = cfg.record_mic;
                self.record_desktop = cfg.record_desktop;
            }
            Message::Redraw => {}
            Message::_DaemonError(_) => {}
        }
        cosmic::Task::none()
    }

    /// Panel icon view: VU bars while recording, zero-width space otherwise.
    fn view(&self) -> cosmic::Element<'_, Self::Message> {
        if !self.is_recording || (!self.record_mic && !self.record_desktop) {
            return widget::Space::with_width(0).into();
        }

        // Single canvas draws both bars with centering computed from bounds.height.
        // The button claims the full panel height; the canvas fills it exactly.
        // No iced layout centering needed — the draw() function handles it.
        let (pad_major, pad_minor) = self.core.applet.suggested_padding(true);
        let (h_pad, v_pad) = if self.core.applet.is_horizontal() {
            (pad_major, pad_minor)
        } else {
            (pad_minor, pad_major)
        };
        let suggested = self.core.applet.suggested_size(true);
        let panel_h = (suggested.1 + 2 * v_pad) as f32;

        let canvas = cosmic::widget::Canvas::new(PanelVuBars {
            mic: if self.record_mic { Some((self.mic.level, self.mic.peak)) } else { None },
            desktop: if self.record_desktop { Some((self.desktop.level, self.desktop.peak)) } else { None },
        })
        .width(cosmic::iced::Length::Fixed(56.0))
        .height(cosmic::iced::Length::Fixed(panel_h));

        cosmic::widget::button::custom(canvas)
            .class(cosmic::theme::Button::AppletIcon)
            .width(cosmic::iced::Length::Fixed(56.0 + 2.0 * h_pad as f32))
            .height(cosmic::iced::Length::Fixed(panel_h))
            .padding(0)
            .on_press(Message::PeakDecayTick)
            .into()
    }

    fn view_window(&self, _id: Id) -> cosmic::Element<'_, Self::Message> {
        // No popup for this applet.
        widget::Space::with_width(0).into()
    }
}

// ── Daemon D-Bus subscription ─────────────────────────────────────────────────

fn daemon_subscription() -> Subscription<Message> {
    struct VuMeterDaemonSub;

    Subscription::run_with_id(
        std::any::TypeId::of::<VuMeterDaemonSub>(),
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
        if let Err(_) = daemon_stream(&tx).await {
            // brief pause before reconnecting
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

async fn daemon_stream(
    tx: &tokio::sync::mpsc::Sender<Message>,
) -> Result<(), String> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| e.to_string())?;
    let proxy = RecorderDaemonProxy::new(&conn)
        .await
        .map_err(|e| e.to_string())?;

    // Sync initial state.
    if let Ok(state) = proxy.current_state().await {
        tx.send(Message::DaemonStateChanged(state)).await.ok();
    }

    let mut state_stream = proxy
        .receive_state_changed()
        .await
        .map_err(|e| e.to_string())?;

    loop {
        match state_stream.next().await {
            Some(sig) => {
                if let Ok(args) = sig.args() {
                    tx.send(Message::DaemonStateChanged(args.state().to_string()))
                        .await
                        .ok();
                }
            }
            None => break,
        }
    }
    Ok(())
}

// ── Volume monitor subscriptions ──────────────────────────────────────────────

fn mic_subscription() -> Subscription<Message> {
    struct VuMic;
    Subscription::run_with_id(
        std::any::TypeId::of::<VuMic>(),
        futures_util::stream::once(async {
            let (child, rx) =
                match cosmic_ext_recorder_applet::volume_monitor::spawn_monitor(None, false).await {
                    Ok(pair) => pair,
                    Err(_) => return futures_util::stream::empty().left_stream(),
                };
            futures_util::stream::unfold((rx, child), |(mut rx, child)| async move {
                let level = cosmic_ext_recorder_applet::volume_monitor::recv_latest(&mut rx).await?;
                Some((Message::MicLevel(level), (rx, child)))
            })
            .right_stream()
        })
        .flatten(),
    )
}

fn desktop_subscription() -> Subscription<Message> {
    struct VuDesktop;
    Subscription::run_with_id(
        std::any::TypeId::of::<VuDesktop>(),
        futures_util::stream::once(async {
            let source = match discover_monitor_source().await {
                Ok(src) => src,
                Err(_) => return futures_util::stream::empty().left_stream(),
            };
            let (child, rx) =
                match cosmic_ext_recorder_applet::volume_monitor::spawn_monitor(Some(source), true).await {
                    Ok(pair) => pair,
                    Err(_) => return futures_util::stream::empty().left_stream(),
                };
            futures_util::stream::unfold((rx, child), |(mut rx, child)| async move {
                let level = cosmic_ext_recorder_applet::volume_monitor::recv_latest(&mut rx).await?;
                Some((Message::DesktopLevel(level), (rx, child)))
            })
            .right_stream()
        })
        .flatten(),
    )
}

// ── Entry point ───────────────────────────────────────────────────────────────

fn main() -> cosmic::iced::Result {
    let requested_languages = i18n_embed::DesktopLanguageRequester::requested_languages();
    cosmic_ext_recorder_applet::i18n::init(&requested_languages);
    cosmic::applet::run::<VuMeterModel>(())
}
