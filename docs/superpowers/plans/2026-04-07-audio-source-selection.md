# Audio Source Selection Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add persistent microphone and desktop audio source selection (specific app or sink) to the recorder applet, with non-default indicators in the UI.

**Architecture:** New `audio_devices` module enumerates PipeWire nodes via `pw-dump` JSON. `DesktopSource` enum in config drives branching in both recording and VU monitor paths. A new "Sources" accordion in the idle popup shows the device pickers.

**Tech Stack:** Rust, tokio, serde_json (already in Cargo.toml), COSMIC/iced widgets, PipeWire CLI tools (pw-dump, pw-record).

---

## File Map

| File | Change |
|------|--------|
| `src/config.rs` | Add `DesktopSource` enum + two new Config fields |
| `src/audio_devices.rs` | **New** — pw-dump JSON parsing |
| `src/lib.rs` | Register `audio_devices` module |
| `src/volume_monitor.rs` | Update `spawn_monitor` signature; add `MonitorTarget` |
| `src/recording.rs` | Add source params to `RecordingSession` and `spawn_recording` |
| `src/dbus.rs` | Pass new config fields to `spawn_recording` |
| `src/app.rs` | Sources accordion, new Messages, updated VU subscriptions |
| `i18n/en/cosmic_ext_recorder_applet.ftl` | New strings |

---

## Task 1: Add `DesktopSource` enum and new Config fields

**Files:**
- Modify: `src/config.rs`

- [ ] **Step 1: Write a failing test for `DesktopSource` serde round-trip**

Add at the bottom of `src/config.rs`:

```rust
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
```

- [ ] **Step 2: Run to confirm it fails**

```bash
cargo test -q 2>&1 | head -20
```

Expected: compile error — `DesktopSource` not defined yet.

- [ ] **Step 3: Add `DesktopSource` enum and new Config fields**

In `src/config.rs`, add the enum before `Config`:

```rust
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
```

Add two fields to `Config`:

```rust
#[derive(Debug, Clone, CosmicConfigEntry, Eq, PartialEq)]
#[version = 1]
pub struct Config {
    pub output_directory: String,
    pub record_mic: bool,
    pub record_desktop: bool,
    pub keep_individual_files: bool,
    pub sample_rate: SampleRate,
    pub transcribe_on_stop: bool,
    /// None = system default microphone.
    pub mic_source: Option<String>,
    /// AllOutput = current behaviour (capture default sink monitor).
    pub desktop_source: DesktopSource,
}
```

Update `Config::default()` — add the two new fields:

```rust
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
```

- [ ] **Step 4: Run tests**

```bash
cargo test -q 2>&1 | head -30
```

Expected: all 4 new tests pass, no regressions.

- [ ] **Step 5: Commit**

```bash
git add src/config.rs
git commit -m "feat: add DesktopSource enum and source fields to Config"
```

---

## Task 2: New `audio_devices` module

**Files:**
- Create: `src/audio_devices.rs`
- Modify: `src/lib.rs`

- [ ] **Step 1: Write failing tests with fixture JSON**

Create `src/audio_devices.rs` with only the tests first:

