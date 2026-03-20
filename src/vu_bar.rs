// SPDX-License-Identifier: MPL-2.0

//! Shared VU bar canvas widget and peak-hold state, used by both the main
//! applet popup and the standalone VU-meter panel applet.

/// Tracks a decaying peak value for a single audio channel.
#[derive(Default)]
pub struct PeakMeter {
    pub level: f32,
    pub peak: f32,
}

impl PeakMeter {
    /// Call this when a new RMS level arrives from the monitor.
    pub fn update(&mut self, level: f32) {
        self.level = level;
        if level > self.peak {
            self.peak = level;
        }
    }

    /// Call this once per decay tick. `decay` is in the same units as `level`
    /// (linear 0–1). Peak decays freely — it is NOT clamped to current level,
    /// so it shows the highest spike in the recent window.
    pub fn decay(&mut self, amount: f32) {
        self.peak = (self.peak - amount).max(0.0);
    }
}

use cosmic::Element;

fn level_to_visual(level: f32) -> f32 {
    if level < 1e-6 {
        return 0.0;
    }
    let db = 20.0 * level.log10();
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

pub struct VuBar {
    pub level: f32,
    pub peak: f32,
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
        const GAP: f32 = 2.0;

        let visual_level = level_to_visual(self.level);
        let visual_peak = level_to_visual(self.peak);

        let mut frame = cosmic::widget::canvas::Frame::new(renderer, bounds.size());
        let w = bounds.width;
        let h = bounds.height;

        let block_w = (w - GAP * (BLOCKS as f32 - 1.0)) / BLOCKS as f32;
        let filled = (visual_level * BLOCKS as f32).ceil() as usize;
        let peak_block = ((visual_peak * (BLOCKS - 1) as f32).round() as usize).min(BLOCKS - 1);

        for i in 0..BLOCKS {
            let x = i as f32 * (block_w + GAP);

            let active_color = if i < 6 {
                Color::from_rgb8(0x3d, 0xc4, 0x3d) // green
            } else if i < 8 {
                Color::from_rgb8(0xe0, 0xc0, 0x00) // yellow
            } else {
                Color::from_rgb8(0xe0, 0x40, 0x40) // red
            };

            let color = if i < filled {
                active_color
            } else {
                Color { a: 0.2, ..active_color }
            };

            frame.fill_rectangle(Point::new(x, 0.0), Size::new(block_w, h), color);

            // Peak hold: brighter block when it's ahead of the current fill
            if i == peak_block && visual_peak > 0.05 && i >= filled {
                frame.fill_rectangle(
                    Point::new(x, 0.0),
                    Size::new(block_w, h),
                    Color { a: 0.7, ..active_color },
                );
            }
        }

        vec![frame.into_geometry()]
    }
}

/// Panel canvas that draws 1 or 2 VU bars centered within its own bounds.
/// Centering is computed inside draw() from bounds.height — no iced layout tricks needed.
pub struct PanelVuBars {
    pub mic: Option<(f32, f32)>,
    pub desktop: Option<(f32, f32)>,
}

impl<Message> cosmic::widget::canvas::Program<Message, cosmic::Theme, cosmic::Renderer>
    for PanelVuBars
{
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
        const BLOCK_GAP: f32 = 2.0;
        const BAR_H: f32 = 8.0;
        const BAR_GAP: f32 = 4.0;

        let bars: Vec<(f32, f32)> = [self.mic, self.desktop]
            .iter()
            .filter_map(|x| *x)
            .collect();

        let n = bars.len() as f32;
        let total_h = BAR_H * n + BAR_GAP * (n - 1.0).max(0.0);
        let y_start = ((bounds.height - total_h) / 2.0).max(0.0);

        let mut frame = cosmic::widget::canvas::Frame::new(renderer, bounds.size());
        let block_w = (bounds.width - BLOCK_GAP * (BLOCKS as f32 - 1.0)) / BLOCKS as f32;

        for (bar_idx, (level, peak)) in bars.iter().enumerate() {
            let y = y_start + bar_idx as f32 * (BAR_H + BAR_GAP);
            let visual_level = level_to_visual(*level);
            let visual_peak = level_to_visual(*peak);
            let filled = (visual_level * BLOCKS as f32).ceil() as usize;
            let peak_block =
                ((visual_peak * (BLOCKS - 1) as f32).round() as usize).min(BLOCKS - 1);

            for i in 0..BLOCKS {
                let x = i as f32 * (block_w + BLOCK_GAP);
                let active_color = if i < 6 {
                    Color::from_rgb8(0x3d, 0xc4, 0x3d)
                } else if i < 8 {
                    Color::from_rgb8(0xe0, 0xc0, 0x00)
                } else {
                    Color::from_rgb8(0xe0, 0x40, 0x40)
                };
                let color = if i < filled {
                    active_color
                } else {
                    Color { a: 0.2, ..active_color }
                };
                frame.fill_rectangle(Point::new(x, y), Size::new(block_w, BAR_H), color);
                if i == peak_block && visual_peak > 0.05 && i >= filled {
                    frame.fill_rectangle(
                        Point::new(x, y),
                        Size::new(block_w, BAR_H),
                        Color { a: 0.7, ..active_color },
                    );
                }
            }
        }

        vec![frame.into_geometry()]
    }
}

/// VU bar for the panel (fixed 56×16 px).
pub fn vu_bar<M: 'static>(level: f32, peak: f32) -> Element<'static, M> {
    cosmic::widget::Canvas::new(VuBar { level, peak })
        .width(cosmic::iced::Length::Fixed(56.0))
        .height(cosmic::iced::Length::Fixed(16.0))
        .into()
}

// ── Popup VU bar ───────────────────────────────────────────────────────────────

/// VU bar for the recording popup — fills available width, block-segmented appearance.
/// Uses a row of coloured containers instead of Canvas to avoid the popup canvas
/// rendering-position bug (canvas draws at abs 0,0 rather than its layout position).
pub fn vu_bar_popup<M: 'static>(level: f32, peak: f32) -> Element<'static, M> {
    use cosmic::iced::{Color, Length};

    const BLOCKS: usize = 24;
    const BAR_H: f32 = 10.0;

    let visual_level = level_to_visual(level);
    let visual_peak = level_to_visual(peak);
    let filled = (visual_level * BLOCKS as f32).ceil() as usize;
    let peak_block = ((visual_peak * (BLOCKS - 1) as f32).round() as usize).min(BLOCKS - 1);

    let green_end = BLOCKS * 6 / 10;
    let yellow_end = BLOCKS * 8 / 10;

    let mut row = cosmic::widget::row().spacing(2);

    for i in 0..BLOCKS {
        let base_color = if i < green_end {
            Color::from_rgb8(0x3d, 0xc4, 0x3d)
        } else if i < yellow_end {
            Color::from_rgb8(0xe0, 0xc0, 0x00)
        } else {
            Color::from_rgb8(0xe0, 0x40, 0x40)
        };

        let is_peak = i == peak_block && visual_peak > 0.05 && i >= filled;
        let color = if i < filled {
            base_color
        } else if is_peak {
            Color { a: 0.7, ..base_color }
        } else {
            Color { a: 0.2, ..base_color }
        };

        let block: Element<'static, M> = cosmic::widget::container(
            cosmic::widget::horizontal_space(),
        )
        .width(Length::Fill)
        .height(Length::Fixed(BAR_H))
        .class(cosmic::theme::Container::custom(move |_| {
            cosmic::iced::widget::container::Style {
                background: Some(color.into()),
                ..Default::default()
            }
        }))
        .into();

        row = row.push(block);
    }

    row.width(Length::Fill).into()
}
