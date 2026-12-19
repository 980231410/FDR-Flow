#![cfg(all(target_os = "windows", target_arch = "x86_64"))]
mod abi;
mod diagnostics;
mod pcm;
mod usb;
mod wasapi;