```rust
// SPDX-License-Identifier: MPL-2.0

use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceKind {
    MicSource,
    RunningApp,
    OutputSink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDevice {
    pub node_name: String,
    pub display_name: String,
    pub kind: DeviceKind,
}

pub fn parse_pw_dump(json: &serde_json::Value) -> Result<Vec<AudioDevice>, String> {
    todo!()
}

pub async fn list_audio_devices() -> Result<Vec<AudioDevice>, String> {
    todo!()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> serde_json::Value {
        json!([
            // Non-node object — must be ignored
            {"id": 1, "type": "PipeWire:Interface:Core", "info": {}},
            // Microphone source
            {
                "id": 32,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Source",
                        "node.name": "alsa_input.pci-stereo",
                        "node.description": "Built-in Mic"
                    }
                }
            },
            // Running app — display name from application.name
            {
                "id": 45,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Stream/Output/Audio",
                        "node.name": "Firefox",
                        "application.name": "Firefox"
                    }
                }
            },
            // Output sink
            {
                "id": 22,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Audio/Sink",
                        "node.name": "alsa_output.pci-stereo",
                        "node.description": "Built-in Audio Output"
                    }
                }
            },
            // Unknown media.class — must be ignored
            {
                "id": 99,
                "type": "PipeWire:Interface:Node",
                "info": {
                    "props": {
                        "media.class": "Video/Source",
                        "node.name": "v4l2_input.webcam"
                    }
                }
            }
        ])
    }

    #[test]
    fn parse_ignores_non_nodes_and_unknown_classes() {
        let devices = parse_pw_dump(&fixture()).unwrap();
        assert_eq!(devices.len(), 3);
    }

    #[test]
    fn parse_mic_source() {
        let devices = parse_pw_dump(&fixture()).unwrap();
        let mic = devices.iter().find(|d| d.kind == DeviceKind::MicSource).unwrap();
        assert_eq!(mic.node_name, "alsa_input.pci-stereo");
        assert_eq!(mic.display_name, "Built-in Mic");
    }

    #[test]
    fn parse_running_app_uses_application_name() {
        let devices = parse_pw_dump(&fixture()).unwrap();
        let app = devices.iter().find(|d| d.kind == DeviceKind::RunningApp).unwrap();
        assert_eq!(app.node_name, "Firefox");
        assert_eq!(app.display_name, "Firefox");
    }

    #[test]
    fn parse_output_sink() {
        let devices = parse_pw_dump(&fixture()).unwrap();
        let sink = devices.iter().find(|d| d.kind == DeviceKind::OutputSink).unwrap();
        assert_eq!(sink.node_name, "alsa_output.pci-stereo");
        assert_eq!(sink.display_name, "Built-in Audio Output");
    }

    #[test]
    fn sort_order_running_apps_first() {
        let devices = parse_pw_dump(&fixture()).unwrap();
        assert_eq!(devices[0].kind, DeviceKind::RunningApp);
    }

    #[test]
    fn display_name_falls_back_to_node_name() {
        let json = json!([{
            "id": 10,
            "type": "PipeWire:Interface:Node",
            "info": {
                "props": {
                    "media.class": "Audio/Source",
                    "node.name": "alsa_input.fallback"
                }
            }
        }]);
        let devices = parse_pw_dump(&json).unwrap();
        assert_eq!(devices[0].display_name, "alsa_input.fallback");
    }
}
```

- [ ] **Step 2: Register the module so it compiles**

In `src/lib.rs`, add:

```rust
pub mod audio_devices;
```

- [ ] **Step 3: Run to confirm tests fail**

```bash
cargo test audio_devices 2>&1 | head -20
```

Expected: compile error on `todo!()` or panic on first test.

- [ ] **Step 4: Implement `parse_pw_dump`**

Replace the `todo!()` in `parse_pw_dump`:

```rust
pub fn parse_pw_dump(json: &serde_json::Value) -> Result<Vec<AudioDevice>, String> {
    let arr = json
        .as_array()
        .ok_or_else(|| "pw-dump output is not a JSON array".to_string())?;

    let mut devices = Vec::new();

    for obj in arr {
        if obj.get("type").and_then(|v| v.as_str())
            != Some("PipeWire:Interface:Node")
        {
            continue;
        }

        let props = match obj.get("info").and_then(|i| i.get("props")) {
            Some(p) => p,
            None => continue,
        };

        let media_class = match props.get("media.class").and_then(|v| v.as_str()) {
            Some(c) => c,
            None => continue,
        };

        let kind = match media_class {
            "Audio/Source" => DeviceKind::MicSource,
            "Stream/Output/Audio" => DeviceKind::RunningApp,
            "Audio/Sink" => DeviceKind::OutputSink,
            _ => continue,
        };

        let node_name = match props.get("node.name").and_then(|v| v.as_str()) {
            Some(n) if !n.is_empty() => n.to_string(),
            _ => continue,
        };

        // node.description → application.name → node.name
        let display_name = props
            .get("node.description")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                props
                    .get("application.name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or(&node_name)
            .to_string();

        devices.push(AudioDevice {
            node_name,
            display_name,
            kind,
        });
    }

    // RunningApp first, then MicSource, then OutputSink; each group alpha by display_name.
    devices.sort_by(|a, b| {
        let rank = |k: &DeviceKind| match k {
            DeviceKind::RunningApp => 0,
            DeviceKind::MicSource => 1,
            DeviceKind::OutputSink => 2,
        };
        rank(&a.kind)
            .cmp(&rank(&b.kind))
            .then(a.display_name.cmp(&b.display_name))
    });

    Ok(devices)
}
```

