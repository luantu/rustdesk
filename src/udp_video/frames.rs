use base::message_proto::{video_frame, EncodedVideoFrames, VideoFrame};
use hbb_common::{
    bail,
    bytes::{BufMut, Bytes, BytesMut},
    protobuf::Message as _,
    ResultType,
};
use std::{
    collections::{BTreeMap, HashMap},
    mem::{discriminant, Discriminant},
    time::{Duration, Instant},
};

const PACKET_BYTES: usize = 1120;
const HEADER_BYTES: usize = 16;
const FRAGMENT_BYTES: usize = PACKET_BYTES - HEADER_BYTES;
const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const MAX_BUFFER_BYTES: usize = 16 * 1024 * 1024;
const MAX_DISPLAYS: usize = 16;
const MAX_PENDING_FRAMES: usize = 8;
const FRAME_AGE: Duration = Duration::from_millis(180);
const REORDER_DELAY: Duration = Duration::from_millis(65);
const KEY_REQUEST_INTERVAL: Duration = Duration::from_millis(350);

fn encoded(frame: &VideoFrame) -> Option<&EncodedVideoFrames> {
    use video_frame::Union::*;
    match frame.union.as_ref() {
        Some(H264s(frames) | H265s(frames) | Vp8s(frames) | Vp9s(frames) | Av1s(frames))
            if !frames.frames.is_empty() =>
        {
            Some(frames)
        }
        _ => None,
    }
}

pub(super) fn starts_with_keyframe(frame: &VideoFrame) -> bool {
    encoded(frame)
        .and_then(|frames| frames.frames.first())
        .is_some_and(|frame| frame.key)
}

pub(super) fn packetize(frame: &VideoFrame, sequence: u64) -> ResultType<Vec<Bytes>> {
    let display = u16::try_from(frame.display)?;
    let size = frame.compute_size() as usize;
    if sequence == 0 || size == 0 || size > MAX_FRAME_BYTES || encoded(frame).is_none() {
        bail!("unsupported UDP video frame");
    }
    let encoded = frame.write_to_bytes()?;
    let mut packets = Vec::with_capacity(size.div_ceil(FRAGMENT_BYTES));
    for (index, payload) in encoded.chunks(FRAGMENT_BYTES).enumerate() {
        let mut packet = BytesMut::with_capacity(HEADER_BYTES + payload.len());
        // A fixed fragment size makes the fragment count and final length unambiguous.
        packet.put_u64(sequence);
        packet.put_u32(size as u32);
        packet.put_u16(u16::try_from(index)?);
        packet.put_u16(display);
        packet.extend_from_slice(payload);
        packets.push(packet.freeze());
    }
    Ok(packets)
}

struct Fragment<'a> {
    display: u32,
    sequence: u64,
    size: usize,
    index: usize,
    payload: &'a [u8],
}

impl<'a> Fragment<'a> {
    fn parse(packet: &'a [u8]) -> Option<Self> {
        if packet.len() <= HEADER_BYTES || packet.len() > PACKET_BYTES {
            return None;
        }
        let sequence = u64::from_be_bytes(packet[..8].try_into().ok()?);
        let size = u32::from_be_bytes(packet[8..12].try_into().ok()?) as usize;
        let index = u16::from_be_bytes(packet[12..14].try_into().ok()?) as usize;
        let display = u16::from_be_bytes(packet[14..16].try_into().ok()?) as u32;
        let payload = &packet[HEADER_BYTES..];
        let offset = index * FRAGMENT_BYTES;
        if sequence == 0
            || size > MAX_FRAME_BYTES
            || offset >= size
            || payload.len() != FRAGMENT_BYTES.min(size - offset)
        {
            return None;
        }
        Some(Self {
            display,
            sequence,
            size,
            index,
            payload,
        })
    }
}

struct Assembly {
    arrived: Instant,
    size: usize,
    buffer: Vec<u8>,
    seen: Vec<bool>,
    remaining: usize,
    completed: Option<(VideoFrame, Instant)>,
}

impl Assembly {
    fn new(size: usize, now: Instant) -> Self {
        let count = size.div_ceil(FRAGMENT_BYTES);
        Self {
            arrived: now,
            size,
            buffer: vec![0; size],
            seen: vec![false; count],
            remaining: count,
            completed: None,
        }
    }

