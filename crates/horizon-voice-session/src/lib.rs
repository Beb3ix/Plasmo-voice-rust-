//! Transport-independent Plasmo Voice control-session lifecycle.
//!
//! The host owns the actual Minecraft custom-payload and UDP sockets. This
//! crate validates protocol messages, tracks the negotiated session and emits
//! explicit actions for the host to perform.

use horizon_voice_protocol::{
    ControlPacket, Datagram, HandshakeError, NegotiatedVoiceConfig, VoiceHandshake,
};

/// Observable state of one Plasmo Voice connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceSessionState {
    Disconnected,
    AwaitingServer,
    AwaitingConfig,
    AwaitingUdp,
    Ready,
}

/// Work the host must perform after handling a control-channel packet.
#[derive(Clone, PartialEq)]
pub enum SessionAction {
    /// Send these bytes on the Minecraft custom-payload channel
    /// `plasmo:voice/v2`.
    SendControlPayload(Vec<u8>),
    /// Open a connected UDP socket to the endpoint announced by the server.
    OpenUdp {
        host: String,
        port: u16,
        secret: [u8; 16],
    },
    /// A valid encrypted voice configuration has been negotiated.
    Configured,
    /// A valid control packet that belongs to the host's player/source model.
    ControlEvent(ControlPacket),
}

impl std::fmt::Debug for SessionAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SendControlPayload(bytes) => f.debug_tuple("SendControlPayload")
                .field(&format_args!("{} bytes", bytes.len())).finish(),
            Self::OpenUdp { host, port, .. } => f.debug_struct("OpenUdp")
                .field("host", host).field("port", port)
                .field("secret", &"[REDACTED]").finish(),
            Self::Configured => f.write_str("Configured"),
            Self::ControlEvent(packet) => f.debug_tuple("ControlEvent").field(packet).finish(),
        }
    }
}

/// Errors from control-session processing.
#[derive(Debug)]
pub enum SessionError {
    Protocol(horizon_voice_protocol::DecodeError),
    Handshake(HandshakeError),
    Crypto(horizon_voice_protocol::CryptoError),
    NotConnected,
    NotReady,
    UdpEndpointNotAnnounced,
    UdpSocketNotOpen,
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Protocol(error) => write!(f, "invalid Plasmo Voice control packet: {error}"),
            Self::Handshake(error) => write!(f, "Plasmo Voice handshake failed: {error}"),
            Self::Crypto(error) => write!(f, "Plasmo Voice audio encryption failed: {error}"),
            Self::NotConnected => f.write_str("voice session has not started"),
            Self::NotReady => f.write_str("voice session is not ready for UDP audio"),
            Self::UdpEndpointNotAnnounced => f.write_str("server has not announced a UDP endpoint"),
            Self::UdpSocketNotOpen => f.write_str("UDP socket has not been opened"),
        }
    }
}

impl std::error::Error for SessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Protocol(error) => Some(error),
            Self::Handshake(error) => Some(error),
            Self::Crypto(error) => Some(error),
            _ => None,
        }
    }
}

impl From<horizon_voice_protocol::DecodeError> for SessionError {
    fn from(value: horizon_voice_protocol::DecodeError) -> Self {
        Self::Protocol(value)
    }
}

impl From<HandshakeError> for SessionError {
    fn from(value: HandshakeError) -> Self {
        Self::Handshake(value)
    }
}

struct UdpEndpoint {
    host: String,
    port: u16,
    secret: [u8; 16],
}

/// One connection's Plasmo Voice state. It contains no platform socket or
/// audio-device handles, so it can be used by Horizon, desktop clients and tests.
pub struct VoiceSession {
    state: VoiceSessionState,
    handshake: VoiceHandshake,
    endpoint: Option<UdpEndpoint>,
    udp_socket_open: bool,
    udp_ready: bool,
    config: Option<NegotiatedVoiceConfig>,
}

impl Default for VoiceSession {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for VoiceSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceSession")
            .field("state", &self.state)
            .field("has_udp_endpoint", &self.endpoint.is_some())
            .field("udp_socket_open", &self.udp_socket_open)
            .field("udp_ready", &self.udp_ready)
            .field("has_config", &self.config.is_some())
            .field("handshake", &self.handshake)
            .finish()
    }
}

impl VoiceSession {
    pub fn new() -> Self {
        Self {
            state: VoiceSessionState::Disconnected,
            handshake: VoiceHandshake::default(),
            endpoint: None,
            udp_socket_open: false,
            udp_ready: false,
            config: None,
        }
    }

    /// Begin a fresh voice handshake after the Minecraft control channel is
    /// registered. The host remains responsible for registering the channel.
    pub fn begin(&mut self) {
        self.reset();
        self.state = VoiceSessionState::AwaitingServer;
    }

    pub fn state(&self) -> VoiceSessionState {
        self.state
    }

    pub fn negotiated_config(&self) -> Option<&NegotiatedVoiceConfig> {
        self.config.as_ref()
    }

