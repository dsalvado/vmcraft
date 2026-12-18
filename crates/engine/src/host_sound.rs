//! This computer's sound devices (UI.9), for a VM to play to and record from one of
//! them rather than the system's default: listed by `pactl` (PulseAudio's, or
//! PipeWire's PulseAudio service), run as a separate program, so vmcraft links no
//! audio library. Its output is treated as hostile: sizes are capped and names that
//! QEMU couldn't take as they are are left out.

use std::process::Command;

use serde_json::{Value, json};

/// The most devices of each kind listed.
const MAX_DEVICES: usize = 64;
/// The most of `pactl`'s output read.
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// One device: the sound server's name for it and its description.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub name: String,
    pub description: String,
}

/// This computer's outputs and inputs (monitors of outputs left out), or why they
/// can't be listed.
pub fn list() -> Result<(Vec<Device>, Vec<Device>), String> {
    Ok((run("sinks")?, run("sources")?))
}

fn run(kind: &str) -> Result<Vec<Device>, String> {
    let output = Command::new("pactl")
        .args(["--format=json", "list", kind])
        .env("LC_ALL", "C")
        .output()
        .map_err(|e| format!("pactl couldn't be run ({e}): the sound devices can't be listed."))?;
    if !output.status.success() {
        return Err(
            "pactl couldn't reach the sound server: the sound devices can't be listed.".into(),
        );
    }
    if output.stdout.len() > MAX_OUTPUT {
        return Err("pactl said too much.".into());
    }
    Ok(parse(&output.stdout))
}

/// The devices in `pactl --format=json list sinks|sources` output: those whose name
/// QEMU can take, without monitors (a source that records an output).
pub fn parse(json: &[u8]) -> Vec<Device> {
    let Ok(Value::Array(entries)) = serde_json::from_slice::<Value>(json) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter(|entry| entry.get("monitor_of_sink").is_none_or(Value::is_null))
        .filter_map(|entry| {
            let name = entry.get("name")?.as_str()?;
            if !spec::is_sound_device(name) || name.ends_with(".monitor") {
                return None;
            }
            let description = entry
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or(name)
                .chars()
                .filter(|c| !c.is_control())
                .take(128)
                .collect();
            Some(Device {
                name: name.to_owned(),
                description,
            })
        })
        .take(MAX_DEVICES)
        .collect()
}

/// The devices as commands return them.
pub fn to_json(devices: &[Device]) -> Value {
    devices
        .iter()
        .map(|d| json!({"name": d.name, "description": d.description}))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitors_and_odd_names_are_left_out() {
        let listed = br#"[
            {"index": 57, "name": "alsa_output.pci-0000_00_1f.3.analog-stereo",
             "description": "Built-in Audio Analog Stereo"},
            {"index": 58, "name": "alsa_output.pci.monitor", "description": "Monitor",
             "monitor_of_sink": "alsa_output.pci"},
            {"index": 59, "name": "bad,name=1", "description": "Bad"},
            {"index": 60, "name": "bluez_sink.00_11", "description": "Head\u0007phones"}
        ]"#;
        assert_eq!(
            parse(listed),
            [
                Device {
                    name: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(),
                    description: "Built-in Audio Analog Stereo".into(),
                },
                Device {
                    name: "bluez_sink.00_11".into(),
                    description: "Headphones".into(),
                },
            ]
        );
        assert!(parse(b"not json").is_empty());
    }
}
