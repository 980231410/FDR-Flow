//! Fixed-width stereo engine. Devices and UI never own the audio clock.
pub mod graph;
pub mod render;
pub mod telemetry;
pub use flow_voice::{Block, EffectTimes, Fx, SAMPLES};
pub use graph::{Graph, Row};
pub use render::Matrix;
pub use telemetry::*;
pub mod clock;
pub mod runtime;
pub use runtime::{Clock, InputPort, Patch, Swap};
pub mod lane;
pub use lane::{Microphone, WorkerInfo, WorkerStats};
pub mod managed;