    pub fn udp_endpoint(&self) -> Option<(&str, u16, &[u8; 16])> {
        self.endpoint
            .as_ref()
            .map(|endpoint| (endpoint.host.as_str(), endpoint.port, &endpoint.secret))
    }

    /// Decode and process one serverbound Minecraft custom-payload body.
    /// Returned actions must be executed by the host in order.
    pub fn handle_control_payload(
        &mut self,
        payload: &[u8],
        minecraft_version: &str,
        mod_version: &str,
    ) -> Result<Vec<SessionAction>, SessionError> {
        if self.state == VoiceSessionState::Disconnected {
            return Err(SessionError::NotConnected);
        }

        let packet = ControlPacket::decode_clientbound(payload)?;
        let mut actions = Vec::new();
        match packet {
            ControlPacket::PlayerInfoRequest => {
                let response = self.handshake.player_info_response(
                    false,
                    false,
                    minecraft_version,
                    mod_version,
                )?;
                self.state = VoiceSessionState::AwaitingConfig;
                actions.push(SessionAction::SendControlPayload(response));
            }
            ControlPacket::Connection { secret, host, port } => {
                let port = u16::try_from(port).map_err(|_| {
                    SessionError::Protocol(horizon_voice_protocol::DecodeError::InvalidPort(port))
                })?;
                self.endpoint = Some(UdpEndpoint {
                    host: host.clone(),
                    port,
                    secret,
                });
                self.udp_socket_open = false;
                self.udp_ready = false;
                self.refresh_state();
                actions.push(SessionAction::OpenUdp { host, port, secret });
            }
            packet @ ControlPacket::ConfigEnvelope { .. } => {
                self.config = Some(self.handshake.accept_config(packet)?);
                self.refresh_state();
                actions.push(SessionAction::Configured);
            }
            other => actions.push(SessionAction::ControlEvent(other)),
        }
        Ok(actions)
    }

    /// Notify the state machine that the host opened the announced UDP socket.
    /// This is not yet a completed Plasmo Voice connection; the server Ping
    /// handshake must also succeed before mark_udp_connected() is called.
    pub fn mark_udp_socket_open(&mut self) -> Result<(), SessionError> {
        if self.endpoint.is_none() {
            return Err(SessionError::UdpEndpointNotAnnounced);
        }
        self.udp_socket_open = true;
        self.refresh_state();
        Ok(())
    }

    /// Notify the state machine that a valid server Ping was received.
    pub fn mark_udp_connected(&mut self) -> Result<(), SessionError> {
        if self.endpoint.is_none() {
            return Err(SessionError::UdpEndpointNotAnnounced);
        }
        if !self.udp_socket_open {
            return Err(SessionError::UdpSocketNotOpen);
        }
        self.udp_ready = true;
        self.refresh_state();
        Ok(())
    }

    /// Notify the state machine that the UDP transport was lost.
    pub fn mark_udp_disconnected(&mut self) {
        if self.state == VoiceSessionState::Disconnected {
            return;
        }
        self.udp_socket_open = false;
        self.udp_ready = false;
        self.refresh_state();
    }

    /// Encode the serverbound PlayerState update (packet ID 11).
    pub fn player_state_payload(
        &self,
        voice_disabled: bool,
        microphone_muted: bool,
    ) -> Result<Vec<u8>, SessionError> {
        if self.state == VoiceSessionState::Disconnected {
            return Err(SessionError::NotConnected);
        }
        Ok(ControlPacket::encode_player_state(
            voice_disabled,
            microphone_muted,
        ))
    }

    /// Encrypt one Opus frame using the negotiated AES key.
    pub fn encrypt_audio_frame(&self, opus_frame: &[u8]) -> Result<Vec<u8>, SessionError> {
        if self.state != VoiceSessionState::Ready {
            return Err(SessionError::NotReady);
        }
        let config = self.config.as_ref().ok_or(SessionError::NotConnected)?;
        horizon_voice_protocol::encrypt_payload(config.encryption_key(), opus_frame)
            .map_err(SessionError::Crypto)
    }

    /// Decode and decrypt one incoming UDP datagram after checking its session secret.
    pub fn decode_audio_datagram(&self, bytes: &[u8]) -> Result<Datagram, SessionError> {
        if self.state != VoiceSessionState::Ready {
            return Err(SessionError::NotReady);
        }
        let endpoint = self.endpoint.as_ref().ok_or(SessionError::UdpEndpointNotAnnounced)?;
        let mut packet = Datagram::decode(bytes, &endpoint.secret)?;
        if let Some(config) = self.config.as_ref() {
            match &mut packet.packet {
                horizon_voice_protocol::VoicePacket::PlayerAudio { frame, .. }
                | horizon_voice_protocol::VoicePacket::SourceAudio { frame, .. } => {
                    frame.data = horizon_voice_protocol::decrypt_payload(
                        config.encryption_key(),
                        &frame.data,
                    )
                    .map_err(SessionError::Crypto)?;
                }
                horizon_voice_protocol::VoicePacket::Ping { .. }
                | horizon_voice_protocol::VoicePacket::SelfAudioInfo { .. } => {}
            }
        } else {
            return Err(SessionError::NotConnected);
        }
        Ok(packet)
    }

