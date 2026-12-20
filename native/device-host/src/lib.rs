//! The engine and device host share the same endpoint identity and pipe implementation.
//! The application does not link the host's USB/IP management or default-device state machine.
pub mod audio;
pub mod pipe;
pub fn now() -> u64 {
    unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() }
}
