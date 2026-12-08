use base::message_proto::{video_frame, VideoFrame};
use std::{collections::HashSet, time::Duration};

const MAX_VIDEO_QUEUE_AGE: Duration = Duration::from_millis(100);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Delivery {
    Send,
    Discard,
    Refresh,
}

#[derive(Default)]
pub(super) struct VideoDeadline {
    awaiting_key_frame: HashSet<i32>,
    restarted_displays: Option<HashSet<i32>>,
}

impl VideoDeadline {
    pub(super) fn restart_reliable_video(&mut self) {
        self.awaiting_key_frame.clear();
        self.restarted_displays = Some(HashSet::new());
    }

    pub(super) fn deliver(&mut self, frame: &VideoFrame, age: Duration) -> Delivery {
        use video_frame::Union::*;
        let encoded = match &frame.union {
            Some(Vp8s(frames) | Vp9s(frames) | Av1s(frames) | H264s(frames) | H265s(frames)) => {
                frames
            }
            _ => return Delivery::Send,
        };
        let display = frame.display;
        let stale = age > MAX_VIDEO_QUEUE_AGE;
        let starts_at_key_frame = encoded.frames.first().is_some_and(|frame| frame.key);
        if let Some(displays) = self.restarted_displays.as_mut() {
            if !displays.contains(&display) {
                if stale || !starts_at_key_frame {
                    return if self.awaiting_key_frame.insert(display) || starts_at_key_frame {
                        Delivery::Refresh
                    } else {
                        Delivery::Discard
                    };
                }
                displays.insert(display);
                self.awaiting_key_frame.remove(&display);
            }
        }
        let recovering = self.awaiting_key_frame.contains(&display);
        if !stale && !recovering {
            return Delivery::Send;
        }

        // The receiver decodes the entire batch in order, so it must start at the key frame.
        if stale {
            self.awaiting_key_frame.insert(display);
            if !recovering || starts_at_key_frame {
                return Delivery::Refresh;
            }
        } else if starts_at_key_frame {
            self.awaiting_key_frame.remove(&display);
            return Delivery::Send;
        }
        Delivery::Discard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames};

    fn frame(display: i32, keys: &[bool]) -> VideoFrame {
        let mut frame = VideoFrame::new();
        frame.display = display;
        frame.set_h265s(EncodedVideoFrames {
            frames: keys
                .iter()
                .map(|&key| EncodedVideoFrame {
                    key,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        frame
    }

    #[test]
    fn expired_video_resumes_only_from_a_fresh_key_frame() {
        let mut deadline = VideoDeadline::default();
        let fresh = Duration::from_millis(10);
        let expired = Duration::from_millis(101);
        let delta = frame(0, &[false]);
        let key = frame(0, &[true]);

        assert_eq!(deadline.deliver(&delta, fresh), Delivery::Send);
        assert_eq!(deadline.deliver(&delta, expired), Delivery::Refresh);
        assert_eq!(deadline.deliver(&delta, expired), Delivery::Discard);
        assert_eq!(deadline.deliver(&key, expired), Delivery::Refresh);
        assert_eq!(deadline.deliver(&delta, fresh), Delivery::Discard);
        assert_eq!(deadline.deliver(&key, fresh), Delivery::Send);
        assert_eq!(deadline.deliver(&delta, fresh), Delivery::Send);
    }

    #[test]
    fn recovery_keeps_displays_independent_and_rejects_leading_delta_frames() {
        let mut deadline = VideoDeadline::default();
        let fresh = Duration::from_millis(10);
        let expired = Duration::from_millis(101);

        assert_eq!(
            deadline.deliver(&frame(0, &[false]), expired),
            Delivery::Refresh
        );
        assert_eq!(deadline.deliver(&frame(1, &[false]), fresh), Delivery::Send);
        assert_eq!(
            deadline.deliver(&frame(0, &[false, true]), fresh),
            Delivery::Discard
        );
        assert_eq!(
            deadline.deliver(&frame(0, &[true, false]), fresh),
            Delivery::Send
        );
    }

    #[test]
    fn switching_back_to_reliable_video_waits_for_each_displays_keyframe() {
        let mut deadline = VideoDeadline::default();
        deadline.restart_reliable_video();
        let fresh = Duration::from_millis(5);
        assert_eq!(
            deadline.deliver(&frame(0, &[false]), fresh),
            Delivery::Refresh
        );
        assert_eq!(
            deadline.deliver(&frame(0, &[false, true]), fresh),
            Delivery::Discard
        );
        assert_eq!(deadline.deliver(&frame(0, &[true]), fresh), Delivery::Send);
        assert_eq!(deadline.deliver(&frame(0, &[false]), fresh), Delivery::Send);
        assert_eq!(
            deadline.deliver(&frame(1, &[false]), fresh),
            Delivery::Refresh
        );
    }
}
