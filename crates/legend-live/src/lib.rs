//! Legend Live: live broadcasting core.
//!
//! This crate owns the protocol-independent pieces of live publishing:
//! stream destination validation, FLV payload builders, an RTMP/RTMPS client,
//! a bounded media queue, and the reconnect session. Capture and encoding stay
//! in the platform crates; the native encoder hands encoded samples to a
//! [`StreamTap`], and [`LiveSession`] publishes them.
//!
//! The live stream publishes H.264 video and, when audio is enabled, a mixed
//! AAC-LC 48 kHz stereo program track over RTMP and RTMPS. It does not operate
//! any hosted service, require an account, or change local recording.

pub mod amf0;
pub mod chunk;
pub mod destination;
pub mod flv;
pub mod load;
pub mod queue;
pub mod rtmp;
pub mod session;
pub mod tap;

#[cfg(test)]
mod test_server;

pub use destination::{DestinationError, StreamDestination};
pub use queue::{MediaQueue, QueueLimits};
pub use rtmp::{probe_destination, RtmpError, RtmpPublisher, RtmpTimeouts};
pub use session::{
    AdaptiveBitrateConfig, LiveConfig, LiveEncoderControl, LiveSession, LiveState, LiveStatus,
    LoadBalanceConfig, ReconnectPolicy,
};
pub use tap::{EncodedKind, EncodedSample, StreamTap};