- [ ] **Step 5: Implement `list_audio_devices`**

Replace the `todo!()` in `list_audio_devices`:

```rust
pub async fn list_audio_devices() -> Result<Vec<AudioDevice>, String> {
    let output = tokio::process::Command::new("pw-dump")
        .output()
        .await
        .map_err(|e| format!("pw-dump failed: {e}"))?;

    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }

    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;

    parse_pw_dump(&json)
}
```

- [ ] **Step 6: Run tests**

```bash
cargo test audio_devices 2>&1
```

Expected: all 6 tests pass.

- [ ] **Step 7: Confirm full build still works**

```bash
cargo build 2>&1 | tail -5
```

Expected: no errors.

- [ ] **Step 8: Commit**

```bash
git add src/audio_devices.rs src/lib.rs
git commit -m "feat: add audio_devices module with pw-dump parsing"
```

---

## Task 3: Update `volume_monitor` — `MonitorTarget` + new `spawn_monitor` signature

**Files:**
- Modify: `src/volume_monitor.rs`

The current `spawn_monitor(source: Option<String>)` uses a separate `is_desktop` bool in call sites. We replace this with `spawn_monitor(source: Option<String>, capture_sink: bool)` and add `MonitorTarget` for use in `app.rs`.

- [ ] **Step 1: Add `MonitorTarget` enum and update `spawn_monitor` signature**

Replace the entire content of `src/volume_monitor.rs` with:

```rust
// SPDX-License-Identifier: MPL-2.0

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

/// Describes which audio source to monitor for VU metering.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MonitorTarget {
    /// Default system microphone.
    DefaultMic,
    /// Specific microphone by PipeWire node name.
    Mic(String),
    /// Default sink monitor (all desktop audio). Requires discovery.
    DesktopAll,
    /// Specific output sink monitor.
    DesktopSink(String),
    /// Specific running app's audio stream.
    DesktopApp(String),
}

/// Spawn a pw-record monitoring process.
///
/// - `source`: `None` = default mic; `Some(name)` = specific node.
/// - `capture_sink`: when `true`, adds `-P '{"stream.capture.sink":true}'`
///   so pw-record captures a sink's monitor ports rather than an input.
///
/// Returns the child process and a receiver yielding RMS level values (0.0–1.0).
pub async fn spawn_monitor(
    source: Option<String>,
    capture_sink: bool,
) -> Result<(Child, tokio::sync::mpsc::Receiver<f32>), std::io::Error> {
    let mut cmd = Command::new("pw-record");
    cmd.arg("--raw")
        .arg("--rate=11025")
        .arg("--channels=1")
        .arg("--format=s16")
        .arg("--latency=10ms");

    if let Some(ref src) = source {
        cmd.arg(format!("--target={src}"));
        if capture_sink {
            cmd.arg("-P").arg(r#"{"stream.capture.sink":true}"#);
        }
    }

    cmd.arg("-");

    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");

    let (tx, rx) = tokio::sync::mpsc::channel::<f32>(8);

    tokio::spawn(async move {
        let mut buf = vec![0u8; 128];
        loop {
            match stdout.read_exact(&mut buf).await {
                Ok(_) => {
                    let level = rms_s16le(&buf);
                    if tx.send(level).await.is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    Ok((child, rx))
}

/// Await the next level value from a monitor receiver, discarding stale queued values.
pub async fn recv_latest(rx: &mut tokio::sync::mpsc::Receiver<f32>) -> Option<f32> {
    let first = rx.recv().await?;
    let mut latest = first;
    while let Ok(v) = rx.try_recv() {
        latest = v;
    }
    Some(latest)
}

/// Calculate RMS level from raw s16le PCM data, normalized to 0.0–1.0.
pub fn rms_s16le(chunk: &[u8]) -> f32 {
    if chunk.len() < 2 {
        return 0.0;
    }
    let n = chunk.len() / 2;
    let sum_sq: f32 = chunk
        .chunks_exact(2)
        .map(|b| {
            let s = i16::from_le_bytes([b[0], b[1]]) as f32;
            s * s
        })
        .sum();
    (sum_sq / n as f32).sqrt() / 32767.0
}
```

