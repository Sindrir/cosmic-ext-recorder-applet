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
        }
    }
}
