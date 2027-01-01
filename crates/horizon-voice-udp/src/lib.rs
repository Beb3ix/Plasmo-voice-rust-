//! Connected UDP transport and keep-alive lifecycle for Plasmo Voice 2.2.x.
use std::{
    io,
    net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket},
};
use horizon_voice_protocol::{AudioFrame, Datagram, Header, PacketKind, VoicePacket};
use horizon_voice_session::{SessionError, VoiceSession, VoiceSessionState};

const RECEIVE_BUFFER_SIZE: usize = 4096;
const PROBE_INTERVAL_MS: i64 = 1_000;
const SOFT_TIMEOUT_MS: i64 = 7_000;
const HARD_TIMEOUT_MS: i64 = 30_000;

#[derive(Debug)]
pub enum UdpTransportError {
    Session(SessionError),
    Io(io::Error),
    NoResolvedAddress,
    MissingFallbackHost,
    PartialDatagram { expected: usize, sent: usize },
}
impl std::fmt::Display for UdpTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Session(error) => write!(f, "voice session error: {error}"),
            Self::Io(error) => write!(f, "UDP transport error: {error}"),
            Self::NoResolvedAddress => f.write_str("voice UDP endpoint resolved to no addresses"),
            Self::MissingFallbackHost => f.write_str("server announced an unspecified address; the Minecraft server host is required as fallback"),
            Self::PartialDatagram { expected, sent } => write!(f, "UDP sent a partial datagram ({sent}/{expected} bytes)"),
        }
    }
}
impl std::error::Error for UdpTransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Session(e) => Some(e), Self::Io(e) => Some(e), _ => None }
    }
}
impl From<SessionError> for UdpTransportError {
    fn from(value: SessionError) -> Self { Self::Session(value) }
}
impl From<io::Error> for UdpTransportError {
    fn from(value: io::Error) -> Self { Self::Io(value) }
}

/// Health of the UDP ping/keep-alive exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UdpHealth {
    Connecting,
    Connected,
    Degraded,
    TimedOut,
}

/// Events emitted by the UDP receive loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UdpEvent {
    /// First valid server Ping: the host should pass this event to VoiceRuntime::handle_udp_event().
    Connected,
    /// A subsequent server Ping was received and answered.
    KeepAlive,
    /// An authenticated and, for audio, decrypted server datagram.
    Packet(Datagram),
}

/// Non-blocking UDP socket connected to the server-announced voice endpoint.
/// Call session.mark_udp_socket_open() after construction; wait for UdpEvent::Connected before marking the session ready.
pub struct UdpVoiceTransport {
    socket: UdpSocket,
    peer: SocketAddr,
    last_keep_alive_ms: Option<i64>,
    last_probe_ms: Option<i64>,
}
impl std::fmt::Debug for UdpVoiceTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpVoiceTransport")
            .field("peer", &self.peer)
            .field("local_addr", &self.socket.local_addr().ok())
            .field("has_keep_alive", &self.last_keep_alive_ms.is_some())
            .finish()
    }
}
impl UdpVoiceTransport {
    /// Resolve and connect a non-blocking socket using the endpoint announced by Plasmo Voice.
    pub fn connect(session: &VoiceSession) -> Result<Self, UdpTransportError> {
        Self::connect_with_fallback(session, None)
    }