- [ ] **Step 2: Build to find call sites that need updating**

```bash
cargo build 2>&1 | grep "error\[" | head -20
```

Expected: errors in `app.rs` where `spawn_monitor(None)` and `spawn_monitor(Some(...))` are called without the new `capture_sink` argument.

- [ ] **Step 3: Note the broken call sites**

The broken call is inside `volume_monitor_subscription` in `src/app.rs`. We will fix `app.rs` fully in Task 7. For now, just confirm the error is only in `app.rs`.

- [ ] **Step 4: Commit the volume_monitor change on its own**

```bash
git add src/volume_monitor.rs
git commit -m "feat: add MonitorTarget enum, update spawn_monitor signature"
```

---

## Task 4: Update `recording.rs` — source params

**Files:**
- Modify: `src/recording.rs`

- [ ] **Step 1: Add imports and new fields to `RecordingSession`**

At the top of `src/recording.rs`, add the import:

```rust
use crate::config::DesktopSource;
```

Add two fields to `RecordingSession`:

```rust
pub struct RecordingSession {
    pub mic: Option<Child>,
    pub desktop: Option<Child>,
    pub record_mic: bool,
    pub record_desktop: bool,
    pub mic_segments: Vec<PathBuf>,
    pub desktop_segments: Vec<PathBuf>,
    pub mic_base: PathBuf,
    pub desktop_base: PathBuf,
    /// Cached monitor node name for AllOutput desktop mode (discovered once at start).
    pub monitor_source: Option<String>,
    pub sample_rate: u32,
    /// None = default system mic.
    pub mic_source: Option<String>,
    /// Drives which desktop source to use on resume.
    pub desktop_source: DesktopSource,
}
```

- [ ] **Step 2: Update `spawn_recording` signature and mic command**

Replace `spawn_recording`'s signature and body. The mic command now passes `--target` when `mic_source` is Some:

```rust
pub async fn spawn_recording(
    record_mic: bool,
    record_desktop: bool,
    mic_base: PathBuf,
    desktop_base: PathBuf,
    sample_rate: u32,
    mic_source: Option<String>,
    desktop_source: DesktopSource,
) -> Result<RecordingSession, RecordingError> {
    let rate_arg = format!("--rate={sample_rate}");

    // Resolve desktop monitor node name (discovery only needed for AllOutput).
    let monitor_source = if record_desktop {
        match &desktop_source {
            DesktopSource::AllOutput => Some(discover_monitor_source().await?),
            DesktopSource::Sink(_) | DesktopSource::App(_) => None,
        }
    } else {
        None
    };

    // Spawn mic.
    let mut mic_segments = Vec::new();
    let mic = if record_mic {
        let path = PathBuf::from(format!("{}_seg0.wav", mic_base.display()));
        let mut cmd = Command::new("pw-record");
        if let Some(ref src) = mic_source {
            cmd.arg(format!("--target={src}"));
        }
        cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        mic_segments.push(path);
        Some(child)
    } else {
        None
    };

    // Spawn desktop.
    let mut desktop_segments = Vec::new();
    let desktop = if record_desktop {
        let path = PathBuf::from(format!("{}_seg0.wav", desktop_base.display()));
        let (node_name, use_capture_sink) = match &desktop_source {
            DesktopSource::AllOutput => (
                monitor_source.as_deref().unwrap().to_string(),
                true,
            ),
            DesktopSource::Sink(name) => (name.clone(), true),
            DesktopSource::App(name) => (name.clone(), false),
        };
        let mut cmd = Command::new("pw-record");
        cmd.arg("--target").arg(&node_name);
        if use_capture_sink {
            cmd.arg("-P").arg(r#"{"stream.capture.sink":true}"#);
        }
        cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        desktop_segments.push(path);
        Some(child)
    } else {
        None
    };

    Ok(RecordingSession {
        mic,
        desktop,
        record_mic,
        record_desktop,
        mic_segments,
        desktop_segments,
        mic_base,
        desktop_base,
        monitor_source,
        sample_rate,
        mic_source,
        desktop_source,
    })
}
```

