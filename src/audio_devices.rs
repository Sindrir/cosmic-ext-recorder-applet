// SPDX-License-Identifier: MPL-2.0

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
