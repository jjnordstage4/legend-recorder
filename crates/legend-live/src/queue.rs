//! Bounded media queue for the live output.
//!
//! Limits cover bytes, media duration, and item count. Congestion never drops
//! arbitrary reference frames: queued video is discarded as a whole and the
//! queue then waits for the next keyframe. Audio keeps flowing while video
//! waits for a keyframe, so a stream never starts or resumes silent; it only
//! drops its oldest packets if it alone exceeds the limits.

use std::collections::VecDeque;

use crate::tap::{EncodedKind, EncodedSample};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueLimits {
    pub max_bytes: usize,
    pub max_duration_us: i64,
    pub max_units: usize,
}

impl Default for QueueLimits {
    fn default() -> Self {
        Self {
            // Keep live latency short. A larger backlog makes viewers wait
            // seconds behind live and makes the stream jump after a stall.
            max_bytes: 2 * 1024 * 1024,
            max_duration_us: 1_200_000,
            max_units: 120,
        }
    }
}

pub struct MediaQueue {
    limits: QueueLimits,
    items: VecDeque<EncodedSample>,
    bytes: usize,
    awaiting_keyframe: bool,
    dropped_video: u64,
    dropped_audio: u64,
}

impl MediaQueue {
    pub fn new(limits: QueueLimits) -> Self {
        Self {
            limits,
            items: VecDeque::new(),
            bytes: 0,
            awaiting_keyframe: false,
            dropped_video: 0,
            dropped_audio: 0,
        }
    }

    pub fn limits(&self) -> QueueLimits {
        self.limits
    }

    /// Queue an encoded media sample. Config samples are not queued.
    pub fn push(&mut self, sample: EncodedSample) {
        match &sample.kind {
            EncodedKind::Video { keyframe, .. } => {
                if self.awaiting_keyframe {
                    if *keyframe {
                        self.awaiting_keyframe = false;
                    } else {
                        self.dropped_video += 1;
                        return;
                    }
                }
            }
            EncodedKind::Audio { .. } => {}
            _ => return,
        }

        self.bytes += sample.byte_len();
        self.items.push_back(sample);
        self.enforce_limits();
    }

    fn enforce_limits(&mut self) {
        if !self.over_limits() {
            return;
        }

        // Video congestion: discard queued video, then wait for a keyframe.
        let had_video = self
            .items
            .iter()
            .any(|item| matches!(item.kind, EncodedKind::Video { .. }));
        if had_video {
            let before = self.items.len();
            self.items
                .retain(|item| !matches!(item.kind, EncodedKind::Video { .. }));
            let removed = (before - self.items.len()) as u64;
            self.dropped_video += removed;
            self.awaiting_keyframe = true;
            self.recount();
        }

        // Audio alone still too large: drop the oldest audio until it fits.
        while self.over_limits() {
            let Some(first) = self.items.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(first.byte_len());
            if matches!(first.kind, EncodedKind::Video { .. }) {
                self.dropped_video += 1;
            } else {
                self.dropped_audio += 1;
            }
        }
    }

    fn over_limits(&self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        if self.items.len() > self.limits.max_units || self.bytes > self.limits.max_bytes {
            return true;
        }
        let newest = self.items.back().map(|item| item.pts_us).unwrap_or(0);
        let oldest = self.items.front().map(|item| item.pts_us).unwrap_or(0);
        newest.saturating_sub(oldest) > self.limits.max_duration_us
    }

    fn recount(&mut self) {
        self.bytes = self.items.iter().map(EncodedSample::byte_len).sum();
    }

    /// Restart video delivery at a random-access point: drop queued media and
    /// accept no video until the next keyframe. Audio is accepted immediately
    /// so a stream never starts or resumes with a silent gap; the RTMP session
    /// gives each track its own timestamp sequence from the same clock.
    pub fn require_keyframe(&mut self) {
        let removed_video = self
            .items
            .iter()
            .filter(|item| matches!(item.kind, EncodedKind::Video { .. }))
            .count() as u64;
        let removed_audio = self.items.len() as u64 - removed_video;
        self.dropped_video += removed_video;
        self.dropped_audio += removed_audio;
        self.items.clear();
        self.bytes = 0;
        self.awaiting_keyframe = true;
    }

    /// Drop all queued media (for example when the session stops).
    pub fn clear(&mut self) {
        let removed_video = self
            .items
            .iter()
            .filter(|item| matches!(item.kind, EncodedKind::Video { .. }))
            .count() as u64;
        let removed_audio = self.items.len() as u64 - removed_video;
        self.dropped_video += removed_video;
        self.dropped_audio += removed_audio;
        self.items.clear();
        self.bytes = 0;
    }

