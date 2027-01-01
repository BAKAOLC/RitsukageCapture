use gst::prelude::*;
use ritsukage_audio_core::{AudioCapabilities, AudioError, AudioSource};
use ritsukage_locale::tr;

pub(super) fn unavailable(error: impl ToString) -> AudioError {
    AudioError::DeviceUnavailable(error.to_string())
}

// PipeWire's Pulse server exports the same monitor sources as PulseAudio.
// Device names are properties, not pipeline syntax, and may contain spaces.
fn devices() -> Result<Vec<(AudioSource, String, String)>, AudioError> {
    gst::init().map_err(unavailable)?;
    if gst::ElementFactory::find("pulsesrc").is_none() {
        return Err(unavailable(tr!(gstreamer_pulseaudio_plugin_missing)));
    }
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Audio/Source"), None);
    monitor.add_filter(Some("Audio/Sink"), None);
    monitor.set_show_all_devices(true);
    monitor.start().map_err(unavailable)?;
    let devices = monitor.devices();
    monitor.stop();
    let mut output = Vec::new();
    for device in devices.iter() {
        let Ok(element) = device.create_element(None) else {
            continue;
        };
        let Some(factory) = element.factory() else {
            continue;
        };
        let sink = match factory.name().as_str() {
            "pulsesink" => true,
            "pulsesrc" => false,
            _ => continue,
        };
        let Some(mut id) = element.property::<Option<String>>("device") else {
            continue;
        };
        if sink {
            id.push_str(".monitor");
        }
        if output.iter().any(|(_, key, _)| key == &id) {
            continue;
        }
        let kind = if id.ends_with(".monitor") {
            AudioSource::System
        } else {
            AudioSource::Microphone
        };
        output.push((kind, id, device.display_name().to_string()));
    }
    Ok(output)
}

pub fn audio_capabilities() -> AudioCapabilities {
    let devices = devices().unwrap_or_default();
    let system = devices
        .iter()
        .any(|(kind, _, _)| *kind == AudioSource::System);
    let microphone = devices
        .iter()
        .any(|(kind, _, _)| *kind == AudioSource::Microphone);
    AudioCapabilities {
        system,
        microphone,
        multiple_tracks: system && microphone,
    }
}

pub fn audio_devices(source: AudioSource) -> Result<Vec<(String, String)>, AudioError> {
    Ok(devices()?
        .into_iter()
        .filter_map(|(kind, id, label)| (kind == source).then_some((id, label)))
        .collect())
}