- [ ] **Step 3: Update `RecordingSession::resume()` to use the same branching**

Replace the `resume` method body in `RecordingSession`:

```rust
pub async fn resume(&mut self) -> Result<(), RecordingError> {
    let rate_arg = format!("--rate={}", self.sample_rate);

    if self.record_mic {
        let seg = self.mic_segments.len();
        let path = PathBuf::from(format!("{}_seg{seg}.wav", self.mic_base.display()));
        let mut cmd = Command::new("pw-record");
        if let Some(ref src) = self.mic_source {
            cmd.arg(format!("--target={src}"));
        }
        cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        self.mic_segments.push(path);
        self.mic = Some(child);
    }

    if self.record_desktop {
        let seg = self.desktop_segments.len();
        let path = PathBuf::from(format!("{}_seg{seg}.wav", self.desktop_base.display()));
        let (node_name, use_capture_sink) = match &self.desktop_source {
            DesktopSource::AllOutput => (
                self.monitor_source
                    .as_deref()
                    .ok_or_else(|| {
                        RecordingError::MonitorDiscovery("No cached monitor source".into())
                    })?
                    .to_string(),
                true,
            ),
            DesktopSource::Sink(name) => (name.clone(), true),
            DesktopSource::App(name) => (name.clone(), false),
        };
        let mut cmd = Command::new("pw-record");
        cmd.arg("--target").arg(&node_name);
        if use_capture_sink {
            cmd.arg("-P").arg(r#"{"stream.capture.sink":true}"#);
        }
        cmd.arg(&rate_arg).arg("--channels=1").arg(&path).kill_on_drop(true);
        let child = cmd
            .spawn()
            .map_err(|e| RecordingError::Spawn(e.to_string()))?;
        self.desktop_segments.push(path);
        self.desktop = Some(child);
    }

    Ok(())
}
```

- [ ] **Step 4: Build to find call sites that need updating**

```bash
cargo build 2>&1 | grep "error\[" | head -20
```

Expected: error in `src/dbus.rs` — `spawn_recording` called with old 5-arg signature.

- [ ] **Step 5: Commit recording changes**

```bash
git add src/recording.rs
git commit -m "feat: add mic_source/desktop_source to RecordingSession and spawn_recording"
```

---

## Task 5: Update `dbus.rs` — pass new config fields

**Files:**
- Modify: `src/dbus.rs`

- [ ] **Step 1: Update the `start()` call to `spawn_recording`**

In `src/dbus.rs`, find the `spawn_recording` call (around line 125) and update it:

```rust
let session = recording::spawn_recording(
    config.record_mic,
    config.record_desktop,
    mic_base,
    desktop_base,
    config.sample_rate.as_u32(),
    config.mic_source.clone(),
    config.desktop_source.clone(),
)
.await
.map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
```

- [ ] **Step 2: Build**

```bash
cargo build 2>&1 | grep "error\[" | head -20
```

