//! Horizon native-mod adapter for Plasmo Voice 2.2.x.
//!
//! This adapter runs the portable control/session and receive-audio runtime
//! over Horizon's mod-scoped UDP and PCM output APIs. Microphone capture is
//! intentionally disabled because the pinned SDK has no capture backend.

use horizon_voice_protocol::{
    ControlPacket, Datagram, Header, PacketKind, VoicePacket, CONTROL_CHANNEL,
};
use horizon_voice_audio::AudioFormat;
use horizon_voice_runtime::{VoiceAudioRouter, VoicePlayout};
use horizon_voice_session::{SessionAction, VoiceSession, VoiceSessionState};

use mod_api::client::widgets::{Button, Outcome, WidgetId, Widgets};
use mod_api::{
    self, ClientHost, ClientPacketEvent, ClientTickPreEvent, Flow, GuiRenderPostEvent, Hooks,
    InputKeyEvent, KeyAction, MouseButtonPreEvent, RegistrationContext, Registrar,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent, ScreenRenderPostEvent,
    ServerboundPlayPacket, SoundSource, StreamPlacement, StreamSpec, Text, UdpDatagramSocket,
};
use horizon_voice_protocol::{VoiceSourceExtra, VoiceSourceInfo};
use std::net::SocketAddr;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

const PANEL_ID: &str = "plasmo_voice";
const PLASMO_VERSION: &str = "2.2.1";
const UDP_PROBE_INTERVAL_MS: i64 = 1_000;
const UDP_SOFT_TIMEOUT_MS: i64 = 7_000;
const UDP_HARD_TIMEOUT_MS: i64 = 30_000;
const AUDIO_FRAME_INTERVAL_MS: i64 = 20;

fn lock_recover<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn minecraft_server_host(host: &dyn ClientHost) -> Option<String> {
    let address = host.client_session().client_server()?.address?;
    let address = address.trim();
    if address.is_empty() {
        return None;
    }

    if let Ok(socket) = address.parse::<SocketAddr>() {
        return Some(socket.ip().to_string());
    }
    if let Ok(ip) = address.parse::<std::net::IpAddr>() {
        return Some(ip.to_string());
    }

    if let Some(rest) = address.strip_prefix('[') {
        if let Some((host, _port)) = rest.split_once("]:") {
            return Some(host.to_owned());
        }
        return None;
    }

    match address.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && port.parse::<u16>().is_ok() => {
            Some(host.to_owned())
        }
        _ => Some(address.to_owned()),
    }
}

fn resolved_voice_host(announced_host: &str, fallback: Option<&str>) -> Option<String> {
    let unspecified = announced_host.trim().is_empty()
        || announced_host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_unspecified());
    if unspecified {
        fallback.map(str::to_owned)
    } else {
        Some(announced_host.to_owned())
    }
}

fn source_world_position(
    host: &dyn ClientHost,
    source: &VoiceSourceInfo,
) -> Option<[f64; 3]> {
    match &source.extra {
        VoiceSourceExtra::Static { position, .. } => Some(*position),
        // The published ClientHost SDK currently does not expose the entity
        // position/UUID lookup methods to this native client adapter. Keep these
        // sources non-positional until that client-side API is available.
        VoiceSourceExtra::Entity { .. } | VoiceSourceExtra::Player(_) => None,
        VoiceSourceExtra::Direct {
            relative_position: Some(relative),
            camera_relative: true,
            ..
        } => {
            let camera = host.camera()?;
            let yaw = (camera.yaw as f64).to_radians();
            let pitch = (camera.pitch as f64).to_radians();
            let forward = [
                -yaw.sin() * pitch.cos(),
                -pitch.sin(),
                yaw.cos() * pitch.cos(),
            ];
            let right = [yaw.cos(), 0.0, yaw.sin()];
            let up = [
                -yaw.sin() * pitch.sin(),
                pitch.cos(),
                yaw.cos() * pitch.sin(),
            ];
            Some([
                camera.position[0] + right[0] * relative[0] + up[0] * relative[1] + forward[0] * relative[2],
                camera.position[1] + right[1] * relative[0] + up[1] * relative[1] + forward[1] * relative[2],
                camera.position[2] + right[2] * relative[0] + up[2] * relative[1] + forward[2] * relative[2],
            ])
        }
        // A non-camera-relative Direct source has no source origin in this
        // metadata structure. Do not misinterpret the offset as world-space.
        VoiceSourceExtra::Direct {
            relative_position: Some(_),
            camera_relative: false,
            ..
        }
        | VoiceSourceExtra::Direct { relative_position: None, .. } => None,
    }
}

fn source_owned_by(source: &VoiceSourceInfo, player_id: &[u8; 16]) -> bool {
    match &source.extra {
        VoiceSourceExtra::Player(player) => &player.uuid == player_id,
        VoiceSourceExtra::Direct { sender: Some(profile), .. } => &profile.uuid == player_id,
        _ => false,
    }
}

