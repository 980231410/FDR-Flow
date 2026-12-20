#![cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod abi;
pub use abi::NativePort;
pub use pcm::bridge::Mapping;
pub use pcm::controller::{Controller, EngineIo, PortHealth, PortInfo, Transfer};
mod diagnostics;
mod pcm;
mod usb;
mod wasapi;
pub use diagnostics::AllocationWatch;
pub use pcm::local::{pcm_pair, PcmReader, PcmWriter};
pub use usb::io::Priority;
pub use wasapi::output::{Playback, PlaybackInfo};
