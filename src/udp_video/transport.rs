use hbb_common::{
    anyhow::{anyhow, Context},
    bytes::Bytes,
    tokio::{
        self,
        runtime::Handle,
        sync::{mpsc, watch},
        time::timeout,
    },
    webrtc::{media_runtime, WebRTCStream},
    ResultType,
};
use std::{
    future::Future,
    net::IpAddr,
    sync::{Arc, OnceLock},
    time::Duration,
};
use webrtc::{
    api::{setting_engine::SettingEngine, APIBuilder},
    data_channel::{data_channel_init::RTCDataChannelInit, RTCDataChannel},
    ice::{mdns::MulticastDnsMode, network_type::NetworkType},
    peer_connection::{
        configuration::RTCConfiguration, peer_connection_state::RTCPeerConnectionState,
        policy::ice_transport_policy::RTCIceTransportPolicy,
        sdp::session_description::RTCSessionDescription, RTCPeerConnection,
    },
};

const CHANNEL_LABEL: &str = "rustdesk-video-v1";
const MAX_PACKET_BYTES: usize = 1_200;
const RECEIVE_QUEUE_PACKETS: usize = 512;
const SDP_LIMIT: usize = 64 * 1024;
const GATHER_TIMEOUT: Duration = Duration::from_secs(3);
const OPEN_TIMEOUT: Duration = Duration::from_secs(12);
const CLOSE_GRACE: Duration = Duration::from_millis(250);
const PACKET_LIFETIME_MS: u16 = 75;

