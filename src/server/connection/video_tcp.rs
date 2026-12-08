use base::message_proto::Message;
use hbb_common::{
    bytes::{Bytes, BytesMut},
    futures::{future::poll_fn, SinkExt, StreamExt},
    protobuf::Message as _,
    tokio::time::{timeout_at, Instant},
    ResultType, Stream,
};
use std::{io, task::Poll};

pub(super) enum PeerEvent {
    Message(Option<io::Result<BytesMut>>),
    VideoSent,
    VideoSendFailed(io::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use base::message_proto::{EncodedVideoFrame, EncodedVideoFrames, MouseEvent, VideoFrame};
    use hbb_common::{
        bytes_codec::BytesCodec,
        sodiumoxide::crypto::secretbox::Key,
        tcp::{DynTcpStream, Encrypt, FramedStream},
        tokio::{self, io::DuplexStream, time::Duration},
        tokio_util::codec::Framed,
    };
    use std::net::{Ipv4Addr, SocketAddr};

    fn framed(socket: DuplexStream) -> FramedStream {
        FramedStream(
            Framed::new(DynTcpStream(Box::new(socket)), BytesCodec::new()),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            Some(Encrypt::new(Key([1; 32]))),
            0,
        )
    }

    #[tokio::test]
    async fn mouse_input_arrives_while_the_video_write_is_blocked() {
        let (server, remote) = tokio::io::duplex(128);
        let mut tcp = framed(server);
        let mut remote = framed(remote);
        let mut video = VideoFrame::new();
        video.set_h265s(EncodedVideoFrames {
            frames: vec![EncodedVideoFrame {
                key: true,
                data: vec![5; 2048].into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let mut outbound = Message::new();
        outbound.set_video_frame(video);
        start_video(&mut tcp, &outbound).await.unwrap();
        let mut stream = Stream::Tcp(tcp);

        let mut input = Message::new();
        input.set_mouse_event(MouseEvent {
            x: 77,
            ..Default::default()
        });
        remote.send(&input).await.unwrap();
        let deadline = Some(Instant::now() + Duration::from_secs(2));
        let PeerEvent::Message(Some(Ok(bytes))) = next_event(&mut stream, deadline).await else {
            panic!("mouse input should arrive before the video send can finish");
        };
        assert_eq!(Message::parse_from_bytes(&bytes).unwrap(), input);

        let (progress, received) = tokio::join!(next_event(&mut stream, deadline), remote.next());
        assert!(matches!(progress, PeerEvent::VideoSent));
        assert_eq!(
            Message::parse_from_bytes(&received.unwrap().unwrap()).unwrap(),
            outbound
        );
    }
}

pub(super) async fn start_video(
    stream: &mut hbb_common::tcp::FramedStream,
    video: &Message,
) -> ResultType<()> {
    poll_fn(|cx| stream.0.poll_ready_unpin(cx)).await?;
    let mut bytes = video.write_to_bytes()?;
    if let Some(cipher) = stream.2.as_mut() {
        bytes = cipher.enc(&bytes);
    }
    stream.0.start_send_unpin(Bytes::from(bytes))?;
    Ok(())
}

pub(super) async fn next_event(stream: &mut Stream, deadline: Option<Instant>) -> PeerEvent {
    let (Some(deadline), Stream::Tcp(tcp)) = (deadline, &mut *stream) else {
        return PeerEvent::Message(stream.next().await);
    };

    let event = timeout_at(
        deadline,
        poll_fn(|cx| {
            match tcp.0.poll_flush_unpin(cx) {
                Poll::Ready(Ok(())) => return Poll::Ready(PeerEvent::VideoSent),
                Poll::Ready(Err(err)) => return Poll::Ready(PeerEvent::VideoSendFailed(err)),
                Poll::Pending => {}
            }
            tcp.0.poll_next_unpin(cx).map(|mut message| {
                if let (Some(cipher), Some(Ok(bytes))) = (tcp.2.as_mut(), message.as_mut()) {
                    if let Err(err) = cipher.dec(bytes) {
                        message = Some(Err(err));
                    }
                }
                PeerEvent::Message(message)
            })
        }),
    )
    .await;
    event.unwrap_or_else(|_| {
        PeerEvent::VideoSendFailed(io::Error::new(
            io::ErrorKind::TimedOut,
            "Video send timed out",
        ))
    })
}
