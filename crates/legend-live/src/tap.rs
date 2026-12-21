//! Capture-side tap that hands encoded samples to the live session.
//!
//! The native encoder calls [`StreamTap::submit`] on its own thread. Submission
//! never blocks: when the bounded channel is full the sample is dropped and
//! counted, so the encoder never waits for the network.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EncodedKind {
    VideoConfig { sps: Vec<u8>, pps: Vec<u8> },
    Video { data: Vec<u8>, keyframe: bool },
    AudioConfig { config: Vec<u8> },
    Audio { data: Vec<u8> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedSample {
    pub kind: EncodedKind,
    /// Presentation timestamp in microseconds on the capture clock.
    pub pts_us: i64,
    /// Decode timestamp in microseconds on the capture clock.
    pub dts_us: i64,
}

impl EncodedSample {
    pub fn byte_len(&self) -> usize {
        match &self.kind {
            EncodedKind::VideoConfig { sps, pps } => sps.len() + pps.len() + 8,
            EncodedKind::Video { data, .. } => data.len() + 5,
            EncodedKind::AudioConfig { config } => config.len() + 2,
            EncodedKind::Audio { data } => data.len() + 2,
        }
    }

    pub fn is_media(&self) -> bool {
        matches!(
            self.kind,
            EncodedKind::Video { .. } | EncodedKind::Audio { .. }
        )
    }
}

/// Native callback kinds. Keep in sync with `LegendMac.h`.
pub const NATIVE_KIND_VIDEO_CONFIG: u32 = 0;
pub const NATIVE_KIND_VIDEO: u32 = 1;
pub const NATIVE_KIND_AUDIO_CONFIG: u32 = 2;
pub const NATIVE_KIND_AUDIO: u32 = 3;

/// Decode the payload the native encoder sends. Video config carries
/// `[u16 sps_len][sps][u16 pps_len][pps]` in network byte order.
pub fn decode_native_sample(
    kind: u32,
    data: &[u8],
    pts_us: i64,
    dts_us: i64,
    keyframe: bool,
) -> Option<EncodedSample> {
    match kind {
        NATIVE_KIND_VIDEO_CONFIG => {
            if data.len() < 4 {
                return None;
            }
            let sps_len = u16::from_be_bytes([data[0], data[1]]) as usize;
            let sps_end = 2 + sps_len;
            if sps_end + 2 > data.len() {
                return None;
            }
            let sps = data[2..sps_end].to_vec();
            let pps_len = u16::from_be_bytes([data[sps_end], data[sps_end + 1]]) as usize;
            let pps_start = sps_end + 2;
            if pps_start + pps_len > data.len() || sps.is_empty() || pps_len == 0 {
                return None;
            }
            let pps = data[pps_start..pps_start + pps_len].to_vec();
            Some(EncodedSample {
                kind: EncodedKind::VideoConfig { sps, pps },
                pts_us: 0,
                dts_us: 0,
            })
        }
        NATIVE_KIND_VIDEO => {
            if data.is_empty() {
                return None;
            }
            let _ = keyframe;
            // VideoToolbox does not reliably attach the NotSync marker, so the
            // keyframe flag is derived from the NAL units themselves. Only an
            // IDR slice is a valid restart point for a decoder.
            Some(EncodedSample {
                kind: EncodedKind::Video {
                    data: data.to_vec(),
                    keyframe: avcc_contains_idr(data),
                },
                pts_us,
                dts_us: if dts_us < 0 { pts_us } else { dts_us },
            })
        }
        NATIVE_KIND_AUDIO_CONFIG => {
            if data.is_empty() {
                return None;
            }
            Some(EncodedSample {
                kind: EncodedKind::AudioConfig {
                    config: data.to_vec(),
                },
                pts_us: 0,
                dts_us: 0,
            })
        }
        NATIVE_KIND_AUDIO => {
            if data.is_empty() {
                return None;
            }
            Some(EncodedSample {
                kind: EncodedKind::Audio {
                    data: data.to_vec(),
                },
                pts_us,
                dts_us: if dts_us < 0 { pts_us } else { dts_us },
            })
        }
        _ => None,
    }
}

/// Whether an AVCC payload (4-byte big-endian length prefixes) contains an
/// H.264 IDR slice (NAL unit type 5). A malformed payload returns false.
pub fn avcc_contains_idr(data: &[u8]) -> bool {
    let mut offset = 0usize;
    while offset + 4 <= data.len() {
        let length = u32::from_be_bytes([
            data[offset],
            data[offset + 1],
            data[offset + 2],
            data[offset + 3],
        ]) as usize;
        offset += 4;
        if length == 0 || offset + length > data.len() {
            return false;
        }
        let header = data[offset];
        if header & 0x80 != 0 {
            return false;
        }
        if header & 0x1F == 5 {
            return true;
        }
        offset += length;
    }
    false
}

/// Non-blocking, bounded hand-off from the encoder to the live session.
pub struct StreamTap {
    sender: SyncSender<EncodedSample>,
    submitted: AtomicU64,
    dropped: AtomicU64,
    rejected: AtomicU64,
}

impl StreamTap {
    /// Create a tap and the matching receiver. `capacity` bounds how many
    /// encoded samples can wait for the session; extra samples are dropped by
    /// the tap and never block the encoder.
    pub fn channel(capacity: usize) -> (Arc<StreamTap>, Receiver<EncodedSample>) {
        let capacity = capacity.max(1);
        let (sender, receiver) = sync_channel(capacity);
        (
            Arc::new(StreamTap {
                sender,
                submitted: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                rejected: AtomicU64::new(0),
            }),
            receiver,
        )
    }

    pub fn submit(&self, sample: EncodedSample) {
        self.submitted.fetch_add(1, Ordering::Relaxed);
        match self.sender.try_send(sample) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {
                self.rejected.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Samples accepted by the tap but dropped because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Samples that arrived after the live session had already stopped.
    pub fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }

    pub fn submitted(&self) -> u64 {
        self.submitted.load(Ordering::Relaxed)
    }

    /// Callback used by the macOS shim. `context` is an `Arc<StreamTap>` raw
    /// pointer that the caller keeps alive for the whole callback lifetime.
    ///
    /// # Safety
    /// `context` must be a valid pointer from `Arc::into_raw` over `StreamTap`,
    /// and `data` must point to `size` readable bytes.
    pub unsafe extern "C" fn emit(
        context: *mut std::ffi::c_void,
        kind: u32,
        data: *const u8,
        size: u32,
        pts_us: i64,
        dts_us: i64,
        keyframe: i32,
    ) {
        if context.is_null() {
            return;
        }
        if data.is_null() || size == 0 {
            return;
        }
        let tap = std::mem::ManuallyDrop::new(Arc::from_raw(context as *const StreamTap));
        let bytes = std::slice::from_raw_parts(data, size as usize);
        if let Some(sample) = decode_native_sample(kind, bytes, pts_us, dts_us, keyframe != 0) {
            tap.submit(sample);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_native_payloads() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&3u16.to_be_bytes());
        payload.extend_from_slice(&[0x67, 0x42, 0xC0]);
        payload.extend_from_slice(&2u16.to_be_bytes());
        payload.extend_from_slice(&[0x68, 0xCE]);
        let config = decode_native_sample(0, &payload, 0, 0, false).unwrap();
        assert_eq!(
            config.kind,
            EncodedKind::VideoConfig {
                sps: vec![0x67, 0x42, 0xC0],
                pps: vec![0x68, 0xCE]
            }
        );
        assert!(decode_native_sample(0, &payload[..4], 0, 0, false).is_none());

        let frame = decode_native_sample(1, &[0, 0, 0, 1, 0x65], 100, -1, false).unwrap();
        assert_eq!(
            frame,
            EncodedSample {
                kind: EncodedKind::Video {
                    data: vec![0, 0, 0, 1, 0x65],
                    keyframe: true
                },
                pts_us: 100,
                dts_us: 100
            }
        );
        // A native "keyframe" flag is not trusted for non-IDR slices.
        let inter = decode_native_sample(1, &[0, 0, 0, 1, 0x41], 133, 133, true).unwrap();
        assert!(matches!(
            inter.kind,
            EncodedKind::Video {
                keyframe: false,
                ..
            }
        ));
        assert!(decode_native_sample(9, &[1], 0, 0, false).is_none());
    }

    #[test]
    fn detects_idr_slices_only() {
        // SEI (type 6) followed by an IDR slice (type 5).
        assert!(avcc_contains_idr(&[
            0, 0, 0, 2, 0x06, 0x01, 0, 0, 0, 2, 0x65, 0x88
        ]));
        // Non-IDR slice (type 1) and an empty/malformed payload.
        assert!(!avcc_contains_idr(&[0, 0, 0, 2, 0x41, 0x9A]));
        assert!(!avcc_contains_idr(&[0, 0, 0, 9, 0x65]));
        assert!(!avcc_contains_idr(&[]));
    }

    #[test]
    fn drops_instead_of_blocking_when_full() {
        let (tap, receiver) = StreamTap::channel(2);
        for index in 0..5 {
            tap.submit(EncodedSample {
                kind: EncodedKind::Video {
                    data: vec![index as u8],
                    keyframe: false,
                },
                pts_us: index,
                dts_us: index,
            });
        }
        assert_eq!(tap.submitted(), 5);
        assert_eq!(tap.dropped(), 3);
        assert_eq!(receiver.try_iter().count(), 2);
    }
}
