//! Connected UDP transport for a negotiated Plasmo Voice session.
use std::{io, net::{SocketAddr, ToSocketAddrs, UdpSocket}};
use horizon_voice_protocol::{AudioFrame, Datagram, Header, PacketKind, VoicePacket};
use horizon_voice_session::{SessionError, VoiceSession};

const RECEIVE_BUFFER_SIZE: usize = 4096;

#[derive(Debug)]
pub enum UdpTransportError {
    Session(SessionError),
    Io(io::Error),
    NoResolvedAddress,
    PartialDatagram { expected: usize, sent: usize },
}
impl std::fmt::Display for UdpTransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Session(error) => write!(f, "voice session error: {error}"),
            Self::Io(error) => write!(f, "UDP transport error: {error}"),
            Self::NoResolvedAddress => f.write_str("voice UDP endpoint resolved to no addresses"),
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

/// Non-blocking UDP socket connected to the server-announced voice endpoint.
/// Call session.mark_udp_connected() after construction succeeds.
pub struct UdpVoiceTransport { socket: UdpSocket, peer: SocketAddr }
impl std::fmt::Debug for UdpVoiceTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UdpVoiceTransport").field("peer", &self.peer)
            .field("local_addr", &self.socket.local_addr().ok()).finish()
    }
}
impl UdpVoiceTransport {
    /// Resolve and connect a non-blocking socket. Does not mutate session state.
    pub fn connect(session: &VoiceSession) -> Result<Self, UdpTransportError> {
        let (host, port, _) = session.udp_endpoint().ok_or(SessionError::UdpEndpointNotAnnounced)?;
        let peer = (host, port).to_socket_addrs()?.next().ok_or(UdpTransportError::NoResolvedAddress)?;
        let bind_addr = if peer.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let socket = UdpSocket::bind(bind_addr)?;
        socket.connect(peer)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket, peer })
    }
    pub fn peer_addr(&self) -> SocketAddr { self.peer }
    pub fn local_addr(&self) -> Result<SocketAddr, UdpTransportError> { Ok(self.socket.local_addr()?) }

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
        let bytes = datagram.encode().map_err(|error|
            UdpTransportError::Io(io::Error::new(io::ErrorKind::InvalidData, error)))?;
        let sent = self.socket.send(&bytes)?;
        if sent != bytes.len() {
            return Err(UdpTransportError::PartialDatagram { expected: bytes.len(), sent });
        }
        Ok(sent)
    }

    /// Receive one authenticated datagram; returns None when no packet is ready.
    /// Audio payloads are decrypted by VoiceSession before returning.
    pub fn try_recv(&self, session: &VoiceSession) -> Result<Option<Datagram>, UdpTransportError> {
        let mut buffer = [0u8; RECEIVE_BUFFER_SIZE];
        match self.socket.recv(&mut buffer) {
            Ok(length) => session.decode_audio_datagram(&buffer[..length]).map(Some).map_err(Into::into),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(UdpTransportError::Io(error)),
        }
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
}
