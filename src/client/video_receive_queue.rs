use base::message_proto::VideoFrame;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const INTERACTIVE_FRAMES: usize = 5;
const INTERACTIVE_AGE: Duration = Duration::from_millis(120);
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Default)]
pub(super) struct VideoReceiveQueue {
    frames: VecDeque<(Instant, VideoFrame)>,
    wake_pending: bool,
    has_keyframe: bool,
    last_request: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum OnEnqueue {
    Wait,
    Wake,
    RequestKeyframe,
}

pub(super) enum NextFrame {
    Wait,
    Frame(VideoFrame, bool),
    RequestKeyframe,
}

impl VideoReceiveQueue {
    pub(super) fn len(&self) -> usize {
        self.frames.len()
    }

    pub(super) fn discard(&mut self) {
        self.frames.clear();
        self.has_keyframe = false;
        // A wake may already be on its way to the decoder.
    }

    fn expired(&self, now: Instant) -> bool {
        self.frames
            .front()
            .is_some_and(|(arrival, _)| now.saturating_duration_since(*arrival) >= INTERACTIVE_AGE)
    }

    fn request_keyframe(&mut self, now: Instant) -> bool {
        if self
            .last_request
            .is_some_and(|last| now.saturating_duration_since(last) < KEYFRAME_REQUEST_INTERVAL)
        {
            return false;
        }
        self.last_request = Some(now);
        true
    }

    pub(super) fn enqueue(
        &mut self,
        frame: VideoFrame,
        is_keyframe: bool,
        recording: bool,
        now: Instant,
    ) -> OnEnqueue {
        let full = if recording {
            self.len() >= super::VIDEO_QUEUE_SIZE
        } else {
            self.len() >= INTERACTIVE_FRAMES || self.expired(now)
        };
        if full || (is_keyframe && !recording) {
            self.discard();
        }
        if is_keyframe {
            self.has_keyframe = true;
            self.last_request = None;
        }
        if !self.has_keyframe {
            return if self.request_keyframe(now) {
                OnEnqueue::RequestKeyframe
            } else {
                OnEnqueue::Wait
            };
        }
        self.frames.push_back((now, frame));
        if self.wake_pending {
            OnEnqueue::Wait
        } else {
            self.wake_pending = true;
            OnEnqueue::Wake
        }
    }

    pub(super) fn next(&mut self, recording: bool, now: Instant) -> NextFrame {
        if !recording && self.expired(now) {
            self.discard();
            self.wake_pending = false;
            return if self.request_keyframe(now) {
                NextFrame::RequestKeyframe
            } else {
                NextFrame::Wait
            };
        }
        let entry = self.frames.pop_front();
        self.wake_pending = !self.frames.is_empty();
        match entry {
            Some((_, frame)) => NextFrame::Frame(frame, self.wake_pending),
            None => NextFrame::Wait,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(display: i32) -> VideoFrame {
        VideoFrame {
            display,
            ..Default::default()
        }
    }

    #[test]
    fn newer_keyframe_replaces_queued_frames_without_extra_wakes() {
        let mut queue = VideoReceiveQueue::default();
        let now = Instant::now();
        assert_eq!(queue.enqueue(frame(1), true, false, now), OnEnqueue::Wake);
        assert_eq!(queue.enqueue(frame(2), false, false, now), OnEnqueue::Wait);
        assert_eq!(queue.enqueue(frame(3), true, false, now), OnEnqueue::Wait);
        assert!(
            matches!(queue.next(false, now), NextFrame::Frame(frame, false) if frame.display == 3)
        );
    }

    #[test]
    fn expired_frames_wait_for_a_new_keyframe() {
        let mut queue = VideoReceiveQueue::default();
        let start = Instant::now();
        assert_eq!(queue.enqueue(frame(1), true, false, start), OnEnqueue::Wake);
        let later = start + INTERACTIVE_AGE;
        assert!(matches!(
            queue.next(false, later),
            NextFrame::RequestKeyframe
        ));
        assert_eq!(
            queue.enqueue(frame(2), false, false, later),
            OnEnqueue::Wait
        );
        assert_eq!(queue.enqueue(frame(3), true, false, later), OnEnqueue::Wake);
        assert!(
            matches!(queue.next(false, later), NextFrame::Frame(frame, false) if frame.display == 3)
        );
    }
}
