mod frames;
mod transport;

use base::message_proto::{
    udp_video_signal::Kind, video_frame, Message, Misc, UdpVideoSignal, VideoFrame,
};
use hbb_common::{
    anyhow::{anyhow, bail},
    bytes::Bytes,
    log,
    tokio::{
        self,
        sync::mpsc,
        time::{self, Instant},
    },
    ResultType,
};
use std::{collections::HashMap, sync::Arc, time::Duration};
use transport::Transport;

const NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(8);
const VIDEO_DEADLINE: Duration = Duration::from_millis(180);
const TRANSPORT_BUFFER: usize = 384 * 1024;
const PING_INTERVAL: Duration = Duration::from_secs(1);
const KEYFRAME_RETRY: Duration = Duration::from_millis(500);
const RECOVERY_LIMIT: Duration = Duration::from_secs(3);
const DEAD_LINK: Duration = Duration::from_secs(5);
const PING: &[u8] = b"rduv-ping-v1";
const PONG: &[u8] = b"rduv-pong-v1";

pub(crate) enum Event {
    Signal(UdpVideoSignal),
    Frame(VideoFrame),
    RequestKeyframe(u32),
}

pub(crate) struct VideoChannel {
    commands: mpsc::Sender<UdpVideoSignal>,
    pub(crate) events: mpsc::Receiver<Event>,
    pub(crate) active: bool,
}

pub(crate) struct Publisher {
    pub(crate) channel: VideoChannel,
    frames: mpsc::Sender<QueuedFrame>,
    displays: HashMap<i32, (u64, Option<Instant>)>,
}

struct QueuedFrame {
    captured: Instant,
    sequence: u64,
    message: Arc<Message>,
}

pub(crate) enum Submit {
    Queued,
    Dropped,
    RequestKeyframe,
    Closed,
}

impl VideoChannel {
    pub(crate) fn viewer(relay_only: bool) -> Self {
        let (commands, input) = mpsc::channel(4);
        let (output, events) = mpsc::channel(8);
        transport::spawn(async move {
            let result = run_viewer(relay_only, input, &output).await;
            if let Err(error) = result {
                log::info!("UDP video viewer returning to primary stream: {error}");
            }
        });
        Self {
            commands,
            events,
            active: false,
        }
    }

    pub(crate) fn signal(&self, signal: UdpVideoSignal) -> bool {
        self.commands.try_send(signal).is_ok()
    }
}

impl Publisher {
    pub(crate) fn new(offer: UdpVideoSignal) -> Self {
        let (commands, input) = mpsc::channel(4);
        let (output, events) = mpsc::channel(4);
        let (frames, video) = mpsc::channel(3);
        transport::spawn(async move {
            let result = run_publisher(offer, input, video, &output).await;
            if let Err(error) = result {
                log::info!("UDP video publisher returning to primary stream: {error}");
            }
        });
        Self {
            channel: VideoChannel {
                commands,
                events,
                active: false,
            },
            frames,
            displays: HashMap::new(),
        }
    }