    fn add(&mut self, fragment: Fragment<'_>, now: Instant) -> ResultType<bool> {
        if self.completed.is_some() || self.size != fragment.size || self.seen[fragment.index] {
            return Ok(false);
        }
        let offset = fragment.index * FRAGMENT_BYTES;
        self.buffer[offset..offset + fragment.payload.len()].copy_from_slice(fragment.payload);
        self.seen[fragment.index] = true;
        self.remaining -= 1;
        if self.remaining == 0 {
            let bytes = Bytes::from(std::mem::take(&mut self.buffer));
            let frame = VideoFrame::parse_from_tokio_bytes(&bytes)?;
            if frame.display != fragment.display as i32 || encoded(&frame).is_none() {
                bail!("invalid reassembled UDP video frame");
            }
            self.completed = Some((frame, now));
            return Ok(true);
        }
        Ok(false)
    }
}

pub(super) enum Event {
    Frame(VideoFrame),
    RequestKeyframe(u32),
}

#[derive(Default)]
struct DisplayReceiver {
    frames: BTreeMap<u64, Assembly>,
    last_sequence: u64,
    codec: Option<Discriminant<video_frame::Union>>,
    last_request: Option<Instant>,
}

impl DisplayReceiver {
    fn discard_through(&mut self, sequence: u64) {
        self.frames.retain(|&id, _| id > sequence);
        self.last_sequence = sequence;
        self.codec = None;
    }

    fn request_keyframe(&mut self, display: u32, now: Instant, events: &mut Vec<Event>) {
        if self
            .last_request
            .is_some_and(|last| now.saturating_duration_since(last) < KEY_REQUEST_INTERVAL)
        {
            return;
        }
        self.last_request = Some(now);
        events.push(Event::RequestKeyframe(display));
    }

    fn advance(&mut self, display: u32, now: Instant, events: &mut Vec<Event>) {
        while let Some(sequence) = self.next_decodable(now) {
            let Some((frame, _)) = self
                .frames
                .remove(&sequence)
                .and_then(|frame| frame.completed)
            else {
                break;
            };
            self.discard_through(sequence);
            self.codec = frame.union.as_ref().map(discriminant);
            self.last_request = None;
            events.push(Event::Frame(frame));
        }

        let expired = self
            .frames
            .iter()
            .rfind(|(_, frame)| now.saturating_duration_since(frame.arrived) >= FRAME_AGE)
            .map(|(&sequence, _)| sequence);
        if let Some(sequence) = expired {
            self.discard_through(sequence);
        }

        let waited_for_reference = self.frames.values().any(|frame| {
            frame.completed.as_ref().is_some_and(|(_, received)| {
                now.saturating_duration_since(*received) >= REORDER_DELAY
            })
        });
        if waited_for_reference {
            self.codec = None;
            self.frames.retain(|_, frame| frame.completed.is_none());
        }
        if self.codec.is_none() && (expired.is_some() || waited_for_reference) {
            self.request_keyframe(display, now, events);
        }
    }

    fn next_decodable(&self, now: Instant) -> Option<u64> {
        let fresh =
            |assembly: &&Assembly| now.saturating_duration_since(assembly.arrived) < FRAME_AGE;
        if let Some(next) = self.last_sequence.checked_add(1) {
            if let Some((frame, _)) = self
                .frames
                .get(&next)
                .filter(fresh)
                .and_then(|frame| frame.completed.as_ref())
            {
                if self.codec == frame.union.as_ref().map(discriminant)
                    || starts_with_keyframe(frame)
                {
                    return Some(next);
                }
            }
        }
        self.frames
            .iter()
            .rev()
            .filter(|(_, assembly)| fresh(assembly))
            .find_map(|(&sequence, assembly)| {
                assembly
                    .completed
                    .as_ref()
                    .filter(|(frame, _)| starts_with_keyframe(frame))
                    .map(|_| sequence)
            })
    }
}

#[derive(Default)]
pub(super) struct Receiver {
    displays: HashMap<u32, DisplayReceiver>,
}

