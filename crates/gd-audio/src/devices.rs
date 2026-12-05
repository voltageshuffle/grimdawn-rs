//! The audio devices the options window's Audio tab lists: `soundDevice` (output) and `captureDevice` (input).
//! Index 0 is the system default — not an entry; index i >= 1 is entry i - 1 of the list, sorted by name. An
//! out-of-range index, or one whose device disappeared, falls back to the default.
//!
//! PORT: the port owns the bus's output stream (`output`) and opens it on the selected device. The host is
//! PipeWire on Linux (ALSA's default device without it: no list) and WASAPI on Windows. There is no capture
//! backend: the input list stays empty and `captureDevice` only shows the default.
use crate::prelude::*;
use anvil_sound::output;

pub struct AudioDeviceEntry {
    pub id: String,
    pub name: String,
}

/// The output / input device lists for the options Audio tab (index 0 = system default, i >= 1 = vec[i - 1]).
#[derive(Resource, Default)]
pub struct AudioDevices {
    pub output: Vec<AudioDeviceEntry>,
    pub input: Vec<AudioDeviceEntry>,
}

impl AudioDevices {
    pub fn refresh(&mut self) {
        self.output = output::devices()
            .into_iter()
            .filter(|d| !d.name.is_empty())
            .map(|d| AudioDeviceEntry {
                id: d.id,
                name: d.name,
            })
            .collect();
    }
}

pub(super) fn init_devices(devices: &mut AudioDevices) {
    devices.refresh();
}

/// The output device id a `soundDevice` index selects: None = the system default (index 0, or out of range).
pub fn selected_output(devices: &AudioDevices, index: i32) -> Option<String> {
    let entry = devices.output.get(index.checked_sub(1)? as usize)?;
    Some(entry.id.clone())
}
