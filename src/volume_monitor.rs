// SPDX-License-Identifier: MPL-2.0

use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

/// Spawn a parec monitoring process for a given PulseAudio source.
///
/// `source` — PulseAudio source name; `None` uses the default microphone.
/// Returns the child process and a receiver that yields RMS level values (0.0–1.0)
/// at roughly 10 Hz (one value per 1024-sample chunk at 11025 Hz).
pub async fn spawn_monitor(
    source: Option<String>,
) -> Result<(Child, tokio::sync::mpsc::Receiver<f32>), std::io::Error> {
    let mut cmd = Command::new("parec");
    cmd.arg("--raw")
        .arg("--rate=11025")
        .arg("--channels=1")
        .arg("--format=s16le");

    if let Some(ref src) = source {
        cmd.arg(format!("--device={src}"));
    }

    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");

    let (tx, rx) = tokio::sync::mpsc::channel::<f32>(4);

    tokio::spawn(async move {
        // 1024 samples × 2 bytes (s16le) = 2048 bytes per chunk
        let mut buf = vec![0u8; 2048];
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

/// Calculate RMS level from raw s16le PCM data, normalized to 0.0–1.0.
pub fn rms_s16le(chunk: &[u8]) -> f32 {
    if chunk.len() < 2 {
        return 0.0;
    }
    let n = chunk.len() / 2;
    let sum_sq: f64 = chunk
        .chunks_exact(2)
        .map(|b| {
            let s = i16::from_le_bytes([b[0], b[1]]) as f64;
            s * s
        })
        .sum();
    ((sum_sq / n as f64).sqrt() / 32767.0).min(1.0) as f32
}