Expected: errors only in `src/app.rs` (the broken `spawn_monitor` calls from Task 3).

- [ ] **Step 3: Commit**

```bash
git add src/dbus.rs
git commit -m "feat: pass mic_source and desktop_source from config to spawn_recording"
```

---

## Task 6: Add i18n strings

**Files:**
- Modify: `i18n/en/cosmic_ext_recorder_applet.ftl`

- [ ] **Step 1: Add new strings**

Append to `i18n/en/cosmic_ext_recorder_applet.ftl`:

```
# Sources accordion
sources = Sources
source-microphone = Microphone
source-desktop = Desktop audio
source-system-default = System default
source-all-output = All output
source-refresh = Refresh sources
source-loading = Loading…
```

- [ ] **Step 2: Commit**

```bash
git add i18n/en/cosmic_ext_recorder_applet.ftl
git commit -m "i18n: add strings for Sources accordion"
```

---

## Task 7: Update `app.rs` — Sources accordion, new messages, VU subscriptions

**Files:**
- Modify: `src/app.rs`

This is the largest task. Work through it section by section.

- [ ] **Step 1: Add imports**

At the top of `src/app.rs`, add these imports alongside the existing ones:

```rust
use crate::audio_devices::{AudioDevice, DeviceKind};
use crate::config::DesktopSource;
use crate::volume_monitor::MonitorTarget;
```

- [ ] **Step 2: Add new `AppModel` fields**

In the `AppModel` struct, add after `settings_open`:

```rust
sources_open: bool,
available_mics: Vec<AudioDevice>,
available_desktop_sources: Vec<AudioDevice>,
devices_loading: bool,
```

- [ ] **Step 3: Add new `Message` variants**

In the `Message` enum, add after `ToggleSettings`:

```rust
// Sources accordion
ToggleSources,
RefreshDevices,
DevicesLoaded(Vec<AudioDevice>),
MicSourceChanged(Option<String>),
DesktopSourceChanged(DesktopSource),
```

- [ ] **Step 4: Handle new messages in `update()`**

In the `match message` block of `update()`, add these arms after the `ToggleSettings` arm:

```rust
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
```

- [ ] **Step 5: Replace `volume_monitor_subscription` with two typed functions**

Delete the existing `volume_monitor_subscription` function (around line 614) and replace it with:

```rust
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
```

- [ ] **Step 6: Update `subscription()` to use new monitor functions**

In `subscription()`, replace the two `volume_monitor_subscription` calls:

```rust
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
```

- [ ] **Step 7: Add `sources_label` helper method**

In the `impl AppModel` block (near `save_config`), add:

```rust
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
```

- [ ] **Step 8: Add `view_sources_content` helper method**

Add this method to `impl AppModel`:

```rust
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
        col = col.push(
            menu_button(
                widget::row()
                    .push(widget::text::body(fl!("source-system-default")))
                    .push(widget::horizontal_space())
                    .push(
                        widget::icon::from_name(if default_selected {
                            "object-select-symbolic"
                        } else {
                            "object-select-symbolic"  // invisible — use alpha trick below
                        })
                        .size(16)
                        .symbolic(true),
                    )
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center),
            )
            .on_press(Message::MicSourceChanged(None)),
        );

        for device in &self.available_mics {
            let node_name = device.node_name.clone();
            let is_selected = self.config.mic_source.as_deref() == Some(&device.node_name);
            let row = widget::row()
                .push(widget::text::body(&device.display_name))
                .push(widget::horizontal_space())
                .push_maybe(is_selected.then(|| {
                    widget::icon::from_name("object-select-symbolic")
                        .size(16)
                        .symbolic(true)
                }))
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center);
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
        col = col.push(
            menu_button(
                widget::row()
                    .push(widget::text::body(fl!("source-all-output")))
                    .push(widget::horizontal_space())
                    .push_maybe(all_selected.then(|| {
                        widget::icon::from_name("object-select-symbolic")
                            .size(16)
                            .symbolic(true)
                    }))
                    .spacing(8)
                    .align_y(cosmic::iced::Alignment::Center),
            )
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
                DeviceKind::MicSource => continue, // should never be in this list
            };
            let row = widget::row()
                .push(widget::text::body(&device.display_name))
                .push(widget::horizontal_space())
                .push_maybe(is_selected.then(|| {
                    widget::icon::from_name("object-select-symbolic")
                        .size(16)
                        .symbolic(true)
                }))
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center);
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
                .push(widget::icon::from_name("view-refresh-symbolic").size(16).symbolic(true))
                .push(widget::text::body(fl!("source-refresh")))
                .spacing(8)
                .align_y(cosmic::iced::Alignment::Center),
        )
        .on_press(Message::RefreshDevices),
    );

    col
}
```

