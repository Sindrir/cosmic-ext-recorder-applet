# Recorder for COSMIC™

> **Unofficial third-party applet.** This project is not affiliated with or endorsed by System76. COSMIC™ is a trademark of System76.

> **Vibe coded.** This project was heavily developed with [Claude](https://claude.ai) (AI assistant) for my own personal use. Use at your own discretion.

An audio recorder applet for the [COSMIC™](https://github.com/pop-os/cosmic-epoch) desktop. Records microphone and desktop audio independently, then merges them into a single file using `ffmpeg`.

## Features

- Record microphone, desktop audio, or both simultaneously
- Pause and resume recordings
- Live elapsed-time display in the panel popup
- Automatic merge of mic + desktop tracks via `ffmpeg` (`amix`)
- Option to keep individual track files alongside the merged output
- Rename recordings immediately after stopping
- Optional label appended to the timestamp-based filename
- D-Bus activated daemon — starts on demand, survives applet restarts

## Architecture

The applet is split into two binaries:

### `cosmic-ext-recorder-applet` (applet / client)

The panel applet. Renders the icon and popup UI using [libcosmic](https://github.com/pop-os/libcosmic). It does not manage any recording state itself — it communicates entirely with the daemon over D-Bus.

- Calls `Start`, `Pause`, `Resume`, `Stop` methods on the daemon
- Subscribes to `StateChanged`, `RecordingStopped`, and `RecordingError` D-Bus signals
- Reconnects automatically if the daemon restarts

### `cosmic-ext-recorder-applet-daemon` (daemon / server)

A background process that owns all recording state and spawns the actual recording processes. Registered as a D-Bus session service (`dev.sindrir.CosmicExtRecorderApplet`) so it is started on demand via D-Bus activation when the applet first connects.

- Spawns `parec` processes for mic and desktop audio capture
- Controls them via Unix signals: `SIGSTOP` to pause, `SIGCONT` to resume, `SIGINT` to stop
- Discovers the default desktop audio monitor via `pactl get-default-sink`
- Merges tracks with `ffmpeg` after stopping
- Cleans up child processes on exit (via `Drop` impl + `kill_on_drop`)
- Emits D-Bus signals to notify all connected applet instances of state changes

### D-Bus Interface

**Service:** `dev.sindrir.CosmicExtRecorderApplet`
**Interface:** `dev.sindrir.CosmicExtRecorderApplet1`
**Path:** `/dev/sindrir/CosmicExtRecorderApplet`

| Method / Signal | Description |
|---|---|
| `Start(base_name)` | Begin recording with the given filename base |
| `Pause()` | Pause recording (SIGSTOP) |
| `Resume()` | Resume recording (SIGCONT) |
| `Stop()` | Stop, merge, and finalise files |
| `CurrentState()` → `String` | Returns `"Idle"`, `"Recording"`, or `"Paused"` |
| `StateChanged(state)` signal | Emitted on every state transition |
| `RecordingStopped(merged, mic, desktop)` signal | Emitted once files are finalised |
| `RecordingError(message)` signal | Emitted on non-fatal errors |

## Dependencies

**Runtime:**
- `parec` — PulseAudio record client (part of `pulseaudio-utils` / `pipewire-pulse`)
- `pactl` — PulseAudio control (same package)
- `ffmpeg` — used to merge mic + desktop tracks

**Build:**
- Rust (2024 edition)
- [libcosmic](https://github.com/pop-os/libcosmic)

## Installation

A [justfile](./justfile) is included with common recipes:

```sh
just build-release   # build both binaries
just install         # install into the system (requires sudo)
just run             # build and run the applet directly
just check           # run clippy
```

### Nix / NixOS

A `flake.nix` is included. Enter the dev shell to get a working Wayland environment:

```sh
nix develop
cargo build --release
./target/release/cosmic-ext-recorder-applet
```

## Output Files

Recordings are saved to `~/Videos` by default (configurable via COSMIC Settings once a settings page is added).

Filenames always use a timestamp base with an optional label, following this pattern:

```
<timestamp>[_<label>]_<track>.wav
```

| Setting | Output files |
|---|---|
| Both sources, keep individual files off | `<timestamp>[_label].wav` (merged only) |
| Both sources, keep individual files on | `<timestamp>[_label]_mic.wav`, `<timestamp>[_label]_desktop.wav`, `<timestamp>[_label]_merged.wav` |
| Mic only | `<timestamp>[_label]_mic.wav` |
| Desktop only | `<timestamp>[_label]_desktop.wav` |

## License

[MPL-2.0](https://www.mozilla.org/en-US/MPL/2.0/)
