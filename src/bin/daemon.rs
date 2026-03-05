// SPDX-License-Identifier: MPL-2.0

use cosmic_ext_recorder_applet::dbus::{RecorderInterface, DBUS_NAME, DBUS_PATH};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _conn = zbus::connection::Builder::session()?
        .name(DBUS_NAME)?
        .serve_at(DBUS_PATH, RecorderInterface::new())?
        .build()
        .await?;

    // Run forever — the panel kills us when no longer needed, or D-Bus
    // activation restarts us on the next method call.
    std::future::pending::<()>().await;
    Ok(())
}