    pub(crate) fn submit(&mut self, captured: Instant, message: Arc<Message>) -> Submit {
        let (sequence, last_request) = self
            .displays
            .entry(message.video_frame().display)
            .or_default();
        *sequence += 1;
        match self.frames.try_send(QueuedFrame {
            captured,
            sequence: *sequence,
            message,
        }) {
            Ok(()) => Submit::Queued,
            Err(mpsc::error::TrySendError::Full(_)) => {
                if can_request_keyframe(last_request) {
                    Submit::RequestKeyframe
                } else {
                    Submit::Dropped
                }
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Submit::Closed,
        }
    }
}

fn can_request_keyframe(last_request: &mut Option<Instant>) -> bool {
    if last_request.is_some_and(|last| last.elapsed() < KEYFRAME_RETRY) {
        return false;
    }
    *last_request = Some(Instant::now());
    true
}

pub(crate) fn signal(kind: Kind) -> UdpVideoSignal {
    UdpVideoSignal {
        kind: kind.into(),
        ..Default::default()
    }
}

pub(crate) fn message(signal: UdpVideoSignal) -> Message {
    let mut misc = Misc::new();
    misc.set_udp_video(signal);
    let mut message = Message::new();
    message.set_misc(misc);
    message
}

pub(crate) fn starts_at_keyframe(frame: &VideoFrame) -> bool {
    use video_frame::Union::*;
    match frame.union.as_ref() {
        Some(Vp8s(batch) | Vp9s(batch) | Av1s(batch) | H264s(batch) | H265s(batch)) => {
            batch.frames.first().is_some_and(|item| item.key)
        }
        _ => false,
    }
}

async fn expect(
    input: &mut mpsc::Receiver<UdpVideoSignal>,
    kind: Kind,
) -> ResultType<UdpVideoSignal> {
    let next = time::timeout(NEGOTIATION_TIMEOUT, input.recv()).await?;
    next.filter(|signal| signal.kind.enum_value() == Ok(kind))
        .ok_or_else(|| anyhow!("UDP video negotiation stopped"))
}

async fn send_event(output: &mpsc::Sender<Event>, event: Event) -> ResultType<()> {
    output
        .send(event)
        .await
        .map_err(|_| anyhow!("Video session closed"))
}

async fn run_viewer(
    relay_only: bool,
    mut input: mpsc::Receiver<UdpVideoSignal>,
    output: &mpsc::Sender<Event>,
) -> ResultType<()> {
    let mut transport = Transport::offer(relay_only).await?;
    let result = async {
        send_event(
            output,
            Event::Signal(UdpVideoSignal {
                sdp: transport.local_sdp().to_owned(),
                relay_only,
                ..signal(Kind::Offer)
            }),
        )
        .await?;
        let answer = expect(&mut input, Kind::Answer).await?;
        transport.set_answer(&answer.sdp).await?;
        transport.wait_open().await?;
        send_event(output, Event::Signal(signal(Kind::Ready))).await?;
        expect(&mut input, Kind::Start).await?;
        view_frames(&mut transport, output).await
    }
    .await;
    transport.close().await;
    result
}

async fn view_frames(transport: &mut Transport, output: &mpsc::Sender<Event>) -> ResultType<()> {
    let mut receiver = frames::Receiver::default();
    let mut timer = time::interval(Duration::from_millis(15));
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut last_ping = Instant::now();
    let mut first_frame = Some(Instant::now());
    let mut stalled_displays = HashMap::<u32, Instant>::new();
    loop {
        let actions = tokio::select! {
            _ = output.closed() => return Ok(()),
            packet = transport.recv() => {
                let Some(packet) = packet else { bail!("UDP video channel closed"); };
                if packet.as_ref() == PING {
                    last_ping = Instant::now();
                    send_keepalive(transport, PONG).await?;
                    continue;
                }
                receiver.feed(packet, std::time::Instant::now())
            }
            _ = timer.tick() => {
                if last_ping.elapsed() >= DEAD_LINK {
                    bail!("UDP video keepalive timed out");
                }
                if first_frame.is_some_and(|start| start.elapsed() >= RECOVERY_LIMIT)
                    || stalled_displays.values().any(|start| start.elapsed() >= RECOVERY_LIMIT)
                {
                    bail!("UDP video receiver could not recover a keyframe");
                }
                receiver.expire(std::time::Instant::now())
            }
        };
        for action in actions {
            let event = match action {
                frames::Event::Frame(frame) => {
                    stalled_displays.remove(&(frame.display as u32));
                    if first_frame.take().is_some() {
                        log::info!("Independent UDP video received its first complete frame");
                    }
                    Event::Frame(frame)
                }
                frames::Event::RequestKeyframe(display) => {
                    stalled_displays.entry(display).or_insert_with(Instant::now);
                    Event::RequestKeyframe(display)
                }
            };
            if output.try_send(event).is_err() {
                bail!("UDP video receiver could not keep up");
            }
        }
    }
}

async fn run_publisher(
    offer: UdpVideoSignal,
    mut input: mpsc::Receiver<UdpVideoSignal>,
    mut video: mpsc::Receiver<QueuedFrame>,
    output: &mpsc::Sender<Event>,
) -> ResultType<()> {
    let mut transport = Transport::answer(&offer.sdp, offer.relay_only).await?;
    let result = async {
        send_event(
            output,
            Event::Signal(UdpVideoSignal {
                sdp: transport.local_sdp().to_owned(),
                ..signal(Kind::Answer)
            }),
        )
        .await?;
        transport.wait_open().await?;
        expect(&mut input, Kind::Ready).await?;
        let relayed = transport.is_relayed().await;
        if offer.relay_only && relayed != Some(true) {
            bail!("UDP video could not establish a relayed path");
        }
        send_event(output, Event::Signal(signal(Kind::Start))).await?;
        expect(&mut input, Kind::Start).await?;
        log::info!(
            "Independent UDP video started (TURN relay: {})",
            relayed == Some(true)
        );
        publish_frames(&mut transport, &mut video, output).await
    }
    .await;
    transport.close().await;
    result
}

async fn send_keepalive(transport: &Transport, packet: &'static [u8]) -> ResultType<()> {
    match time::timeout(VIDEO_DEADLINE, transport.send(Bytes::from_static(packet))).await {
        Ok(Err(error)) if !error.is::<time::error::Elapsed>() => Err(error),
        _ => Ok(()),
    }
}

#[derive(Default)]
struct PublishedDisplay {
    last_sequence: u64,
    awaiting_keyframe: Option<Instant>,
    last_request: Option<Instant>,
}

fn recover(display: i32, state: &mut PublishedDisplay, output: &mpsc::Sender<Event>) {
    state.awaiting_keyframe.get_or_insert_with(Instant::now);
    if can_request_keyframe(&mut state.last_request) {
        let _ = output.try_send(Event::RequestKeyframe(display as u32));
    }
}

async fn publish_frames(
    transport: &mut Transport,
    video: &mut mpsc::Receiver<QueuedFrame>,
    output: &mpsc::Sender<Event>,
) -> ResultType<()> {
    let mut displays = HashMap::<i32, PublishedDisplay>::new();
    let mut ping = time::interval(PING_INTERVAL);
    ping.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut last_pong = Instant::now();
    loop {
        tokio::select! {
            _ = output.closed() => return Ok(()),
            packet = transport.recv() => {
                let Some(packet) = packet else { bail!("UDP video channel closed"); };
                if packet.as_ref() == PONG {
                    last_pong = Instant::now();
                }
            }
            _ = ping.tick() => {
                if last_pong.elapsed() >= DEAD_LINK {
                    bail!("UDP video acknowledgment timed out");
                }
                send_keepalive(transport, PING).await?;
                for (&display, state) in &mut displays {
                    if let Some(start) = state.awaiting_keyframe {
                        if start.elapsed() >= RECOVERY_LIMIT {
                            bail!("UDP video publisher could not recover a keyframe");
                        }
                        recover(display, state, output);
                    }
                }
            }
            item = video.recv() => {
                let Some(QueuedFrame { captured, sequence, message }) = item else { return Ok(()); };
                let frame = message.video_frame();
                let state = displays.entry(frame.display).or_default();
                let needs_keyframe = state.last_sequence == 0 || state.awaiting_keyframe.is_some() || sequence != state.last_sequence + 1;
                if needs_keyframe && !starts_at_keyframe(frame) {
                    recover(frame.display, state, output);
                    continue;
                }
                let deadline = captured + VIDEO_DEADLINE;
                if Instant::now() >= deadline {
                    recover(frame.display, state, output);
                    continue;
                }
                let packets = frames::packetize(frame, sequence)?;
                let result = time::timeout_at(deadline, async {
                    for packet in packets {
                        while transport.buffered_amount().await >= TRANSPORT_BUFFER {
                            time::sleep(Duration::from_millis(2)).await;
                        }
                        transport.send(packet).await?;
                    }
                    Ok::<(), hbb_common::anyhow::Error>(())
                }).await;
                match result {
                    Ok(Ok(())) => {
                        state.last_sequence = sequence;
                        state.awaiting_keyframe = None;
                    }
                    Ok(Err(error)) if !error.is::<time::error::Elapsed>() => return Err(error),
                    _ => recover(frame.display, state, output),
                }
            }
        }
    }
}
