//! Message and profile types shared by the control plane and the audio graph.
//! This crate performs no device, file or registry I/O.
mod protocol;
mod state;
pub use protocol::*;
pub use state::*;