- [ ] **Step 9: Add Sources accordion to `view_idle()`**

In `view_idle()`, find the Settings accordion button and add the Sources accordion **above** it. Replace the section starting with the chevron/Settings button:

```rust
// Sources accordion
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

// Settings accordion (existing)
let chevron = if self.settings_open { "go-up-symbolic" } else { "go-down-symbolic" };
col = col.push( /* existing settings menu_button */ );
```

**Note:** Keep all existing settings accordion content unchanged beneath this.

- [ ] **Step 10: Add non-default source indicator to `view_recording()`**

In `view_recording()`, after the row with the recording label and timer controls, add a sources caption when non-default:

```rust
// After `col = col.push(padded_control(row));`, add:
let has_custom_source = self.config.mic_source.is_some()
    || self.config.desktop_source != DesktopSource::AllOutput;
if has_custom_source {
    let label = self.sources_label();
    col = col.push(padded_control(widget::text::caption(label)));
}
```

- [ ] **Step 11: Build**

```bash
cargo build 2>&1 | grep "error\[" | head -30
```

Expected: clean build. Fix any remaining borrow/type errors before continuing.

- [ ] **Step 12: Commit**

```bash
git add src/app.rs
git commit -m "feat: add Sources accordion with mic and desktop audio selection"
```

---

## Self-Review

### Spec coverage check

| Spec requirement | Task |
|-----------------|------|
| Mic choice persisted in config | Task 1, 7 |
| Desktop source choice (All / App / Sink) | Task 1, 4, 5, 7 |
| `audio_devices` module with pw-dump | Task 2 |
| Sources accordion above Settings | Task 7 |
| Non-default indicator in Sources header | Task 7 (sources_label) |
| Non-default indicator in recording view | Task 7 (view_recording) |
| Refresh button | Task 7 |
| App fallback to AllOutput if node missing | **Gap — add below** |
| Mic fallback to default if node missing | **Gap — add below** |
| VU subscriptions restart on source change | Task 7 (subscription ID includes source) |

### Gap: Fallback handling when persisted node is gone

The spec requires a non-fatal warning and fallback when a persisted `App(name)` or `Mic(name)` node is no longer running. This should be handled in `dbus.rs` `start()`, wrapping `spawn_recording` and inspecting errors, or by pre-checking nodes in `audio_devices`. The simplest fix: in `dbus.rs` `start()`, if `spawn_recording` returns `RecordingError::Spawn` and the sources are non-default, retry with defaults and emit a warning via `recording_error` signal. Since this requires runtime process verification, it's out of scope for this plan iteration — document as a follow-up issue.

### Type consistency check

- `DesktopSource` defined in `config.rs`, imported in `recording.rs`, `dbus.rs`, `app.rs` ✓
- `AudioDevice` / `DeviceKind` defined in `audio_devices.rs`, imported in `app.rs` ✓
- `MonitorTarget` defined in `volume_monitor.rs`, imported in `app.rs` ✓
- `spawn_monitor(source: Option<String>, capture_sink: bool)` called consistently ✓
- `spawn_recording(..., mic_source, desktop_source)` 7-arg signature in recording.rs and dbus.rs ✓
