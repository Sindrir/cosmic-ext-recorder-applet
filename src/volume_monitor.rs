// SPDX-License-Identifier: MPL-2.0

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

/// Spawn a pw-record monitoring process for a given PipeWire source.
///
/// `source` — PipeWire node name; `None` uses the default microphone.
/// Returns the child process and a receiver that yields RMS level values (0.0–1.0)
/// at roughly 172 Hz (one value per 64-sample chunk at 11025 Hz).
/// `--latency=10ms` keeps PipeWire's internal buffer short so readings
/// reflect audio that just happened rather than audio from 100–200ms ago.
pub async fn spawn_monitor(
    source: Option<String>,
) -> Result<(Child, tokio::sync::mpsc::Receiver<f32>), std::io::Error> {
    let mut cmd = Command::new("pw-record");
    cmd.arg("--raw")
        .arg("--rate=11025")
        .arg("--channels=1")
        .arg("--format=s16")
        .arg("--latency=10ms");

    if let Some(ref src) = source {
        cmd.arg(format!("--target={src}"));
        cmd.arg("-P").arg(r#"{"stream.capture.sink":true}"#);
    }

    // pw-record writes to stdout when target is "-"
    cmd.arg("-");

    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");

    let (tx, rx) = tokio::sync::mpsc::channel::<f32>(8);

    tokio::spawn(async move {
        // 64 samples × 2 bytes (s16le) = 128 bytes per chunk → ~172 Hz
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

/// Await the next level value from a monitor receiver, discarding any stale
/// queued values so the caller always gets the most recent reading.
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