    /// Tear down all negotiated state. Call on Minecraft disconnect or
    /// when the host abandons the voice channel.
    pub fn disconnect(&mut self) {
        self.reset();
        self.state = VoiceSessionState::Disconnected;
    }

    fn reset(&mut self) {
        self.handshake.reset();
        self.endpoint = None;
        self.udp_socket_open = false;
        self.udp_ready = false;
        self.config = None;
    }

    fn refresh_state(&mut self) {
        if self.state == VoiceSessionState::Disconnected {
            return;
        }
        self.state = if self.config.is_some() && self.endpoint.is_some() && self.udp_socket_open && self.udp_ready {
            VoiceSessionState::Ready
        } else if self.config.is_some() {
            VoiceSessionState::AwaitingUdp
        } else if self.endpoint.is_some() || self.handshake.is_waiting_for_config() {
            VoiceSessionState::AwaitingConfig
        } else {
            VoiceSessionState::AwaitingServer
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_action_debug_redacts_connection_secret_and_control_bytes() {
        let action = SessionAction::OpenUdp {
            host: "127.0.0.1".into(),
            port: 25565,
            secret: [0x5a; 16],
        };
        let debug = format!("{action:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains("90, 90, 90"));
        let payload = SessionAction::SendControlPayload(vec![0xaa, 0xbb, 0xcc]);
        let debug = format!("{payload:?}");
        assert!(debug.contains("3 bytes"));
        assert!(!debug.contains("170, 187, 204"));
    }

    #[test]
    fn forwards_config_player_info_permission_updates_to_the_host() {
        let mut session = VoiceSession::new();
        session.begin();

        // ConfigPlayerInfo: packet ID, safe-int permission count, UTF key, boolean.
        let mut payload = vec![4];
        payload.extend_from_slice(&1i32.to_be_bytes());
        payload.extend_from_slice(&[0, 5]);
        payload.extend_from_slice(b"voice");
        payload.push(1);

        let actions = session
            .handle_control_payload(&payload, "26.3", "2.2.2")
            .unwrap();
        assert_eq!(
            actions,
            vec![SessionAction::ControlEvent(ControlPacket::ConfigPlayerInfo {
                permissions: [("voice".to_owned(), true)].into_iter().collect(),
            })]
        );
    }

    #[test]
    fn enforces_session_and_udp_endpoint_lifecycle() {
        let mut session = VoiceSession::new();
        assert_eq!(session.state(), VoiceSessionState::Disconnected);
        assert!(matches!(
            session.handle_control_payload(&[2], "26.3", "2.2.2"),
            Err(SessionError::NotConnected)
        ));

        session.begin();
        assert_eq!(session.state(), VoiceSessionState::AwaitingServer);
        assert!(matches!(
            session.mark_udp_connected(),
            Err(SessionError::UdpEndpointNotAnnounced)
        ));

        // ConnectionPacket: ID, 16-byte secret, Java modified UTF host, u32 port.
        let mut packet = vec![1];
        packet.extend_from_slice(&[0x5a; 16]);
        packet.extend_from_slice(&[0, 9]);
        packet.extend_from_slice(b"127.0.0.1");
        packet.extend_from_slice(&25565u32.to_be_bytes());
        let actions = session.handle_control_payload(&packet, "26.3", "2.2.1").unwrap();
        assert_eq!(
            actions,
            vec![SessionAction::OpenUdp {
                host: "127.0.0.1".into(),
                port: 25565,
                secret: [0x5a; 16],
            }]
        );
        assert_eq!(session.state(), VoiceSessionState::AwaitingConfig);
        assert!(matches!(
            session.mark_udp_connected(),
            Err(SessionError::UdpSocketNotOpen)
        ));
        session.mark_udp_socket_open().unwrap();
        assert_eq!(session.state(), VoiceSessionState::AwaitingConfig);
        session.mark_udp_connected().unwrap();
        assert_eq!(session.state(), VoiceSessionState::AwaitingConfig);

        session.mark_udp_disconnected();
        assert_eq!(session.state(), VoiceSessionState::AwaitingConfig);
        session.disconnect();
        session.mark_udp_disconnected();
        assert_eq!(session.state(), VoiceSessionState::Disconnected);
    }

    #[test]
    fn encodes_voice_state_only_while_session_is_active() {
        let mut session = VoiceSession::new();
        assert!(matches!(
            session.player_state_payload(false, false),
            Err(SessionError::NotConnected)
        ));
        session.begin();
        assert_eq!(session.player_state_payload(false, true).unwrap(), [11, 0, 1]);
        assert!(matches!(
            session.encrypt_audio_frame(&[1, 2, 3]),
            Err(SessionError::NotReady)
        ));
        assert!(matches!(
            session.decode_audio_datagram(&[0; 32]),
            Err(SessionError::NotReady)
        ));
    }
}