    pub fn pop(&mut self) -> Option<EncodedSample> {
        let item = self.items.pop_front()?;
        self.bytes = self.bytes.saturating_sub(item.byte_len());
        Some(item)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// Time span covered by queued media in microseconds. A large value means
    /// the network is behind real time and latency is growing.
    pub fn duration_us(&self) -> i64 {
        match (self.items.front(), self.items.back()) {
            (Some(oldest), Some(newest)) => newest.pts_us.saturating_sub(oldest.pts_us).max(0),
            _ => 0,
        }
    }

    pub fn awaiting_keyframe(&self) -> bool {
        self.awaiting_keyframe
    }

    pub fn dropped_video(&self) -> u64 {
        self.dropped_video
    }

    pub fn dropped_audio(&self) -> u64 {
        self.dropped_audio
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(pts_us: i64, keyframe: bool, size: usize) -> EncodedSample {
        EncodedSample {
            kind: EncodedKind::Video {
                data: vec![0u8; size],
                keyframe,
            },
            pts_us,
            dts_us: pts_us,
        }
    }

    fn audio(pts_us: i64, size: usize) -> EncodedSample {
        EncodedSample {
            kind: EncodedKind::Audio {
                data: vec![0u8; size],
            },
            pts_us,
            dts_us: pts_us,
        }
    }

    #[test]
    fn pops_in_arrival_order() {
        let mut queue = MediaQueue::new(QueueLimits::default());
        queue.push(video(0, true, 10));
        queue.push(audio(500, 5));
        queue.push(video(1000, false, 10));
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.duration_us(), 1000);
        assert!(matches!(
            queue.pop().unwrap().kind,
            EncodedKind::Video { keyframe: true, .. }
        ));
        assert!(matches!(
            queue.pop().unwrap().kind,
            EncodedKind::Audio { .. }
        ));
        assert!(queue.pop().is_some());
        assert!(queue.is_empty());
        assert_eq!(queue.bytes(), 0);
    }

    #[test]
    fn byte_limit_discards_video_and_waits_for_keyframe() {
        let limits = QueueLimits {
            max_bytes: 100,
            max_duration_us: 10_000_000,
            max_units: 100,
        };
        let mut queue = MediaQueue::new(limits);
        queue.push(video(0, true, 30));
        queue.push(audio(10, 10));
        queue.push(video(20, false, 30));
        // 30 + 10 + 30 = 70 fits. This frame pushes it to 110.
        queue.push(video(40, false, 40));
        assert!(queue.awaiting_keyframe());
        assert_eq!(queue.dropped_video(), 3);
        assert_eq!(queue.len(), 1);
        assert!(matches!(
            queue.pop().unwrap().kind,
            EncodedKind::Audio { .. }
        ));

        // Non-keyframes are rejected while waiting.
        queue.push(video(60, false, 10));
        assert_eq!(queue.dropped_video(), 4);
        // A keyframe resumes delivery.
        queue.push(video(80, true, 10));
        assert!(!queue.awaiting_keyframe());
        assert!(matches!(
            queue.pop().unwrap().kind,
            EncodedKind::Video { keyframe: true, .. }
        ));
    }

    #[test]
    fn audio_drops_oldest_when_it_alone_is_too_large() {
        let limits = QueueLimits {
            max_bytes: 50,
            max_duration_us: 10_000_000,
            max_units: 100,
        };
        let mut queue = MediaQueue::new(limits);
        queue.push(audio(0, 20));
        queue.push(audio(10, 20));
        queue.push(audio(20, 20));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.dropped_audio(), 1);
        assert_eq!(queue.pop().unwrap().pts_us, 10);
        assert_eq!(queue.pop().unwrap().pts_us, 20);
    }

    #[test]
    fn duration_limit_triggers_keyframe_wait() {
        let limits = QueueLimits {
            max_bytes: 10_000,
            max_duration_us: 1000,
            max_units: 100,
        };
        let mut queue = MediaQueue::new(limits);
        queue.push(video(0, true, 10));
        queue.push(video(1500, false, 10));
        assert!(queue.awaiting_keyframe());
        assert_eq!(queue.dropped_video(), 2);
        assert!(queue.is_empty());
    }

    #[test]
    fn require_keyframe_discards_queued_video_and_keeps_audio_flowing() {
        let mut queue = MediaQueue::new(QueueLimits::default());
        queue.push(video(0, true, 10));
        queue.push(audio(10, 10));
        queue.push(video(20, false, 10));
        queue.require_keyframe();
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.dropped_video(), 2);
        assert_eq!(queue.dropped_audio(), 1);
        assert!(queue.awaiting_keyframe());

        // Inter frames stay gated until a keyframe arrives, but audio keeps
        // flowing so a started or reconnected stream is never silent.
        queue.push(audio(30, 10));
        queue.push(video(40, false, 10));
        assert!(!queue.is_empty());
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.dropped_audio(), 1);
        assert_eq!(queue.dropped_video(), 3);
        assert_eq!(queue.pop().unwrap().pts_us, 30);

        queue.push(video(50, true, 10));
        queue.push(audio(60, 10));
        assert!(!queue.awaiting_keyframe());
        assert_eq!(queue.len(), 2);
    }
}