fn spatial_placement(
    host: &dyn ClientHost,
    source: &VoiceSourceInfo,
    activation_distance: f32,
) -> Option<[f64; 3]> {
    let position = source_world_position(host, source)?;
    if !position.iter().all(|coordinate| coordinate.is_finite()) {
        return None;
    }
    let camera = host.camera()?;
    if !camera.position.iter().all(|coordinate| coordinate.is_finite()) {
        return None;
    }
    let distance_squared = position.iter().zip(camera.position.iter())
        .map(|(source, listener)| (source - listener).powi(2))
        .sum::<f64>();
    if !distance_squared.is_finite() || distance_squared.sqrt() > activation_distance as f64 {
        return None;
    }
    Some(position)
}

struct VoicePanel {
    size: [f32; 2],
    widgets: Widgets,
    toggle_voice: WidgetId,
    toggle_deafen: WidgetId,
    close: WidgetId,
}

impl VoicePanel {
    fn new(width: f32, height: f32, panel_top: f32) -> Self {
        let left = (width / 2.0 - 116.0).max(8.0);
        let mut widgets = Widgets::new();
        let toggle_voice = widgets.add_button(Button::new(
            [left + 8.0, panel_top + 174.0, 104.0, 20.0],
            Text::literal("Toggle Voice"),
        ));
        let toggle_deafen = widgets.add_button(Button::new(
            [left + 120.0, panel_top + 174.0, 104.0, 20.0],
            Text::literal("Toggle Deafen"),
        ));
        let close = widgets.add_button(Button::new(
            [left + 84.0, panel_top + 198.0, 64.0, 18.0],
            Text::literal("Close"),
        ));
        Self { size: [width, height], widgets, toggle_voice, toggle_deafen, close }
    }
}

struct ActiveAudioStream {
    channels: u8,
    sample_rate: u32,
    placement: Option<[f64; 3]>,
    stream: Arc<dyn mod_api::AudioStreamSource>,
}

struct VoiceClientState {
    session: VoiceSession,
    audio: VoiceAudioRouter,
    udp_socket: Option<Arc<dyn UdpDatagramSocket>>,
    udp_confirmed: bool,
    last_keep_alive_ms: Option<i64>,
    last_socket_open_attempt_ms: Option<i64>,
    last_probe_ms: Option<i64>,
    last_playout_ms: Option<i64>,
    streams: HashMap<[u8; 16], ActiveAudioStream>,
    stream_errors: HashSet<[u8; 16]>,
    pending_control_payloads: VecDeque<Vec<u8>>,
    last_error: Option<String>,
    keep_alives: usize,
    receive_enabled: bool,
    deafened: bool,
}

impl Default for VoiceClientState {
    fn default() -> Self {
        Self {
            session: VoiceSession::new(),
            audio: VoiceAudioRouter::default(),
            udp_socket: None,
            udp_confirmed: false,
            last_keep_alive_ms: None,
            last_socket_open_attempt_ms: None,
            last_probe_ms: None,
            last_playout_ms: None,
            streams: HashMap::new(),
            stream_errors: HashSet::new(),
            pending_control_payloads: VecDeque::new(),
            last_error: None,
            keep_alives: 0,
            receive_enabled: true,
            deafened: false,
        }
    }
}

impl VoiceClientState {
    fn reset(&mut self) {
        if let Some(socket) = self.udp_socket.take() {
            socket.close();
        }
        for (_, stream) in self.streams.drain() {
            stream.stream.stop();
        }
        self.stream_errors.clear();
        self.pending_control_payloads.clear();
        self.audio.clear();
        self.session.disconnect();
        self.udp_confirmed = false;
        self.last_keep_alive_ms = None;
        self.last_socket_open_attempt_ms = None;
        self.last_probe_ms = None;
        self.last_playout_ms = None;
        self.last_error = None;
        self.keep_alives = 0;
        self.receive_enabled = true;
        self.deafened = false;
    }

    fn set_error(&mut self, message: impl Into<String>) {
        self.last_error = Some(message.into());
    }
}

#[derive(Default)]
struct PlasmoVoiceMod {
    panel: Mutex<Option<VoicePanel>>,
    close_requested: AtomicBool,
    hud_button_rect: Mutex<[f32; 4]>,
    voice: Mutex<VoiceClientState>,
    custom_payloads_received: AtomicUsize,
    plasmo_payloads_received: AtomicUsize,
    udp_datagrams_received: AtomicUsize,
    udp_datagrams_rejected: AtomicUsize,
    audio_frames_played: AtomicUsize,
    load_logged: AtomicBool,
    hud_logged: AtomicBool,
    tick_logged: AtomicBool,
    packet_logged: AtomicBool,
    screen_logged: AtomicBool,
}

