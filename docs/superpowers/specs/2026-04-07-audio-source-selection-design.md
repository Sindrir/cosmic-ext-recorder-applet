# Audio Source Selection — Design Spec

**Date:** 2026-04-07
**Status:** Approved

## Overview

Add microphone selection and desktop audio app/sink selection to the recorder applet. Both choices persist in config. Non-default selections are clearly indicated in the UI.

---

## 1. Config & Data Model

### New `config.rs` additions

```rust
pub mic_source: Option<String>,   // None = system default, Some = node.name
pub desktop_source: DesktopSource,
```

```rust
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DesktopSource {
    AllOutput,       // current behavior — capture default sink monitor via wpctl
    App(String),     // specific running app — Stream/Output/Audio node.name
    Sink(String),    // specific output sink — Audio/Sink node.name
}

impl Default for DesktopSource {
    fn default() -> Self { Self::AllOutput }
}
```

Both fields default to "use system default / all output".

### New `src/audio_devices.rs` module

```rust
pub enum DeviceKind { MicSource, RunningApp, OutputSink }

pub struct AudioDevice {
    pub node_name: String,
    pub display_name: String,  // node.description → application.name → node.name
    pub kind: DeviceKind,
}

pub async fn list_audio_devices() -> Result<Vec<AudioDevice>, String>
```

Runs `pw-dump`, parses its JSON output, and returns all three device kinds.
Sort order: `RunningApp` first, then `MicSource` and `OutputSink` alphabetically.
Display name resolution: `node.description` → `application.name` → `node.name`.

---

## 2. UI — Sources Accordion

### Placement

A new **"Sources"** accordion button in `view_idle()`, positioned **above** the existing "Settings" accordion. Controlled by `sources_open: bool` in `AppModel`.

### Accordion contents (when open)

- **Mic row** (only when `record_mic = true`): `combo_box` with "System default" as first item, followed by all `MicSource` devices. Reflects `config.mic_source`.
- **Desktop audio row** (only when `record_desktop = true`): `combo_box` with "All output" first, then `RunningApp` entries (labeled by app name), then `OutputSink` entries. Reflects `config.desktop_source`.
- **Refresh button**: small icon button to re-run `pw-dump`. Devices are also refreshed automatically when the accordion opens.

### Non-default indicators

1. **Sources accordion header** (visible even when collapsed): when any non-default is active, append active names: `"Sources · Blue Yeti"` or `"Sources · Firefox, Blue Yeti"`.
2. **Recording view** (`view_recording`): small caption below `active_recording_label` when non-default, e.g. `"mic: Blue Yeti · desktop: Firefox"`.

### New `Message` variants

```rust
ToggleSources,                      // toggle accordion + trigger device refresh
RefreshDevices,                     // fire pw-dump async task
DevicesLoaded(Vec<AudioDevice>),    // async result
MicSourceChanged(Option<String>),   // None = default; saves to config
DesktopSourceChanged(DesktopSource),// saves to config
```

### New `AppModel` fields

```rust
sources_open: bool,
available_mics: Vec<AudioDevice>,
available_desktop_sources: Vec<AudioDevice>,
devices_loading: bool,
```

---

## 3. Recording Changes

### `spawn_recording` / `RecordingSession`

Add `mic_source: Option<String>` and `desktop_source: DesktopSource` parameters/fields.

**Mic recording:**
- `None` → `pw-record --rate=... --channels=1 <path>` (unchanged)
- `Some(name)` → `pw-record --target=<name> --rate=... --channels=1 <path>`

**Desktop recording branches on `DesktopSource`:**
- `AllOutput` → existing behavior: `discover_monitor_source()` + `pw-record --target=<name> -P '{"stream.capture.sink":true}' ...`
- `Sink(name)` → skip discovery: `pw-record --target=<name> -P '{"stream.capture.sink":true}' ...`
- `App(name)` → `pw-record --target=<name> ...` (no `capture.sink` — captures app stream directly)

**`RecordingSession::resume()`** uses the same branching; for `App`/`Sink` modes the node name is cached in `monitor_source` at session start (no re-discovery on resume).

### VU monitor

Change `spawn_monitor` to accept a `MonitorTarget` enum instead of `Option<String> + bool`:

```rust
pub enum MonitorTarget {
    DefaultMic,
    Mic(String),          // --target=<name>
    DesktopAll,           // discover default sink + capture.sink
    DesktopSink(String),  // --target=<name> + capture.sink
    DesktopApp(String),   // --target=<name>, no capture.sink
}
```

VU subscriptions in `app.rs` derive the appropriate `MonitorTarget` from current config.

### Daemon (`dbus.rs`)

`start()` reads config fresh at recording time (existing pattern). Pass `config.mic_source` and `config.desktop_source` through to `spawn_recording`. No D-Bus interface changes required.

---

## 4. Error Handling

- If a persisted `App(name)` node is no longer running at recording start, fall back to `AllOutput` and show a non-fatal warning message (existing `error_message` field).
- If a persisted `Mic(name)` is not found, fall back to default mic with a warning.
- `pw-dump` failure during device enumeration: show error in `error_message`, leave existing device lists unchanged.

---

## 5. Out of Scope

- VU meter panel applet (`vu_meter.rs`) — sources subscription left unchanged for now (it already reads config, will pick up mic/desktop source on next recording start naturally via D-Bus state).
- Creating or managing PipeWire virtual sinks.
- Multi-app capture (more than one app simultaneously).