pub(super) fn spawn(task: impl Future<Output = ()> + Send + 'static) {
    if let Some(runtime) = media_runtime() {
        runtime.spawn(task);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelState {
    Connecting,
    Open,
    Closed,
}

pub(super) struct Transport {
    runtime: Handle,
    peer: Option<Arc<RTCPeerConnection>>,
    channel: Arc<OnceLock<Arc<RTCDataChannel>>>,
    state: watch::Receiver<ChannelState>,
    packets: mpsc::Receiver<Bytes>,
    sdp: String,
}

impl Transport {
    pub(super) async fn offer(relay_only: bool) -> ResultType<Self> {
        Self::negotiate(None, relay_only).await
    }

    pub(super) async fn answer(offer: &str, relay_only: bool) -> ResultType<Self> {
        verify_udp_sdp(offer)?;
        Self::negotiate(Some(offer.to_owned()), relay_only).await
    }

    async fn negotiate(offer: Option<String>, relay_only: bool) -> ResultType<Self> {
        let runtime = media_runtime().context("WebRTC media runtime unavailable")?;
        runtime
            .spawn(Self::new(runtime.clone(), offer, relay_only))
            .await?
    }

    async fn new(runtime: Handle, offer: Option<String>, relay_only: bool) -> ResultType<Self> {
        let mut settings = SettingEngine::default();
        settings.set_network_types(vec![NetworkType::Udp4, NetworkType::Udp6]);
        settings.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
        settings.set_ice_max_binding_requests(Some(45));
        settings.set_ip_filter(Box::new(|ip| match ip {
            IpAddr::V6(addr) => addr.segments()[0] & 0xffc0 != 0xfe80,
            IpAddr::V4(_) => true,
        }));
        let ice_servers = WebRTCStream::udp_media_ice_servers();
        if relay_only
            && !ice_servers
                .iter()
                .any(|server| server.urls.iter().any(|url| url.starts_with("turn:")))
        {
            return Err(anyhow!("UDP TURN is not configured"));
        }
        let api = APIBuilder::new().with_setting_engine(settings).build();
        let peer = Arc::new(
            api.new_peer_connection(RTCConfiguration {
                ice_servers,
                ice_transport_policy: if relay_only {
                    RTCIceTransportPolicy::Relay
                } else {
                    RTCIceTransportPolicy::All
                },
                ..Default::default()
            })
            .await?,
        );
        let (state_tx, state) = watch::channel(ChannelState::Connecting);
        let (packets_tx, packets) = mpsc::channel(RECEIVE_QUEUE_PACKETS);
        let channel = Arc::new(OnceLock::new());
        // Own cleanup before the first awaited SDP operation, including failed or abandoned setup.
        let mut transport = Self {
            runtime,
            peer: Some(peer.clone()),
            channel: channel.clone(),
            state,
            packets,
            sdp: String::new(),
        };
        let connection_state = state_tx.clone();
        peer.on_peer_connection_state_change(Box::new(move |state| {
            if matches!(
                state,
                RTCPeerConnectionState::Disconnected
                    | RTCPeerConnectionState::Failed
                    | RTCPeerConnectionState::Closed
            ) {
                let _ = connection_state.send(ChannelState::Closed);
            }
            Box::pin(async {})
        }));
        let mut gather = peer.gathering_complete_promise().await;
        let local_description = if let Some(offer) = offer {
            peer.on_data_channel(Box::new(move |data_channel| {
                if data_channel.label() == CHANNEL_LABEL
                    && !data_channel.ordered()
                    && data_channel.max_packet_lifetime() == Some(PACKET_LIFETIME_MS)
                    && data_channel.max_retransmits().is_none()
                    && channel.set(data_channel.clone()).is_ok()
                {
                    bind_channel(&data_channel, state_tx.clone(), Some(packets_tx.clone()));
                } else {
                    reject_channel(&data_channel);
                }
                Box::pin(async {})
            }));
            peer.set_remote_description(
                RTCSessionDescription::offer(offer).map_err(|_| anyhow!("Invalid media offer"))?,
            )
            .await
            .map_err(|_| anyhow!("Media offer could not be applied"))?;
            peer.create_answer(None).await?
        } else {
            let data_channel = peer
                .create_data_channel(
                    CHANNEL_LABEL,
                    Some(RTCDataChannelInit {
                        ordered: Some(false),
                        max_packet_life_time: Some(PACKET_LIFETIME_MS),
                        ..Default::default()
                    }),
                )
                .await?;
            // The receiver gets media here; the publisher uses the same channel for pongs.
            bind_channel(&data_channel, state_tx, Some(packets_tx));
            channel
                .set(data_channel)
                .map_err(|_| anyhow!("Media channel already exists"))?;
            peer.on_data_channel(Box::new(move |extra| {
                reject_channel(&extra);
                Box::pin(async {})
            }));
            peer.create_offer(None).await?
        };

        peer.set_local_description(local_description).await?;
        // Once the deadline passes, use any candidates already gathered. Sending further
        // candidates would require renegotiating the separately authenticated control session.
        let _ = timeout(GATHER_TIMEOUT, gather.recv()).await;
        transport.sdp = peer
            .local_description()
            .await
            .context("Missing local media description")?
            .sdp;
        verify_udp_sdp(&transport.sdp)?;
        if relay_only && !has_relay_candidate(&transport.sdp) {
            return Err(anyhow!("No UDP TURN candidate was gathered"));
        }
        Ok(transport)
    }

    pub(super) fn local_sdp(&self) -> &str {
        &self.sdp
    }

    pub(super) async fn set_answer(&self, sdp: &str) -> ResultType<()> {
        verify_udp_sdp(sdp)?;
        let answer = RTCSessionDescription::answer(sdp.to_owned())
            .map_err(|_| anyhow!("Invalid media answer"))?;
        let peer = self
            .peer
            .as_ref()
            .context("Media connection closed")?
            .clone();
        self.runtime
            .spawn(async move { peer.set_remote_description(answer).await })
            .await?
            .map_err(|_| anyhow!("Media answer could not be applied"))
    }

    pub(super) async fn wait_open(&self) -> ResultType<()> {
        let mut state = self.state.clone();
        let open = *timeout(
            OPEN_TIMEOUT,
            state.wait_for(|state| *state != ChannelState::Connecting),
        )
        .await
        .context("UDP media connection timed out")??;
        if open != ChannelState::Open || self.is_relayed().await.is_none() {
            return Err(anyhow!("No negotiated UDP media path"));
        }
        Ok(())
    }

    pub(super) async fn is_relayed(&self) -> Option<bool> {
        let dtls = self.peer.as_ref()?.sctp().transport();
        let pair = dtls.ice_transport().get_selected_candidate_pair().await?;
        // The selected pair's candidates are private in our pinned WebRTC version.
        let pair = pair.to_string();
        let (local, remote) = pair.split_once(" <-> ")?;
        let candidate_type = |side: &str| -> Option<bool> {
            let mut tokens = side.split_whitespace().skip(1);
            (tokens.next()? == "udp").then(|| tokens.next() == Some("relay"))
        };
        Some(candidate_type(local)? || candidate_type(remote)?)
    }

    pub(super) async fn send(&self, bytes: Bytes) -> ResultType<()> {
        if bytes.is_empty() || bytes.len() > MAX_PACKET_BYTES {
            return Err(anyhow!("Invalid media datagram length"));
        }
        if self.peer.is_none() || *self.state.borrow() != ChannelState::Open {
            return Err(anyhow!("UDP media channel is not open"));
        }
        let channel = self.channel.get().context("Missing UDP media channel")?;
        timeout(
            Duration::from_millis(PACKET_LIFETIME_MS.into()),
            channel.send(&bytes),
        )
        .await??;
        Ok(())
    }

    pub(super) async fn recv(&mut self) -> Option<Bytes> {
        self.peer.as_ref()?;
        tokio::select! {
            biased;
            _ = self.state.wait_for(|state| *state == ChannelState::Closed) => None,
            packet = self.packets.recv() => packet,
        }
    }

    pub(super) async fn buffered_amount(&self) -> usize {
        match self.channel.get() {
            Some(channel) => channel.buffered_amount().await,
            None => usize::MAX,
        }
    }

    pub(super) async fn close(&mut self) {
        if let Some(peer) = self.peer.take() {
            // Dropping the join handle leaves the shutdown on the I/O runtime. In particular,
            // make the control session fall back without waiting for a broken peer to close.
            let _ = timeout(
                CLOSE_GRACE,
                self.runtime.spawn(async move { peer.close().await }),
            )
            .await;
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        if let Some(peer) = self.peer.take() {
            self.runtime.spawn(async move {
                let _ = peer.close().await;
            });
        }
    }
}

fn bind_channel(
    channel: &RTCDataChannel,
    state: watch::Sender<ChannelState>,
    incoming: Option<mpsc::Sender<Bytes>>,
) {
    let open_state = state.clone();
    channel.on_open(Box::new(move || {
        open_state.send_if_modified(|state| {
            if *state == ChannelState::Connecting {
                *state = ChannelState::Open;
                true
            } else {
                false
            }
        });
        Box::pin(async {})
    }));
    channel.on_close(Box::new(move || {
        let _ = state.send(ChannelState::Closed);
        Box::pin(async {})
    }));
    if let Some(incoming) = incoming {
        channel.on_message(Box::new(move |datagram| {
            if !datagram.is_string
                && !datagram.data.is_empty()
                && datagram.data.len() <= MAX_PACKET_BYTES
            {
                let _ = incoming.try_send(datagram.data);
            }
            Box::pin(async {})
        }));
    }
}

fn reject_channel(channel: &Arc<RTCDataChannel>) {
    // on_data_channel fires before WebRTC attaches the SCTP stream, so close from on_open.
    let channel_ref = Arc::downgrade(channel);
    channel.on_open(Box::new(move || {
        let channel = channel_ref.upgrade();
        Box::pin(async move {
            if let Some(channel) = channel {
                let _ = channel.close().await;
            }
        })
    }));
}

fn has_relay_candidate(sdp: &str) -> bool {
    sdp.lines()
        .filter(|line| line.starts_with("a=candidate:"))
        .any(|line| line.split_whitespace().skip(6).take(2).eq(["typ", "relay"]))
}

fn verify_udp_sdp(sdp: &str) -> ResultType<()> {
    if sdp.len() > SDP_LIMIT {
        return Err(anyhow!("Media description exceeds its size limit"));
    }
    let mut media = sdp.lines().filter(|line| line.starts_with("m="));
    let mut candidates = sdp.lines().filter(|line| line.starts_with("a=candidate:"));
    if media.next() != Some("m=application 9 UDP/DTLS/SCTP webrtc-datachannel")
        || media.next().is_some()
        || !candidates.next().is_some_and(is_udp_candidate)
        || !candidates.all(is_udp_candidate)
    {
        return Err(anyhow!(
            "Expected one UDP media channel with ICE candidates"
        ));
    }
    Ok(())
}

fn is_udp_candidate(line: &str) -> bool {
    line.split_whitespace()
        .nth(2)
        .is_some_and(|protocol| protocol.eq_ignore_ascii_case("udp"))
}

#[cfg(test)]
mod tests {
    use super::verify_udp_sdp;

    #[test]
    fn rejects_a_tcp_candidate_even_if_a_udp_candidate_is_also_present() {
        let udp = concat!(
            "m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\n",
            "a=candidate:1 1 udp 1 192.0.2.1 3478 typ host\r\n"
        );
        assert!(verify_udp_sdp(udp).is_ok());
        let mixed = format!("{udp}a=candidate:2 1 tcp 1 192.0.2.1 9 typ host tcptype active\r\n");
        assert!(verify_udp_sdp(&mixed).is_err());
    }
}