impl PlasmoVoiceMod {
    fn handle_outcome(&self, outcome: Outcome, panel: &VoicePanel) {
        if let Outcome::Pressed(id) = outcome {
            if id == panel.close {
                self.close_requested.store(true, Ordering::Relaxed);
            } else if id == panel.toggle_voice || id == panel.toggle_deafen {
                let mut voice = lock_recover(&self.voice);
                if id == panel.toggle_voice {
                    voice.receive_enabled = !voice.receive_enabled;
                } else {
                    let deafened = !voice.deafened;
                    if let Err(error) = voice.audio.set_deafened(deafened) {
                        voice.set_error(format!("cannot update deafen state: {error}"));
                        return;
                    }
                    voice.deafened = deafened;
                }
                // Stop buffered PCM immediately. The router also flushes its
                // jitter queues and resets decoder state on deafen.
                for (_, stream) in voice.streams.drain() {
                    stream.stream.stop();
                }
                voice.stream_errors.clear();
            }
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

/// Encode the vanilla custom-payload body: identifier string followed by payload bytes.
fn serverbound_custom_payload_body(channel: &str, payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(channel.len() + payload.len() + 5);
    let mut remaining = channel.len() as u32;
    while remaining & !0x7f != 0 {
        body.push(((remaining & 0x7f) as u8) | 0x80);
        remaining >>= 7;
    }
    body.push(remaining as u8);
    body.extend_from_slice(channel.as_bytes());
    body.extend_from_slice(payload);
    body
}

fn send_control_payload(host: &mut dyn ClientHost, payload: Vec<u8>) -> Result<(), String> {
    let channel = mod_api::Identifier::parse(CONTROL_CHANNEL)
        .map_err(|error| format!("invalid Plasmo control channel: {error}"))?;
    let packet = ServerboundPlayPacket::new(
        mod_api::Identifier::parse("minecraft:custom_payload")
            .map_err(|error| format!("invalid custom-payload packet id: {error}"))?,
        serverbound_custom_payload_body(&channel.to_string(), &payload),
    );
    host.send_packet(packet)
        .map_err(|error| format!("cannot send Plasmo control packet: {error:?}"))
}

fn udp_destination(host: &str, port: u16) -> String {
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn ping_datagram(secret: [u8; 16], now: i64, server: Option<(String, u16)>) -> Datagram {
    Datagram {
        header: Header {
            kind: PacketKind::Ping,
            secret,
            timestamp_ms: now,
        },
        packet: VoicePacket::Ping {
            time_ms: now,
            server,
        },
    }
}

fn pcm_f32_to_i16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|sample| {
            let clamped = sample.clamp(-1.0, 1.0);
            (clamped * 32_767.0).round() as i16
        })
        .collect()
}

impl PlasmoVoiceMod {
    fn handle_control_packet(&self, packet: ControlPacket, timestamp_ms: i64) {
        let mut voice = lock_recover(&self.voice);

        // Replace a stale output stream immediately when SourceInfo changes its
        // channel layout. The portable router independently resets its decoder
        // and jitter queue for codec/channel changes.
        let source_update = match &packet {
            ControlPacket::SourceInfo(source) => Some((source.id, u8::from(source.stereo) + 1)),
            ControlPacket::SelfSourceInfo { source_info, .. } => {
                Some((source_info.id, u8::from(source_info.stereo) + 1))
            }
            _ => None,
        };
        if let Some((source_id, channels)) = source_update {
            if voice.streams.get(&source_id).is_some_and(|stream| stream.channels != channels) {
                if let Some(stream) = voice.streams.remove(&source_id) {
                    stream.stream.stop();
                }
            }
            voice.stream_errors.remove(&source_id);
        }

        if let Err(error) = voice.audio.apply_control_packet(&packet, timestamp_ms) {
            voice.set_error(format!("control event rejected: {error}"));
            return;
        }

        // Remove output streams in the same control-packet turn as the router
        // removes their source metadata, avoiding a stale PCM tail after a
        // player disconnect or a source-line removal.
        let removed_sources = match &packet {
            ControlPacket::PlayerDisconnect(player_id) => {
                voice.streams.keys().filter_map(|source_id| {
                    let info = voice.audio.source_info(source_id)?;
                    source_owned_by(&info, player_id).then_some(*source_id)
                }).collect::<Vec<_>>()
            }
            ControlPacket::SourceLineUnregister(line_id) => {
                voice.streams.keys().filter_map(|source_id| {
                    let info = voice.audio.source_info(source_id)?;
                    (info.line_id == *line_id).then_some(*source_id)
                }).collect::<Vec<_>>()
            }
            ControlPacket::SourceLinePlayerRemove { line_id, player_id } => {
                voice.streams.keys().filter_map(|source_id| {
                    let info = voice.audio.source_info(source_id)?;
                    (info.line_id == *line_id && source_owned_by(&info, player_id))
                        .then_some(*source_id)
                }).collect::<Vec<_>>()
            }
            _ => Vec::new(),
        };
        for source_id in removed_sources {
            if let Some(stream) = voice.streams.remove(&source_id) {
                stream.stream.stop();
            }
            voice.stream_errors.remove(&source_id);
        }
    }

    fn handle_udp_datagram(&self, source: String, bytes: Vec<u8>, timestamp_ms: i64) {
        let mut voice = lock_recover(&self.voice);
        let Some((_, _, secret)) = voice.session.udp_endpoint() else {
            self.udp_datagrams_rejected.fetch_add(1, Ordering::Relaxed);
            return;
        };

        // Decode once before decrypting so clientbound direction and the
        // per-connection secret are checked before any audio enters the router.
        let received = match Datagram::decode_clientbound(&bytes, secret) {
            Ok(packet) => packet,
            Err(error) => {
                self.udp_datagrams_rejected.fetch_add(1, Ordering::Relaxed);
                voice.set_error(format!("UDP packet rejected: {error}"));
                return;
            }
        };

        if matches!(received.packet, VoicePacket::Ping { .. }) {
            if let Some(socket) = voice.udp_socket.as_ref() {
                let reply = ping_datagram(*secret, timestamp_ms, None);
                match reply.encode() {
                    Ok(encoded) => {
                        if let Err(error) = socket.send_to(&source, &encoded) {
                            voice.set_error(format!("UDP keep-alive reply failed: {error:?}"));
                        }
                    }
                    Err(error) => voice.set_error(format!("UDP keep-alive encode failed: {error}")),
                }
            }
            if !voice.udp_confirmed {
                match voice.session.mark_udp_connected() {
                    Ok(()) => voice.udp_confirmed = true,
                    Err(error) => voice.set_error(format!("UDP handshake failed: {error}")),
                }
            } else {
                voice.keep_alives = voice.keep_alives.saturating_add(1);
            }
            voice.last_keep_alive_ms = Some(timestamp_ms);
            return;
        }

        if voice.session.state() != VoiceSessionState::Ready {
            self.udp_datagrams_rejected.fetch_add(1, Ordering::Relaxed);
            return;
        }

        match voice.session.decode_audio_datagram(&bytes) {
            Ok(packet) => {
                if let Err(error) = voice.audio.push_datagram(&packet, timestamp_ms) {
                    voice.set_error(format!("voice audio packet rejected: {error}"));
                }
                for source_id in voice.audio.take_source_info_requests(timestamp_ms) {
                    voice.pending_control_payloads
                        .push_back(ControlPacket::encode_source_info_request(&source_id));
                }
            }
            Err(error) => {
                self.udp_datagrams_rejected.fetch_add(1, Ordering::Relaxed);
                voice.set_error(format!("voice audio decrypt failed: {error}"));
            }
        }
    }

    fn open_udp_socket_if_needed(&self, host: &mut dyn ClientHost, timestamp_ms: i64) {
        let mut voice = lock_recover(&self.voice);
        if voice.session.udp_endpoint().is_none() || voice.udp_socket.is_some() {
            return;
        }
        if voice.last_socket_open_attempt_ms.is_some_and(|last| {
            timestamp_ms.saturating_sub(last) < UDP_PROBE_INTERVAL_MS
        }) {
            return;
        }
        // Throttle failures: an unavailable Horizon socket must not be retried
        // on every game tick (20+ attempts per second).
        voice.last_socket_open_attempt_ms = Some(timestamp_ms);

        match host.open_udp_socket() {
            Ok(socket) => {
                if let Err(error) = voice.session.mark_udp_socket_open() {
                    socket.close();
                    voice.set_error(format!("UDP socket state transition failed: {error}"));
                    return;
                }
                voice.udp_socket = Some(socket);
                voice.udp_confirmed = false;
                voice.last_keep_alive_ms = None;
                voice.last_probe_ms = None;
                voice.last_playout_ms = Some(timestamp_ms);
                voice.last_error = None;
            }
            Err(error) => voice.set_error(format!("Horizon UDP socket unavailable: {error:?}")),
        }
    }

    fn tick_udp(&self, timestamp_ms: i64, fallback_host: Option<&str>) {
        let mut voice = lock_recover(&self.voice);
        let Some(socket) = voice.udp_socket.as_ref().cloned() else {
            return;
        };
        if socket.is_closed() {
            voice.udp_socket.take();
            voice.session.mark_udp_disconnected();
            voice.udp_confirmed = false;
            voice.last_keep_alive_ms = None;
            voice.last_probe_ms = None;
            voice.last_playout_ms = None;
            for (_, stream) in voice.streams.drain() {
                stream.stream.stop();
            }
            voice.stream_errors.clear();
            if let Err(error) = voice.audio.reset_streams() {
                voice.set_error(format!("audio router reset after UDP loss failed: {error}"));
            }
            return;
        }

        if voice.udp_confirmed
            && voice.last_keep_alive_ms.is_some_and(|last| {
                timestamp_ms.saturating_sub(last) > UDP_HARD_TIMEOUT_MS
            })
        {
            voice.udp_confirmed = false;
            voice.last_keep_alive_ms = None;
            voice.last_probe_ms = None;
            voice.session.mark_udp_disconnected();
            if let Some(socket) = voice.udp_socket.take() {
                socket.close();
            }
            for (_, stream) in voice.streams.drain() {
                stream.stream.stop();
            }
            voice.stream_errors.clear();
            if let Err(error) = voice.audio.reset_streams() {
                voice.set_error(format!("audio reset after UDP timeout failed: {error}"));
            }
            voice.set_error("UDP keep-alive timed out; reopening socket");
            return;
        }

        if !voice.udp_confirmed
            && voice.last_probe_ms.is_none_or(|last| timestamp_ms.saturating_sub(last) >= UDP_PROBE_INTERVAL_MS)
        {
            if let Some((announced_host, port, secret)) = voice.session.udp_endpoint()
                .map(|(host, port, secret)| (host.to_owned(), port, *secret))
            {
                let Some(server_host) = resolved_voice_host(&announced_host, fallback_host) else {
                    voice.set_error(
                        "Plasmo Voice announced 0.0.0.0 but Horizon did not expose the Minecraft server address",
                    );
                    return;
                };
                let probe = ping_datagram(secret, timestamp_ms, Some((server_host.clone(), port)));
                match probe.encode() {
                    Ok(bytes) => {
                        let destination = udp_destination(&server_host, port);
                        voice.last_probe_ms = Some(timestamp_ms);
                        if let Err(error) = socket.send_to(&destination, &bytes) {
                            voice.set_error(format!("UDP probe failed: {error:?}"));
                        }
                    }
                    Err(error) => voice.set_error(format!("UDP probe encode failed: {error}")),
                }
            }
        }

        let datagrams = socket.poll();
        if !datagrams.is_empty() {
            self.udp_datagrams_received.fetch_add(datagrams.len(), Ordering::Relaxed);
        }
        let received = datagrams
            .into_iter()
            .map(|datagram| (datagram.source, datagram.bytes))
            .collect::<Vec<_>>();
        drop(voice);

        for (source, bytes) in received {
            self.handle_udp_datagram(source, bytes, timestamp_ms);
        }
    }

    fn tick_playout(&self, host: &mut dyn ClientHost, timestamp_ms: i64) {
        let mut voice = lock_recover(&self.voice);
        if voice.session.state() != VoiceSessionState::Ready {
            return;
        }

        // Keep the frame clock in a local copy. Holding a mutable borrow of
        // last_playout_ms while routing frames would borrow all of VoiceClientState
        // through the MutexGuard and prevent the router/stream fields from updating.
        let mut next_playout = voice.last_playout_ms.unwrap_or(timestamp_ms);
        let mut slots = 0usize;
        while timestamp_ms.saturating_sub(next_playout) >= AUDIO_FRAME_INTERVAL_MS
            && slots < 4
        {
            next_playout = next_playout.saturating_add(AUDIO_FRAME_INTERVAL_MS);
            slots += 1;

            let source_ids = voice.audio.source_ids().copied().collect::<Vec<_>>();
            for source_id in source_ids {
                match voice.audio.next_playout_at(&source_id, next_playout) {
                    Ok(Some(VoicePlayout::Frame(frame))) => {
                        if !voice.receive_enabled || voice.deafened {
                            continue;
                        }
                        let channels = frame.channels.max(1);
                        let sample_rate = frame.sample_rate;
                        let source_info = voice.audio.source_info(&source_id);
                        let placement = source_info.as_ref()
                            .and_then(|source| spatial_placement(host, source, 48.0));
                        let replace_stream = voice.streams.get(&source_id).is_some_and(|stream| {
                            stream.channels != channels || stream.sample_rate != sample_rate
                        });
                        if replace_stream {
                            if let Some(stream) = voice.streams.remove(&source_id) {
                                stream.stream.stop();
                            }
                            voice.stream_errors.remove(&source_id);
                        }
                        if !voice.streams.contains_key(&source_id)
                            && !voice.stream_errors.contains(&source_id)
                        {
                            let mut spec = StreamSpec::new(
                                sample_rate,
                                channels as u16,
                                SoundSource::Voice,
                            )
                            .with_prebuffer_ms(60);
                            if let Some(position) = placement {
                                spec = spec.with_placement(StreamPlacement::At {
                                    position,
                                    range: 48.0,
                                });
                            }
                            match host.open_audio_stream(&spec) {
                                Ok(stream) => {
                                    voice.streams.insert(
                                        source_id,
                                        ActiveAudioStream { channels, sample_rate, placement, stream },
                                    );
                                }
                                Err(error) => {
                                    voice.stream_errors.insert(source_id);
                                    voice.set_error(format!("cannot open voice output stream: {error:?}"));
                                }
                            }
                        }

                        if let Some(stream) = voice.streams.get_mut(&source_id) {
                            if stream.placement != placement {
                                let next_placement = match placement {
                                    Some(position) => StreamPlacement::At { position, range: 48.0 },
                                    None => StreamPlacement::Flat,
                                };
                                if stream.stream.set_placement(next_placement) {
                                    stream.placement = placement;
                                }
                            }
                            let samples = pcm_f32_to_i16(&frame.pcm);
                            let frames_accepted = stream.stream.push(&samples);
                            if frames_accepted == 0 && !samples.is_empty() {
                                voice.set_error("voice output stream rejected PCM samples");
                            } else {
                                self.audio_frames_played.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                    }
                    Ok(Some(VoicePlayout::Ended { source_id })) => {
                        if let Some(stream) = voice.streams.remove(&source_id) {
                            stream.stream.stop();
                        }
                        voice.stream_errors.remove(&source_id);
                        // SourceAudioEnd is terminal for this source instance.
                        // Remove decoder, jitter, pending metadata and mute state.
                        voice.audio.remove_source(&source_id);
                    }
                    Ok(None) => {}
                    Err(error) => voice.set_error(format!("voice playout failed: {error}")),
                }
            }
        }

        voice.last_playout_ms = Some(next_playout);
        let active_sources = voice.audio.source_ids().copied().collect::<HashSet<_>>();
        let stale_streams = voice.streams.keys()
            .filter(|source_id| !active_sources.contains(*source_id))
            .copied()
            .collect::<Vec<_>>();
        for source_id in stale_streams {
            if let Some(stream) = voice.streams.remove(&source_id) {
                stream.stream.stop();
            }
            voice.stream_errors.remove(&source_id);
        }
    }
}

#[mod_api::horizon_mod]
impl Hooks for PlasmoVoiceMod {
    /// This client adapter observes Plasmo packets with the client_packet hook.
    /// It sends replies as vanilla custom-payload play packets; the raw registrar
    /// is a server-side facility and is not used for client-originated sends.
    fn register(&self, _: &mut dyn Registrar, _: &RegistrationContext) {
        log::info!(
            target: "plasmo_voice::diagnostics",
            "PVHMOD_DIAG LOAD mod=plasmo_voice version={} marker=PVHMOD-2027-01",
            env!("CARGO_PKG_VERSION")
        );
    }

    fn gui_render_post(&self, host: &dyn ClientHost, event: &mut GuiRenderPostEvent<'_>) {
        if !self.hud_logged.swap(true, Ordering::Relaxed) {
            log::info!(
                target: "plasmo_voice::diagnostics",
                "PVHMOD_DIAG HUD_HOOK playing={} gui_hidden={}",
                host.playing(),
                event.gui_hidden
            );
        }
        if !host.playing() || event.gui_hidden {
            *lock_recover(&self.hud_button_rect) = [0.0; 4];
            return;
        }

        let [width, _height] = event.batch.size();
        let x = (width - 112.0).max(8.0);
        // Keep clear of the top-right FPS overlay used by common mobile HUD layouts.
        // On iOS the old y=12 position was covered by the FPS panel, making Voice invisible.
        let y = 96.0;
        *lock_recover(&self.hud_button_rect) = [x, y, 104.0, 24.0];
        event.batch.fill([x, y, 104.0, 24.0], 0xD91A2030);
        event.batch.fill([x, y, 3.0, 24.0], 0xFF65D7A0);
        event.batch.text("VOICE", [x + 12.0, y + 5.0], 0xFFFFFFFF, true);
        event.batch.text("TAP", [x + 70.0, y + 6.0], 0xFFB8C4D8, false);
    }

    fn mouse_button_pre(
        &self,
        host: &mut dyn ClientHost,
        event: &mut MouseButtonPreEvent,
    ) -> Flow {
        if !event.pressed || event.button != 0 || !host.playing() {
            return Flow::Continue;
        }

        let [x, y] = host.cursor();
        let [left, top, width, height] = *lock_recover(&self.hud_button_rect);
        if (left..=left + width).contains(&x) && (top..=top + height).contains(&y) {
            *lock_recover(&self.panel) = None;
            host.mod_screen_open(PANEL_ID);
            return Flow::Cancel;
        }
        Flow::Continue
    }

    fn input_key(&self, host: &mut dyn ClientHost, event: &mut InputKeyEvent<'_>) {
        if event.action == KeyAction::Press && event.key == "key.keyboard.f8" && host.playing() {
            *lock_recover(&self.panel) = None;
            host.mod_screen_open(PANEL_ID);
        }
    }

    /// The hook exposes raw custom-payload bytes before vanilla handles the play packet.
    fn client_packet(&self, host: &mut dyn ClientHost, event: &mut ClientPacketEvent<'_>) {
        if !self.packet_logged.swap(true, Ordering::Relaxed) {
            log::info!(target: "plasmo_voice::diagnostics", "PVHMOD_DIAG CLIENT_PACKET_HOOK first_packet=true");
        }
        let Some(payload) = event.packet.custom_payload.as_ref() else {
            return;
        };
        self.custom_payloads_received.fetch_add(1, Ordering::Relaxed);
        if payload.channel != CONTROL_CHANNEL {
            return;
        }
        if self.plasmo_payloads_received.fetch_add(1, Ordering::Relaxed) == 0 {
            log::info!(target: "plasmo_voice::diagnostics", "PVHMOD_DIAG PLASMO_CHANNEL_SEEN channel={}", CONTROL_CHANNEL);
        }

        let timestamp_ms = now_ms();
        let actions = {
            let mut voice = lock_recover(&self.voice);
            if voice.session.state() == VoiceSessionState::Disconnected {
                voice.session.begin();
                voice.last_error = None;
            }
            match voice.session.handle_control_payload(
                &payload.data,
                host.game_version(),
                PLASMO_VERSION,
            ) {
                Ok(actions) => actions,
                Err(error) => {
                    voice.set_error(format!("control packet rejected: {error}"));
                    return;
                }
            }
        };

        for action in actions {
            match action {
                SessionAction::SendControlPayload(bytes) => {
                    if let Err(error) = send_control_payload(host, bytes) {
                        lock_recover(&self.voice).set_error(error);
                    }
                }
                SessionAction::OpenUdp { .. } => {
                    let mut voice = lock_recover(&self.voice);
                    if let Some(socket) = voice.udp_socket.take() {
                        socket.close();
                    }
                    for (_, stream) in voice.streams.drain() {
                        stream.stream.stop();
                    }
                    voice.stream_errors.clear();
                    voice.audio.clear();
                    if let Some(sample_rate) = voice.session.negotiated_config()
                        .map(|config| config.sample_rate)
                    {
                        match AudioFormat::new(sample_rate) {
                            Ok(format) => {
                                if let Err(error) = voice.audio.set_audio_format(format) {
                                    voice.set_error(format!("voice audio format reset failed: {error}"));
                                }
                            }
                            Err(error) => {
                                voice.set_error(format!("invalid negotiated voice format: {error}"));
                            }
                        }
                    }
                    voice.udp_confirmed = false;
                    voice.last_keep_alive_ms = None;
                    voice.last_socket_open_attempt_ms = None;
                    voice.last_probe_ms = None;
                    voice.last_playout_ms = Some(timestamp_ms);
                }
                SessionAction::Configured => {
                    let mut voice = lock_recover(&self.voice);
                    let sample_rate = voice.session.negotiated_config()
                        .map(|config| config.sample_rate);
                    match sample_rate.and_then(|rate| AudioFormat::new(rate).ok()) {
                        Some(format) => {
                            if let Err(error) = voice.audio.set_audio_format(format) {
                                voice.set_error(format!("negotiated audio format rejected: {error}"));
                            } else {
                                for (_, stream) in voice.streams.drain() {
                                    stream.stream.stop();
                                }
                                voice.stream_errors.clear();
                            }
                        }
                        None => voice.set_error("server did not negotiate a supported voice sample rate"),
                    }
                }
                SessionAction::ControlEvent(packet) => {
                    self.handle_control_packet(packet, timestamp_ms);
                }
            }
        }
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        if !self.tick_logged.swap(true, Ordering::Relaxed) {
            log::info!(
                target: "plasmo_voice::diagnostics",
                "PVHMOD_DIAG CLIENT_TICK_HOOK server_connected={}",
                host.server_connection_type().is_some()
            );
        }
        if self.close_requested.swap(false, Ordering::Relaxed) {
            host.mod_screen_close(PANEL_ID);
        }

        let timestamp_ms = now_ms();
        if host.server_connection_type().is_none() {
            let mut voice = lock_recover(&self.voice);
            if voice.session.state() != VoiceSessionState::Disconnected
                || voice.udp_socket.is_some()
                || !voice.streams.is_empty()
            {
                voice.reset();
            }
            return;
        }

        {
            let mut voice = lock_recover(&self.voice);
            if voice.session.state() == VoiceSessionState::Disconnected {
                voice.session.begin();
                voice.last_playout_ms = Some(timestamp_ms);
            }
        }

        self.open_udp_socket_if_needed(host, timestamp_ms);
        let fallback_host = minecraft_server_host(host);
        self.tick_udp(timestamp_ms, fallback_host.as_deref());

        let pending_control = {
            let mut voice = lock_recover(&self.voice);
            voice.pending_control_payloads.drain(..).collect::<Vec<_>>()
        };
        for payload in pending_control {
            if let Err(error) = send_control_payload(host, payload) {
                lock_recover(&self.voice).set_error(error);
            }
        }

        self.tick_playout(host, timestamp_ms);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if !self.screen_logged.swap(true, Ordering::Relaxed) {
            log::info!(
                target: "plasmo_voice::diagnostics",
                "PVHMOD_DIAG SCREEN_RENDER_HOOK screen={:?}",
                host.mod_screen()
            );
        }
        if host.mod_screen() != Some(PANEL_ID) {
            return;
        }

        let [width, height] = event.draw.size();
        let panel_left = (width / 2.0 - 116.0).max(8.0);
        let panel_top = (height / 2.0 - 110.0).max(8.0);

        event.draw.fill([0.0, 0.0, width, height], 0x70000000);
        event.draw.fill([panel_left, panel_top, 232.0, 220.0], 0xF0182030);
        event.draw.fill([panel_left, panel_top, 232.0, 3.0], 0xFF65D7A0);
        event.draw.text("PLASMO VOICE", [panel_left + 14.0, panel_top + 14.0], 0xFFFFFFFF, true);
        event.draw.text(
            "Receive-only native integration",
            [panel_left + 14.0, panel_top + 36.0],
            0xFFB8C4D8,
            false,
        );

        let mut panel = lock_recover(&self.panel);
        if panel.as_ref().map_or(true, |current| current.size != [width, height]) {
            *panel = Some(VoicePanel::new(width, height, panel_top));
        }
        let Some(panel) = panel.as_mut() else {
            return;
        };

        let voice = lock_recover(&self.voice);
        event.draw.text(
            "Microphone: unavailable (SDK backend missing)",
            [panel_left + 14.0, panel_top + 58.0],
            0xFFFFC080,
            false,
        );
        event.draw.text(
            &format!("Session: {:?}", voice.session.state()),
            [panel_left + 14.0, panel_top + 74.0],
            0xFFB8C4D8,
            false,
        );
        let udp_status = if voice.udp_socket.is_some()
            && voice.udp_confirmed
            && voice.last_keep_alive_ms.is_some_and(|last| {
                now_ms().saturating_sub(last) > UDP_SOFT_TIMEOUT_MS
            })
        {
            "UDP: degraded (keep-alive delayed)".to_owned()
        } else if voice.udp_socket.is_some() && voice.udp_confirmed {
            "UDP: authenticated".to_owned()
        } else if voice.udp_socket.is_some() {
            "UDP: probing server...".to_owned()
        } else if voice.session.udp_endpoint().is_some() {
            "UDP: opening socket...".to_owned()
        } else {
            "UDP: waiting for Plasmo endpoint".to_owned()
        };
        event.draw.text(&udp_status, [panel_left + 14.0, panel_top + 90.0], 0xFFB8C4D8, false);
        event.draw.text(
            &format!("Audio streams: {}", voice.streams.len()),
            [panel_left + 14.0, panel_top + 106.0],
            0xFFB8C4D8,
            false,
        );
        event.draw.text(
            &format!(
                "Control {} | UDP {} | Dropped {} | Played {} | Keepalive {}",
                self.plasmo_payloads_received.load(Ordering::Relaxed),
                self.udp_datagrams_received.load(Ordering::Relaxed),
                self.udp_datagrams_rejected.load(Ordering::Relaxed),
                self.audio_frames_played.load(Ordering::Relaxed),
                voice.keep_alives,
            ),
            [panel_left + 14.0, panel_top + 122.0],
            0xFFB8C4D8,
            false,
        );
        event.draw.text(
            &format!("Voice receive: {}", if voice.receive_enabled { "ON" } else { "OFF" }),
            [panel_left + 14.0, panel_top + 138.0],
            if voice.receive_enabled { 0xFF65D7A0 } else { 0xFFFF9C80 },
            false,
        );
        event.draw.text(
            &format!("Deafen: {}", if voice.deafened { "ON" } else { "OFF" }),
            [panel_left + 14.0, panel_top + 154.0],
            if voice.deafened { 0xFFFFC080 } else { 0xFFB8C4D8 },
            false,
        );
        if let Some(error) = voice.last_error.as_ref() {
            event.draw.text(
                &error.chars().take(31).collect::<String>(),
                [panel_left + 14.0, panel_top + 170.0],
                0xFFFF9C80,
                false,
            );
        }
        let _ = panel.widgets.draw(&mut *event.draw, host, event.screen.mouse);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(PANEL_ID) {
            return Flow::Continue;
        }

        let (at, button, modifiers) = (event.screen.mouse, event.button, event.modifiers);
        let mut panel = lock_recover(&self.panel);
        let Some(panel) = panel.as_mut() else {
            return Flow::Continue;
        };
        let outcome = panel.widgets.mouse_pressed(host, at, button, modifiers);
        self.handle_outcome(outcome, panel);
        if outcome.handled() { Flow::Cancel } else { Flow::Continue }
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(PANEL_ID) {
            return Flow::Continue;
        }
        let mut panel = lock_recover(&self.panel);
        let Some(panel) = panel.as_mut() else {
            return Flow::Continue;
        };
        let outcome = panel.widgets.mouse_released(event.button);
        self.handle_outcome(outcome, panel);
        if outcome.handled() { Flow::Cancel } else { Flow::Continue }
    }
}