impl Receiver {
    pub(super) fn feed(&mut self, packet: Bytes, now: Instant) -> Vec<Event> {
        let Some(fragment) = Fragment::parse(&packet) else {
            return Vec::new();
        };
        let display = fragment.display;
        let sequence = fragment.sequence;
        let mut events = Vec::new();
        if !self.displays.contains_key(&display) && self.displays.len() == MAX_DISPLAYS {
            return events;
        }
        let stream = self.displays.entry(display).or_default();
        if sequence <= stream.last_sequence {
            return events;
        }
        if !stream.frames.contains_key(&sequence) {
            if stream.frames.len() >= MAX_PENDING_FRAMES
                || self.buffered_bytes() + fragment.size > MAX_BUFFER_BYTES
            {
                return self.expire(now);
            }
        }
        let Some(stream) = self.displays.get_mut(&display) else {
            return events;
        };
        let assembly = stream
            .frames
            .entry(sequence)
            .or_insert_with(|| Assembly::new(fragment.size, now));
        match assembly.add(fragment, now) {
            Ok(true) => stream.advance(display, now, &mut events),
            Ok(false) => {}
            Err(err) => {
                hbb_common::log::trace!("Discarding invalid UDP video frame: {err}");
                stream.discard_through(sequence);
                stream.request_keyframe(display, now, &mut events);
            }
        }
        events
    }

    pub(super) fn expire(&mut self, now: Instant) -> Vec<Event> {
        let mut events = Vec::new();
        for (&display, stream) in &mut self.displays {
            stream.advance(display, now, &mut events);
        }
        events
    }

    fn buffered_bytes(&self) -> usize {
        self.displays
            .values()
            .flat_map(|display| display.frames.values())
            .map(|frame| frame.size)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::EncodedVideoFrame;

    fn frame(display: i32, key: bool, bytes: usize) -> VideoFrame {
        let mut frame = VideoFrame {
            display,
            ..Default::default()
        };
        frame.set_h265s(EncodedVideoFrames {
            frames: vec![EncodedVideoFrame {
                key,
                data: vec![7; bytes].into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        frame
    }

    fn feed_frame(
        receiver: &mut Receiver,
        frame: &VideoFrame,
        sequence: u64,
        now: Instant,
    ) -> Vec<Event> {
        packetize(frame, sequence)
            .unwrap()
            .into_iter()
            .flat_map(|packet| receiver.feed(packet, now))
            .collect()
    }

    #[test]
    fn reassembles_large_keyframe_with_reordered_and_duplicate_fragments() {
        let mut receiver = Receiver::default();
        let now = Instant::now();
        let source = frame(4, true, 2 * 1024 * 1024);
        let packets = packetize(&source, 1).unwrap();
        assert!(packets.iter().all(|packet| packet.len() <= PACKET_BYTES));
        let first = &packets[packets.len() - 1];
        assert!(receiver.feed(first.clone(), now).is_empty());
        let events: Vec<_> = packets
            .into_iter()
            .rev()
            .flat_map(|packet| receiver.feed(packet, now))
            .collect();
        assert!(matches!(&events[..], [Event::Frame(frame)] if frame == &source));
    }

    #[test]
    fn loss_waits_for_a_keyframe_without_blocking_other_displays() {
        let mut receiver = Receiver::default();
        let now = Instant::now();
        for display in [0, 1] {
            let events = feed_frame(&mut receiver, &frame(display, true, 200), 1, now);
            assert!(matches!(&events[..], [Event::Frame(_)]));
        }
        let lost = packetize(&frame(0, false, 2000), 2).unwrap();
        assert!(receiver.feed(lost[0].clone(), now).is_empty());
        assert!(feed_frame(&mut receiver, &frame(0, false, 200), 3, now).is_empty());
        let separate = feed_frame(&mut receiver, &frame(1, false, 200), 2, now);
        assert!(matches!(&separate[..], [Event::Frame(frame)] if frame.display == 1));
        let later = now + REORDER_DELAY;
        assert!(matches!(
            &receiver.expire(later)[..],
            [Event::RequestKeyframe(0)]
        ));
        assert!(feed_frame(&mut receiver, &frame(0, false, 200), 4, later).is_empty());
        let recovery = feed_frame(&mut receiver, &frame(0, true, 200), 5, later);
        assert!(matches!(&recovery[..], [Event::Frame(frame)] if frame.display == 0));
    }

    #[test]
    fn briefly_reordered_delta_frames_still_decode_in_sequence() {
        let mut receiver = Receiver::default();
        let now = Instant::now();
        let first = frame(0, true, 200);
        let second = frame(0, false, 300);
        let third = frame(0, false, 400);

        assert!(matches!(
            &feed_frame(&mut receiver, &first, 1, now)[..],
            [Event::Frame(_)]
        ));
        assert!(feed_frame(&mut receiver, &third, 3, now).is_empty());
        let ordered = feed_frame(&mut receiver, &second, 2, now + Duration::from_millis(30));
        assert!(
            matches!(&ordered[..], [Event::Frame(a), Event::Frame(b)] if a == &second && b == &third)
        );
    }
}
