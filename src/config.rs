// SPDX-License-Identifier: MPL-2.0

use cosmic::cosmic_config::{self, cosmic_config_derive::CosmicConfigEntry, CosmicConfigEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SampleRate {
    Hz16000,
    Hz44100,
    Hz48000,
}

impl SampleRate {
    pub fn as_u32(self) -> u32 {
        match self {
            Self::Hz16000 => 16_000,
            Self::Hz44100 => 44_100,
            Self::Hz48000 => 48_000,
        }
    }
}

impl Default for SampleRate {
    fn default() -> Self {
        Self::Hz16000
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DesktopSource {
    /// Capture the default sink's monitor (current behaviour).
    AllOutput,
    /// Capture a specific running application's audio stream.
    App(String),
    /// Capture a specific output sink's monitor.
    Sink(String),
}

impl Default for DesktopSource {
    fn default() -> Self {
        Self::AllOutput
    }
}

#[derive(Debug, Clone, CosmicConfigEntry, Eq, PartialEq)]
#[version = 1]
pub struct Config {
    pub output_directory: String,
    pub record_mic: bool,
    pub record_desktop: bool,
    /// When true, keep individual mic/desktop tracks in addition to the merged file.
    /// When false (default), only the merged file is saved; individual tracks are deleted.
    pub keep_individual_files: bool,
    pub sample_rate: SampleRate,
    /// Automatically transcribe recordings via the transcriber daemon on stop.
    pub transcribe_on_stop: bool,
    /// None = system default microphone.
    pub mic_source: Option<String>,
    /// AllOutput = current behaviour (capture default sink monitor).
    pub desktop_source: DesktopSource,
}

impl Default for Config {
    fn default() -> Self {
        let recordings_dir = dirs::audio_dir()
            .or_else(dirs::home_dir)
            .map(|d| d.join("Recordings"))
            .unwrap_or_else(|| "~/Recordings".into());

        Self {
            output_directory: recordings_dir.to_string_lossy().into_owned(),
            record_mic: true,
            record_desktop: true,
            keep_individual_files: false,
            sample_rate: SampleRate::default(),
            transcribe_on_stop: false,
            mic_source: None,
            desktop_source: DesktopSource::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_source_serde_all_output() {
        let s = DesktopSource::AllOutput;
        let json = serde_json::to_string(&s).unwrap();
        let back: DesktopSource = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn desktop_source_serde_app() {
        let s = DesktopSource::App("Firefox".to_string());
        let json = serde_json::to_string(&s).unwrap();
        let back: DesktopSource = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn desktop_source_serde_sink() {
        let s = DesktopSource::Sink("alsa_output.pci-0000".to_string());
        let json = serde_json::to_string(&s).unwrap();
        let back: DesktopSource = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn config_default_sources() {
        let c = Config::default();
        assert_eq!(c.mic_source, None);
        assert_eq!(c.desktop_source, DesktopSource::AllOutput);
    }
}
