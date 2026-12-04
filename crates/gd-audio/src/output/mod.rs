//! The audio output device: one stereo stream of interleaved `f32` at [`OUT_HZ`], pulled from a callback.
//!
//! The format is fixed; the sound server or driver resamples and remixes to the hardware. System libraries are
//! opened at runtime (`gd_platform::dylib`), so nothing is linked and a machine without a sound stack simply gets
//! no [`Output`].
//!
//! - Linux: PipeWire (`pipewire`: a thread loop and a stream whose `process` event calls the callback on the
//!   server's realtime thread; devices are the `Audio/Sink` nodes of the registry), else ALSA (`alsa`: the
//!   `default` PCM written from a thread; no device list).
//! - Windows: WASAPI shared mode (`wasapi`: an event-driven render thread; devices are the active render
//!   endpoints).
//!
//! The callback runs on the backend's audio thread. It must write every sample of the slice it is given (the
//! contents on entry are unspecified) and should not block.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
#[cfg(target_os = "linux")]
use core::ffi::{CStr, c_void};
#[cfg(target_os = "linux")]
use gd_platform::dylib::Library;

#[cfg(target_os = "linux")]
mod alsa;
#[cfg(target_os = "linux")]
mod pipewire;
#[cfg(windows)]
mod wasapi;

/// The exported function `name` of `lib` as the function pointer type `F`.
///
/// # Safety
/// `F` must be an `extern "C"` function pointer type matching the symbol's real signature.
#[cfg(target_os = "linux")]
unsafe fn function<F: Copy>(lib: &Library, name: &CStr) -> Option<F> {
    const { assert!(size_of::<F>() == size_of::<*mut c_void>()) };
    let p = lib.symbol(name)?.as_ptr();
    // SAFETY: a function pointer is pointer-sized (asserted above) and the caller vouches for the signature.
    Some(unsafe { core::mem::transmute_copy::<*mut c_void, F>(&p) })
}

/// The sample rate every [`Output`] runs at.
pub const OUT_HZ: u32 = 48_000;

/// The callback that produces audio: it receives whole stereo frames (`len` is even, L then R).
pub type Fill = Box<dyn FnMut(&mut [f32]) + Send>;

pub struct OutputDevice {
    /// What [`open`] takes: the PipeWire `node.name`, or the WASAPI endpoint id.
    pub id: String,
    /// The label to show: the PipeWire `node.description`, or the endpoint's friendly name.
    pub name: String,
}

/// A running output stream. Dropping it stops the stream and joins its thread; the callback is never called
/// again afterwards.
pub struct Output {
    _stream: Box<dyn Send>,
}

/// The output devices, sorted by name. Empty when the platform backend cannot list them (ALSA lists only its
/// default device, which is always [`open`]ed with `None`) or no sound system is reachable.
pub fn devices() -> Vec<OutputDevice> {
    #[cfg(target_os = "linux")]
    let mut list = pipewire::devices();
    #[cfg(windows)]
    let mut list = wasapi::devices();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

/// Opens the stream on the device `id` of [`devices`], or on the system default for `None`, and starts calling
/// `fill`. An id that no longer exists plays on the default device (WASAPI) or is left to the session manager's
/// routing (PipeWire). `None` when no backend could be opened.
pub fn open(device: Option<&str>, fill: Fill) -> Option<Output> {
    #[cfg(target_os = "linux")]
    let stream: Box<dyn Send> = match pipewire::open(device, fill) {
        Ok(s) => Box::new(s),
        Err(fill) => Box::new(alsa::open(fill)?),
    };
    #[cfg(windows)]
    let stream: Box<dyn Send> = Box::new(wasapi::open(device, fill)?);
    Some(Output { _stream: stream })
}