    /// Connect using the Minecraft server host when Plasmo Voice announces an unspecified IP address.
    pub fn connect_with_fallback(
        session: &VoiceSession,
        minecraft_server_host: Option<&str>,
    ) -> Result<Self, UdpTransportError> {
        let (announced_host, port, _) = session
            .udp_endpoint()
            .ok_or(SessionError::UdpEndpointNotAnnounced)?;
        let unspecified = announced_host.is_empty()
            || announced_host.parse::<IpAddr>().is_ok_and(|address| address.is_unspecified());
        let host = if unspecified {
            minecraft_server_host
                .filter(|fallback| !fallback.is_empty())
                .ok_or(UdpTransportError::MissingFallbackHost)?
        } else {
            announced_host
        };
        let peer = (host, port)
            .to_socket_addrs()?
            .next()
            .ok_or(UdpTransportError::NoResolvedAddress)?;
        let bind_addr = if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let socket = UdpSocket::bind(bind_addr)?;
        socket.connect(peer)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            peer,
            last_keep_alive_ms: None,
            last_probe_ms: None,
        })
    }

    pub fn peer_addr(&self) -> SocketAddr { self.peer }
    pub fn local_addr(&self) -> Result<SocketAddr, UdpTransportError> { Ok(self.socket.local_addr()?) }
    pub fn last_keep_alive_ms(&self) -> Option<i64> { self.last_keep_alive_ms }

    /// Upstream Plasmo Voice 2.2.1 thresholds: 7 s soft timeout, 30 s hard timeout.
    pub fn health(&self, now_ms: i64) -> UdpHealth {
        let Some(last) = self.last_keep_alive_ms else { return UdpHealth::Connecting };
        let elapsed = now_ms.saturating_sub(last).max(0);
        if elapsed > HARD_TIMEOUT_MS {
            UdpHealth::TimedOut
        } else if elapsed > SOFT_TIMEOUT_MS {
            UdpHealth::Degraded
        } else {
            UdpHealth::Connected
        }
    }

    /// Send the initial UDP address probe once per second until the server replies.
    /// Call from a periodic network task (approximately 1 Hz).
    pub fn tick(
        &mut self,
        session: &VoiceSession,
        now_ms: i64,
    ) -> Result<UdpHealth, UdpTransportError> {
        if self.health(now_ms) == UdpHealth::Connecting {
            let should_probe = self.last_probe_ms
                .is_none_or(|last| now_ms.saturating_sub(last) >= PROBE_INTERVAL_MS);
            if should_probe {
                let (_, _, secret) = session
                    .udp_endpoint()
                    .ok_or(SessionError::UdpEndpointNotAnnounced)?;
                let probe = Datagram {
                    header: Header { kind: PacketKind::Ping, secret: *secret, timestamp_ms: now_ms },
                    packet: VoicePacket::Ping {
                        time_ms: now_ms,
                        server: Some((self.peer.ip().to_string(), self.peer.port())),
                    },
                };
                self.send_datagram(&probe)?;
                self.last_probe_ms = Some(now_ms);
            }
        }
        Ok(self.health(now_ms))
    }

    /// Encrypt and send one Opus frame as a Plasmo PlayerAudio datagram.
    pub fn send_player_audio(
        &self, session: &VoiceSession, opus_frame: &[u8], sequence: i64,
        activation_id: [u8; 16], distance: i16, stereo: bool, timestamp_ms: i64,
    ) -> Result<usize, UdpTransportError> {
        let (_, _, secret) = session.udp_endpoint().ok_or(SessionError::UdpEndpointNotAnnounced)?;
        let encrypted = session.encrypt_audio_frame(opus_frame)?;
        let datagram = Datagram {
            header: Header { kind: PacketKind::PlayerAudio, secret: *secret, timestamp_ms },
            packet: VoicePacket::PlayerAudio {
                frame: AudioFrame { sequence, data: encrypted },
                activation_id, distance, stereo,
            },
        };
        self.send_datagram(&datagram)
    }

    /// Receive one datagram. Ping updates keep-alive and is echoed; audio is
    /// authenticated/decrypted by VoiceSession and returned to the caller.
    /// The first Ping returns Connected so the host can complete the session handshake.
    pub fn try_recv(
        &mut self,
        session: &VoiceSession,
        now_ms: i64,
    ) -> Result<Option<UdpEvent>, UdpTransportError> {
        let mut buffer = [0u8; RECEIVE_BUFFER_SIZE];
        let length = match self.socket.recv(&mut buffer) {
            Ok(length) => length,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error) => return Err(UdpTransportError::Io(error)),
        };
        let (_, _, secret) = session
            .udp_endpoint()
            .ok_or(SessionError::UdpEndpointNotAnnounced)?;
        let packet = Datagram::decode_clientbound(&buffer[..length], secret)
            .map_err(|error| UdpTransportError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;
        if matches!(packet.packet, VoicePacket::Ping { .. }) {
            let was_connected = self.last_keep_alive_ms.is_some();
            self.last_keep_alive_ms = Some(now_ms);
            let reply = Datagram {
                header: Header { kind: PacketKind::Ping, secret: *secret, timestamp_ms: now_ms },
                packet: VoicePacket::Ping { time_ms: now_ms, server: None },
            };
            self.send_datagram(&reply)?;
            return Ok(Some(if was_connected { UdpEvent::KeepAlive } else { UdpEvent::Connected }));
        }
        if session.state() != VoiceSessionState::Ready {
            return Ok(None);
        }
        session.decode_audio_datagram(&buffer[..length])
            .map(|packet| Some(UdpEvent::Packet(packet)))
            .map_err(Into::into)
    }

    fn send_datagram(&self, datagram: &Datagram) -> Result<usize, UdpTransportError> {
        let bytes = datagram.encode().map_err(|error|
            UdpTransportError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;
        let sent = self.socket.send(&bytes)?;
        if sent != bytes.len() {
            return Err(UdpTransportError::PartialDatagram { expected: bytes.len(), sent });
        }
        Ok(sent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_to_connect_before_server_announces_endpoint() {
        let session = VoiceSession::new();
        assert!(matches!(UdpVoiceTransport::connect(&session),
            Err(UdpTransportError::Session(SessionError::UdpEndpointNotAnnounced))));
    }

    #[test]
    fn keep_alive_health_uses_upstream_soft_and_hard_timeouts() {
        let transport = UdpVoiceTransport {
            socket: UdpSocket::bind("127.0.0.1:0").unwrap(),
            peer: "127.0.0.1:9".parse().unwrap(),
            last_keep_alive_ms: Some(10_000),
            last_probe_ms: None,
        };
        assert_eq!(transport.health(10_000), UdpHealth::Connected);
        assert_eq!(transport.health(17_000), UdpHealth::Connected);
        assert_eq!(transport.health(17_001), UdpHealth::Degraded);
        assert_eq!(transport.health(40_000), UdpHealth::Degraded);
        assert_eq!(transport.health(40_001), UdpHealth::TimedOut);
    }

    #[test]
    fn ping_probe_and_echo_establish_keepalive_before_config_arrives() {
        use std::net::UdpSocket;
        use std::time::Duration;

        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let address = server.local_addr().unwrap();
        let secret = [0x5a; 16];

        let mut session = VoiceSession::new();
        session.begin();
        let mut connection = vec![1];
        connection.extend_from_slice(&secret);
        let host = "127.0.0.1";
        connection.extend_from_slice(&(host.len() as u16).to_be_bytes());
        connection.extend_from_slice(host.as_bytes());
        connection.extend_from_slice(&(address.port() as u32).to_be_bytes());
        session.handle_control_payload(&connection, "26.3", "2.2.1").unwrap();

        let mut transport = UdpVoiceTransport::connect(&session).unwrap();
        session.mark_udp_socket_open().unwrap();
        assert_eq!(transport.tick(&session, 1_000).unwrap(), UdpHealth::Connecting);

        let mut buffer = [0u8; 4096];
        let (length, client_addr) = server.recv_from(&mut buffer).unwrap();
        let probe = Datagram::decode(&buffer[..length], &secret).unwrap();
        assert!(matches!(
            probe.packet,
            VoicePacket::Ping { server: Some((_, port)), .. } if port == address.port()
        ));

        let response = Datagram {
            header: Header { kind: PacketKind::Ping, secret, timestamp_ms: 1_001 },
            packet: VoicePacket::Ping { time_ms: 1_001, server: None },
        }.encode().unwrap();
        server.send_to(&response, client_addr).unwrap();

        // The socket is non-blocking. Allow the kernel's UDP receive queue to
        // observe the loopback response instead of assuming send_to and recv
        // become visible in the same scheduling slice on every OS.
        let deadline = std::time::Instant::now() + Duration::from_millis(250);
        let connected = loop {
            if let Some(event) = transport.try_recv(&session, 1_001).unwrap() {
                break Some(event);
            }
            if std::time::Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(connected, Some(UdpEvent::Connected));
        session.mark_udp_connected().unwrap();
        assert_eq!(transport.health(1_001), UdpHealth::Connected);

        let (length, _) = server.recv_from(&mut buffer).unwrap();
        let reply = Datagram::decode(&buffer[..length], &secret).unwrap();
        assert!(matches!(reply.packet, VoicePacket::Ping { server: None, .. }));

        let next_ping = Datagram {
            header: Header { kind: PacketKind::Ping, secret, timestamp_ms: 1_002 },
            packet: VoicePacket::Ping { time_ms: 1_002, server: None },
        }.encode().unwrap();
        server.send_to(&next_ping, client_addr).unwrap();
        assert_eq!(
            transport.try_recv(&session, 1_002).unwrap(),
            Some(UdpEvent::KeepAlive)
        );
        let _ = server.recv_from(&mut buffer).unwrap();

        assert_eq!(transport.tick(&session, 8_003).unwrap(), UdpHealth::Degraded);
        assert_eq!(transport.tick(&session, 31_003).unwrap(), UdpHealth::TimedOut);
    }

    #[test]
    fn announced_any_address_requires_minecraft_host_fallback() {
        let mut session = VoiceSession::new();
        session.begin();
        let mut packet = vec![1];
        packet.extend_from_slice(&[0x5a; 16]);
        packet.extend_from_slice(&[0, 7]);
        packet.extend_from_slice(b"0.0.0.0");
        packet.extend_from_slice(&25565u32.to_be_bytes());
        session.handle_control_payload(&packet, "26.3", "2.2.1").unwrap();
        assert!(matches!(
            UdpVoiceTransport::connect_with_fallback(&session, None),
            Err(UdpTransportError::MissingFallbackHost)
        ));
        let transport = UdpVoiceTransport::connect_with_fallback(&session, Some("127.0.0.1")).unwrap();
        assert_eq!(transport.peer_addr().port(), 25565);
    }
}
