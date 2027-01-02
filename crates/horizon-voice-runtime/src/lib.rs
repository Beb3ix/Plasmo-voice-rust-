//! Per-source receive routing for Plasmo Voice audio.
//!
//! Feed this router decrypted SourceAudio datagrams and the corresponding
//! SourceInfo control packets. Call next_playout() once per 20 ms audio slot
//! for each active source; the host remains responsible for spatial mixing.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use horizon_voice_audio::{
    AudioError, AudioFormat, InsertResult, JitterBuffer, PlayoutFrame, VoiceCaptureEncoder,
    VoiceSourceDecoder,
};
use horizon_voice_protocol::{
    ControlPacket, Datagram, VoicePacket, VoiceSourceExtra, VoiceSourceInfo,
};
use horizon_voice_session::{SessionAction, SessionError, VoiceSession};
use horizon_voice_udp::{UdpEvent, UdpTransportError, UdpVoiceTransport};

const MAX_PENDING_PACKETS_PER_SOURCE: usize = 8;
const PENDING_SOURCE_TTL_MS: i64 = 5_000;

#[derive(Debug)]
pub enum RouterError {
    Audio(AudioError),
    UnsupportedCodec(String),
    MalformedPcmLength(usize),
    WrongPacketDirection,
    UnknownSource([u8; 16]),
}
impl std::fmt::Display for RouterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Audio(error) => write!(f, "voice audio error: {error}"),
            Self::UnsupportedCodec(codec) => write!(f, "unsupported Plasmo Voice source codec: {codec}"),
            Self::MalformedPcmLength(length) => write!(f, "raw PCM payload has an invalid byte/channel alignment: {length}"),
            Self::WrongPacketDirection => f.write_str("received a serverbound voice packet on the client"),
            Self::UnknownSource(id) => write!(f, "unknown voice source: {}", hex_id(id)),
        }
    }
}
impl std::error::Error for RouterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Audio(error) => Some(error), _ => None }
    }
}
impl From<AudioError> for RouterError {
    fn from(value: AudioError) -> Self { Self::Audio(value) }
}

fn hex_id(id: &[u8; 16]) -> String {
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RouteResult {
    Queued(InsertResult),
    BufferedUntilSourceInfo,
    DroppedStaleSourceState,
    Ignored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelfSourceStatus {
    pub player_id: [u8; 16],
    pub activation_id: [u8; 16],
    pub sequence: i64,
    pub distance: i16,
}

#[derive(Clone, PartialEq)]
pub struct DecodedVoiceFrame {
    pub source_id: [u8; 16],
    /// Interleaved normalized f32 PCM at the negotiated server sample rate.
    pub pcm: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u8,
    pub distance: i16,
    pub source_state: u8,
    /// True when Opus packet-loss concealment generated this frame.
    pub packet_loss_concealment: bool,
}

impl std::fmt::Debug for DecodedVoiceFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodedVoiceFrame")
            .field("source_id", &self.source_id)
            .field("sample_count", &self.pcm.len())
            .field("pcm", &"[REDACTED]")
            .field("sample_rate", &self.sample_rate)
            .field("channels", &self.channels)
            .field("distance", &self.distance)
            .field("source_state", &self.source_state)
            .field("packet_loss_concealment", &self.packet_loss_concealment)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoicePlayout {
    Frame(DecodedVoiceFrame),
    /// The server sent SourceAudioEnd and all preceding sequence slots were drained.
    Ended { source_id: [u8; 16] },
}

struct Decoder(VoiceSourceDecoder);

impl Decoder {
    fn new(info: &VoiceSourceInfo, format: AudioFormat) -> Result<Self, RouterError> {
        let channels = if info.stereo { 2 } else { 1 };
        let codec = info.decoder_info.as_ref().map(|codec| codec.name.as_str());
        VoiceSourceDecoder::new_with_format(channels, codec, format)
            .map(Self)
            .map_err(map_audio_error)
    }

    fn channels(&self) -> u8 { self.0.channels() }
    fn sample_rate(&self) -> u32 { self.0.sample_rate() }
    fn uses_packet_loss_concealment(&self) -> bool { self.0.uses_packet_loss_concealment() }

    fn decode(&mut self, packet: Option<&[u8]>) -> Result<Vec<f32>, RouterError> {
        self.0.decode_20ms(packet).map_err(map_audio_error)
    }
}

fn map_audio_error(error: AudioError) -> RouterError {
    match error {
        AudioError::UnsupportedCodec(codec) => RouterError::UnsupportedCodec(codec),
        AudioError::MalformedPcmLength(length) => RouterError::MalformedPcmLength(length),
        error => RouterError::Audio(error),
    }
}

struct SourceStream {
    info: VoiceSourceInfo,
    decoder: Decoder,
    format: AudioFormat,
    jitter: JitterBuffer,
    distance: i16,
    source_state: u8,
}
impl SourceStream {
    fn new(info: VoiceSourceInfo, format: AudioFormat) -> Result<Self, RouterError> {
        let decoder = Decoder::new(&info, format)?;
        let source_state = info.state;
        Ok(Self {
            info,
            decoder,
            format,
            jitter: JitterBuffer::new(3, 100),
            distance: 0,
            source_state,
        })
    }

    fn update(&mut self, info: VoiceSourceInfo, format: AudioFormat) -> Result<(), RouterError> {
        let decoder_changed = self.info.stereo != info.stereo
            || self.info.decoder_info != info.decoder_info
            || self.format != format;
        if decoder_changed {
            self.decoder = Decoder::new(&info, format)?;
            self.jitter.reset();
        }
        self.format = format;
        self.source_state = info.state;
        self.info = info;
        Ok(())
    }
}

enum PendingPacket {
    Audio { sequence: i64, data: Vec<u8>, distance: i16, source_state: u8, arrival_ms: i64 },
    End { sequence: i64 },
}
struct PendingSource {
    created_at_ms: i64,
    packets: VecDeque<PendingPacket>,
    info_requested: bool,
}

/// Maintains independent decoder and jitter state for each Plasmo Voice source.
#[derive(Default)]
pub struct VoiceAudioRouter {
    audio_format: AudioFormat,
    sources: HashMap<[u8; 16], SourceStream>,
    pending: HashMap<[u8; 16], PendingSource>,
    refresh_requests: BTreeSet<[u8; 16]>,
    last_source_info_request_ms: HashMap<[u8; 16], i64>,
    self_sources: HashMap<[u8; 16], SelfSourceStatus>,
    muted_sources: HashSet<[u8; 16]>,
    deafened: bool,
}
impl VoiceAudioRouter {
    pub fn new() -> Self { Self::default() }
    pub fn audio_format(&self) -> AudioFormat { self.audio_format }

    /// Apply the sample rate negotiated in ConfigPacket. Existing source decoders
    /// are rebuilt atomically and their jitter queues are flushed.
    pub fn set_audio_format(&mut self, format: AudioFormat) -> Result<(), RouterError> {
        if self.audio_format == format {
            return Ok(());
        }
        let replacements = self.sources.iter()
            .map(|(id, source)| Ok((*id, Decoder::new(&source.info, format)?)))
            .collect::<Result<Vec<_>, RouterError>>()?;
        for (id, decoder) in replacements {
            if let Some(source) = self.sources.get_mut(&id) {
                source.decoder = decoder;
                source.format = format;
                source.jitter.reset();
            }
        }
        self.audio_format = format;
        Ok(())
    }

    pub fn source_count(&self) -> usize { self.sources.len() }
    pub fn pending_source_count(&self) -> usize { self.pending.len() }
    pub fn pending_source_ids(&self) -> impl Iterator<Item = &[u8; 16]> { self.pending.keys() }

    /// Return source IDs that need a TCP SourceInfoRequest. Each pending source
    /// is returned once; it becomes eligible again only after its buffer expires.
    pub fn take_source_info_requests(&mut self, now_ms: i64) -> Vec<[u8; 16]> {
        let mut requests = Vec::new();
        let refresh = std::mem::take(&mut self.refresh_requests);
        for source_id in refresh {
            let should_request = self.last_source_info_request_ms
                .get(&source_id)
                .is_none_or(|last| now_ms.saturating_sub(*last) >= 1_000);
            if should_request {
                self.last_source_info_request_ms.insert(source_id, now_ms);
                requests.push(source_id);
            } else {
                self.refresh_requests.insert(source_id);
            }
        }
        for (source_id, pending) in &mut self.pending {
            if !pending.info_requested {
                pending.info_requested = true;
                requests.push(*source_id);
            }
        }
        requests
    }

    pub fn contains_source(&self, source_id: &[u8; 16]) -> bool { self.sources.contains_key(source_id) }

    /// Return a snapshot of source metadata for host-side presentation and spatial audio.
    /// The value is cloned so callers never retain a borrow into the router across callbacks.
    pub fn source_info(&self, source_id: &[u8; 16]) -> Option<VoiceSourceInfo> {
        self.sources.get(source_id).map(|source| source.info.clone())
    }

    pub fn source_infos(&self) -> Vec<VoiceSourceInfo> {
        self.sources.values().map(|source| source.info.clone()).collect()
    }

    pub fn self_source_status(&self, source_id: &[u8; 16]) -> Option<SelfSourceStatus> {
        self.self_sources.get(source_id).copied()
    }

    pub fn is_deafened(&self) -> bool { self.deafened }
    pub fn is_source_muted(&self, source_id: &[u8; 16]) -> bool {
        self.deafened || self.muted_sources.contains(source_id)
    }

    /// Mute one source locally and flush queued audio immediately.
    pub fn set_source_muted(
        &mut self,
        source_id: &[u8; 16],
        muted: bool,
    ) -> Result<(), RouterError> {
        let source = self.sources.get_mut(source_id)
            .ok_or(RouterError::UnknownSource(*source_id))?;
        if muted {
            source.jitter.reset();
            source.decoder = Decoder::new(&source.info, source.format)?;
            self.muted_sources.insert(*source_id);
        } else {
            self.muted_sources.remove(source_id);
        }
        Ok(())
    }

    /// Mute or unmute every source owned by one player.
    pub fn set_player_muted(
        &mut self,
        player_id: &[u8; 16],
        muted: bool,
    ) -> Result<(), RouterError> {
        let ids = self.sources.iter().filter_map(|(id, source)| {
            let owner = match &source.info.extra {
                VoiceSourceExtra::Player(player) => Some(player.uuid),
                VoiceSourceExtra::Direct { sender: Some(profile), .. } => Some(profile.uuid),
                _ => None,
            };
            (owner == Some(*player_id)).then_some(*id)
        }).collect::<Vec<_>>();
        for id in ids { self.set_source_muted(&id, muted)?; }
        Ok(())
    }

    /// Deafen all remote sources. Un-deafening starts each source with a fresh jitter prebuffer.
    pub fn set_deafened(&mut self, deafened: bool) -> Result<(), RouterError> {
        if deafened && !self.deafened {
            for source in self.sources.values_mut() {
                source.jitter.reset();
                source.decoder = Decoder::new(&source.info, source.format)?;
            }
        }
        self.deafened = deafened;
        Ok(())
    }
    pub fn source_ids(&self) -> impl Iterator<Item = &[u8; 16]> { self.sources.keys() }

    /// Apply source metadata, source-end markers and player/line removals from
    /// the TCP control channel. Unknown packets are left to the host.
    pub fn apply_control_packet(
        &mut self,
        packet: &ControlPacket,
        now_ms: i64,
    ) -> Result<(), RouterError> {
        self.expire_pending(now_ms);
        match packet {
            ControlPacket::SourceInfo(info) => self.register_source(info.clone(), now_ms),
            ControlPacket::SelfSourceInfo {
                source_info, player_id, activation_id, sequence,
            } => {
                self.register_source(source_info.clone(), now_ms)?;
                self.self_sources.insert(source_info.id, SelfSourceStatus {
                    player_id: *player_id,
                    activation_id: *activation_id,
                    sequence: *sequence,
                    distance: 0,
                });
                Ok(())
            }
            ControlPacket::SourceAudioEnd { source_id, sequence } => {
                self.end_source(*source_id, *sequence, now_ms);
                Ok(())
            }
            ControlPacket::PlayerDisconnect(player_id) => {
                self.remove_player(player_id);
                Ok(())
            }
            ControlPacket::SourceLineUnregister(line_id) => {
                self.remove_line(line_id);
                Ok(())
            }
            ControlPacket::SourceLinePlayerRemove { line_id, player_id } => {
                self.remove_line_player(line_id, player_id);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn register_source(
        &mut self,
        info: VoiceSourceInfo,
        now_ms: i64,
    ) -> Result<(), RouterError> {
        self.expire_pending(now_ms);
        let id = info.id;
        if let Some(source) = self.sources.get_mut(&id) {
            source.update(info, self.audio_format)?;
        } else {
            self.sources.insert(id, SourceStream::new(info, self.audio_format)?);
        }
        self.refresh_requests.remove(&id);
        self.last_source_info_request_ms.remove(&id);
        if let Some(pending) = self.pending.remove(&id) {
            if now_ms.saturating_sub(pending.created_at_ms) <= PENDING_SOURCE_TTL_MS {
                for packet in pending.packets {
                    self.apply_pending(id, packet)?;
                }
            }
        }
        Ok(())
    }

    /// Queue one already authenticated and decrypted server datagram.
    /// SourceAudio can arrive before SourceInfo; up to eight packets are retained
    /// for five seconds until metadata is received.
    pub fn push_datagram(
        &mut self,
        datagram: &horizon_voice_protocol::Datagram,
        now_ms: i64,
    ) -> Result<RouteResult, RouterError> {
        self.expire_pending(now_ms);
        match &datagram.packet {
            VoicePacket::SourceAudio { frame, source_id, source_state, distance } => {
                if self.is_source_muted(source_id) {
                    return Ok(RouteResult::Ignored);
                }
                let pending = PendingPacket::Audio {
                    sequence: frame.sequence,
                    data: frame.data.clone(),
                    distance: *distance,
                    source_state: *source_state,
                    arrival_ms: now_ms,
                };
                if self.sources.contains_key(source_id) {
                    let state_diff = self.sources.get(source_id)
                        .map(|source| source_state.wrapping_sub(source.info.state))
                        .unwrap_or(0);
                    if state_diff > 0 {
                        self.refresh_requests.insert(*source_id);
                    }
                    if state_diff >= 10 {
                        return Ok(RouteResult::DroppedStaleSourceState);
                    }
                    let result = self.apply_pending(*source_id, pending)?
                        .unwrap_or(InsertResult::Inserted);
                    Ok(RouteResult::Queued(result))
                } else {
                    let entry = self.pending.entry(*source_id).or_insert_with(|| PendingSource {
                        created_at_ms: now_ms,
                        packets: VecDeque::new(),
                        info_requested: false,
                    });
                    if entry.packets.len() >= MAX_PENDING_PACKETS_PER_SOURCE {
                        entry.packets.pop_front();
                    }
                    entry.packets.push_back(pending);
                    Ok(RouteResult::BufferedUntilSourceInfo)
                }
            }
            VoicePacket::Ping { .. } => Ok(RouteResult::Ignored),
            VoicePacket::SelfAudioInfo { source_id, sequence, distance, .. } => {
                if let Some(status) = self.self_sources.get_mut(source_id) {
                    status.sequence = *sequence;
                    status.distance = *distance;
                }
                Ok(RouteResult::Ignored)
            },
            VoicePacket::PlayerAudio { .. } => Err(RouterError::WrongPacketDirection),
        }
    }

    fn apply_pending(
        &mut self,
        source_id: [u8; 16],
        packet: PendingPacket,
    ) -> Result<Option<InsertResult>, RouterError> {
        let Some(source) = self.sources.get_mut(&source_id) else { return Ok(None) };
        match packet {
            PendingPacket::Audio { sequence, data, distance, source_state, arrival_ms } => {
                if source.jitter.end_sequence().is_some_and(|end| sequence > end) {
                    source.decoder = Decoder::new(&source.info, source.format)?;
                }
                let result = source.jitter.insert_at(sequence, data, arrival_ms);
                source.distance = distance;
                source.source_state = source_state;
                Ok(Some(result))
            }
            PendingPacket::End { sequence } => {
                source.jitter.mark_end(sequence);
                Ok(None)
            }
        }
    }

    fn end_source(&mut self, source_id: [u8; 16], sequence: i64, now_ms: i64) {
        if let Some(source) = self.sources.get_mut(&source_id) {
            source.jitter.mark_end(sequence);
        } else {
            let entry = self.pending.entry(source_id).or_insert_with(|| PendingSource {
                created_at_ms: now_ms,
                packets: VecDeque::new(),
                info_requested: false,
            });
            if entry.packets.len() >= MAX_PENDING_PACKETS_PER_SOURCE {
                entry.packets.pop_front();
            }
            entry.packets.push_back(PendingPacket::End { sequence });
        }
    }

    /// Request the next 20 ms playout slot for a source. A Lost slot is decoded
    /// with Opus PLC; raw PCM sources produce silence for the missing slot.
    pub fn next_playout(
        &mut self,
        source_id: &[u8; 16],
    ) -> Result<Option<VoicePlayout>, RouterError> {
        self.next_playout_inner(source_id, None)
    }

    pub fn next_playout_at(
        &mut self,
        source_id: &[u8; 16],
        now_ms: i64,
    ) -> Result<Option<VoicePlayout>, RouterError> {
        self.next_playout_inner(source_id, Some(now_ms))
    }

    fn next_playout_inner(
        &mut self,
        source_id: &[u8; 16],
        now_ms: Option<i64>,
    ) -> Result<Option<VoicePlayout>, RouterError> {
        if self.deafened || self.muted_sources.contains(source_id) {
            if !self.sources.contains_key(source_id) {
                return Err(RouterError::UnknownSource(*source_id));
            }
            return Ok(None);
        }
        let source = self.sources.get_mut(source_id)
            .ok_or(RouterError::UnknownSource(*source_id))?;
        match match now_ms { Some(now) => source.jitter.pop_next_at(now), None => source.jitter.pop_next() } {
            PlayoutFrame::Waiting => Ok(None),
            PlayoutFrame::Ended => {
                source.decoder = Decoder::new(&source.info, source.format)?;
                Ok(Some(VoicePlayout::Ended { source_id: *source_id }))
            }
            PlayoutFrame::Packet(packet) => {
                let pcm = source.decoder.decode(Some(&packet))?;
                Ok(Some(VoicePlayout::Frame(DecodedVoiceFrame {
                    source_id: *source_id,
                    pcm,
                    sample_rate: source.decoder.sample_rate(),
                    channels: source.decoder.channels(),
                    distance: source.distance,
                    source_state: source.source_state,
                    packet_loss_concealment: false,
                })))
            }
            PlayoutFrame::Lost => {
                let pcm = source.decoder.decode(None)?;
                Ok(Some(VoicePlayout::Frame(DecodedVoiceFrame {
                    source_id: *source_id,
                    pcm,
                    sample_rate: source.decoder.sample_rate(),
                    channels: source.decoder.channels(),
                    distance: source.distance,
                    source_state: source.source_state,
                    packet_loss_concealment: source.decoder.uses_packet_loss_concealment(),
                })))
            }
        }
    }

    pub fn remove_source(&mut self, source_id: &[u8; 16]) {
        self.sources.remove(source_id);
        self.pending.remove(source_id);
        self.refresh_requests.remove(source_id);
        self.last_source_info_request_ms.remove(source_id);
        self.self_sources.remove(source_id);
        self.muted_sources.remove(source_id);
    }

    pub fn remove_player(&mut self, player_id: &[u8; 16]) {
        let ids = self.sources.iter().filter_map(|(id, source)| {
            let owner = match &source.info.extra {
                VoiceSourceExtra::Player(player) => Some(&player.uuid),
                VoiceSourceExtra::Direct { sender: Some(profile), .. } => Some(&profile.uuid),
                _ => None,
            };
            owner.is_some_and(|owner| owner == player_id).then_some(*id)
        }).collect::<Vec<_>>();
        for id in ids { self.remove_source(&id); }
    }

    pub fn remove_line(&mut self, line_id: &[u8; 16]) {
        let ids = self.sources.iter().filter_map(|(id, source)| {
            (source.info.line_id == *line_id).then_some(*id)
        }).collect::<Vec<_>>();
        for id in ids { self.remove_source(&id); }
    }

    pub fn remove_line_player(&mut self, line_id: &[u8; 16], player_id: &[u8; 16]) {
        let ids = self.sources.iter().filter_map(|(id, source)| {
            let belongs_to_line = source.info.line_id == *line_id;
            let belongs_to_player = match &source.info.extra {
                VoiceSourceExtra::Player(player) => player.uuid == *player_id,
                VoiceSourceExtra::Direct { sender: Some(profile), .. } => profile.uuid == *player_id,
                _ => false,
            };
            (belongs_to_line && belongs_to_player).then_some(*id)
        }).collect::<Vec<_>>();
        for id in ids { self.remove_source(&id); }
    }

    /// Flush queued audio and recreate decoder state after a UDP reconnect.
    /// Source metadata is retained; pending packets and refresh timers are discarded.
    pub fn reset_streams(&mut self) -> Result<(), RouterError> {
        for source in self.sources.values_mut() {
            source.jitter.reset();
            source.decoder = Decoder::new(&source.info, source.format)?;
        }
        self.pending.clear();
        self.refresh_requests.clear();
        self.last_source_info_request_ms.clear();
        Ok(())
    }

    pub fn clear(&mut self) {
        self.sources.clear();
        self.audio_format = AudioFormat::default();
        self.pending.clear();
        self.refresh_requests.clear();
        self.last_source_info_request_ms.clear();
        self.self_sources.clear();
        self.muted_sources.clear();
        self.deafened = false;
    }

    fn expire_pending(&mut self, now_ms: i64) {
        self.pending.retain(|_, source| {
            now_ms.saturating_sub(source.created_at_ms) <= PENDING_SOURCE_TTL_MS
        });
    }
}

/// Local microphone transmission gate. The host updates these flags from
/// mute controls and push-to-talk input; no audio is encoded while the gate is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceTransmitGate {
    voice_enabled: bool,
    microphone_muted: bool,
    push_to_talk_required: bool,
    push_to_talk_pressed: bool,
}
impl Default for VoiceTransmitGate {
    fn default() -> Self {
        Self {
            voice_enabled: true,
            microphone_muted: false,
            push_to_talk_required: false,
            push_to_talk_pressed: false,
        }
    }
}
impl VoiceTransmitGate {
    pub fn new() -> Self { Self::default() }
    pub fn set_voice_enabled(&mut self, enabled: bool) { self.voice_enabled = enabled; }
    pub fn set_microphone_muted(&mut self, muted: bool) { self.microphone_muted = muted; }
    pub fn set_push_to_talk_required(&mut self, required: bool) { self.push_to_talk_required = required; }
    pub fn set_push_to_talk_pressed(&mut self, pressed: bool) { self.push_to_talk_pressed = pressed; }
    pub fn is_open(&self) -> bool {
        self.voice_enabled
            && !self.microphone_muted
            && (!self.push_to_talk_required || self.push_to_talk_pressed)
    }
}

/// Stateful push-to-talk controller supporting hold and tap-to-toggle modes.
/// The host must call release() on chat/menu open, world leave, app suspension,
/// touch cancellation and disconnect so an interrupted press never stays latched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PushToTalkController {
    toggle: bool,
    on: bool,
}

impl PushToTalkController {
    pub fn new(toggle: bool) -> Self { Self { toggle, on: false } }
    pub fn set_toggle(&mut self, toggle: bool) {
        self.toggle = toggle;
        self.on = false;
    }
    pub fn key(&mut self, pressed: bool, playing: bool) {
        if self.toggle {
            if pressed && playing { self.on = !self.on; }
        } else {
            self.on = pressed && playing;
        }
    }
    pub fn release(&mut self) { self.on = false; }
    pub fn is_on(&self) -> bool { self.on }
}

/// Errors from microphone PCM framing and UDP transmission.
#[derive(Debug)]
pub enum CapturePipelineError {
    Audio(AudioError),
    Udp(UdpTransportError),
    SequenceExhausted,
}
impl std::fmt::Display for CapturePipelineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Audio(error) => write!(f, "voice capture: {error}"),
            Self::Udp(error) => write!(f, "voice UDP send: {error}"),
            Self::SequenceExhausted => f.write_str("voice audio sequence number exhausted"),
        }
    }
}
impl std::error::Error for CapturePipelineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Audio(error) => Some(error), Self::Udp(error) => Some(error), Self::SequenceExhausted => None }
    }
}
impl From<AudioError> for CapturePipelineError {
    fn from(value: AudioError) -> Self { Self::Audio(value) }
}
impl From<UdpTransportError> for CapturePipelineError {
    fn from(value: UdpTransportError) -> Self { Self::Udp(value) }
}

/// Portable microphone-PCM to encrypted UDP sender. The platform host feeds
/// captured f32 PCM chunks into this type from a bounded worker (not directly
/// from a real-time audio callback).
pub struct VoiceCapturePipeline {
    encoder: VoiceCaptureEncoder,
    next_sequence: i64,
}
impl VoiceCapturePipeline {
    pub fn new(
        input_sample_rate: u32,
        input_channels: u8,
        output_channels: u8,
    ) -> Result<Self, CapturePipelineError> {
        Self::new_with_format(input_sample_rate, input_channels, output_channels, AudioFormat::default())
    }

    /// Construct a capture pipeline using the server-negotiated Opus rate/frame size.
    pub fn new_with_format(
        input_sample_rate: u32,
        input_channels: u8,
        output_channels: u8,
        format: AudioFormat,
    ) -> Result<Self, CapturePipelineError> {
        Ok(Self {
            encoder: VoiceCaptureEncoder::new_with_format(
                input_sample_rate,
                input_channels,
                output_channels,
                format,
            )?,
            // Plasmo Voice sequence numbers are 1-based for each activation.
            next_sequence: 1,
        })
    }

    /// Configure the portable Earshot-style microphone noise gate.
    pub fn set_noise_suppression(&mut self, enabled: bool) {
        self.encoder.set_noise_suppression(enabled);
    }

    pub fn noise_floor_dbfs(&self) -> Option<f32> { self.encoder.noise_floor_dbfs() }

    /// Enable frame-level voice activation, or disable it by passing None.
    pub fn set_voice_activation(
        &mut self,
        threshold_dbfs: Option<f32>,
        hold_frames: u32,
    ) -> Result<(), CapturePipelineError> {
        self.encoder.set_voice_activation(threshold_dbfs, hold_frames).map_err(Into::into)
    }

    pub fn voice_activation_threshold_dbfs(&self) -> Option<f32> {
        self.encoder.voice_activation_threshold_dbfs()
    }

    pub fn input_level_dbfs(&self) -> f32 { self.encoder.input_level_dbfs() }

    pub fn set_microphone_gain(&mut self, gain: f32) -> Result<(), CapturePipelineError> {
        self.encoder.set_microphone_gain(gain).map_err(Into::into)
    }

    pub fn microphone_gain(&self) -> f32 { self.encoder.microphone_gain() }

    /// Whether VAD has completed a voice segment and the host must queue PlayerAudioEnd.
    pub fn voice_end_pending(&self) -> bool { self.encoder.voice_end_pending() }

    /// Finish the current Plasmo activation. Send the returned payload over the
    /// Minecraft TCP control channel, then start any later activation with a new ID.
    /// Sequence numbering is reset to 1 for the next activation.
    pub fn finish_activation(&mut self, activation_id: &[u8; 16], distance: i16) -> Option<Vec<u8>> {
        let payload = self.end_payload(activation_id, distance)?;
        self.next_sequence = 1;
        self.encoder.acknowledge_voice_end();
        Some(payload)
    }

    pub fn channels(&self) -> u8 { self.encoder.channels() }
    pub fn sample_rate(&self) -> u32 { self.encoder.sample_rate() }
    pub fn frame_samples(&self) -> usize { self.encoder.frame_samples() }
    pub fn next_sequence(&self) -> i64 { self.next_sequence }

    /// Convert arbitrary microphone callback chunks into numbered 20 ms Opus frames.
    pub fn encode_input(
        &mut self,
        input_pcm: &[f32],
    ) -> Result<Vec<Vec<u8>>, CapturePipelineError> {
        Ok(self.encoder.encode_ready_frames(input_pcm)?)
    }

    /// Encrypt and send Opus frames, assigning sequence numbers only after
    /// successful socket writes. Timestamp advances by 20 ms per frame.
    pub fn send_frames(
        &mut self,
        frames: &[Vec<u8>],
        transport: &UdpVoiceTransport,
        session: &VoiceSession,
        activation_id: [u8; 16],
        distance: i16,
        timestamp_ms: i64,
    ) -> Result<usize, CapturePipelineError> {
        let stereo = self.encoder.channels() == 2;
        let mut sent_frames = 0usize;
        for packet in frames {
            let sequence = self.next_sequence;
            let next_sequence = sequence
                .checked_add(1)
                .ok_or(CapturePipelineError::SequenceExhausted)?;
            let frame_offset = i64::try_from(sent_frames)
                .map_err(|_| CapturePipelineError::SequenceExhausted)?
                .saturating_mul(20);
            transport.send_player_audio(
                session,
                packet,
                sequence,
                activation_id,
                distance,
                stereo,
                timestamp_ms.saturating_add(frame_offset),
            )?;
            self.next_sequence = next_sequence;
            sent_frames += 1;
        }
        Ok(sent_frames)
    }

    /// Convenience method for feeding PCM and sending every complete frame.
    pub fn process_and_send(
        &mut self,
        input_pcm: &[f32],
        transport: &UdpVoiceTransport,
        session: &VoiceSession,
        activation_id: [u8; 16],
        distance: i16,
        timestamp_ms: i64,
    ) -> Result<usize, CapturePipelineError> {
        let frames = self.encode_input(input_pcm)?;
        self.send_frames(&frames, transport, session, activation_id, distance, timestamp_ms)
    }

    /// Encode and send only while the local transmit gate is open.
    /// A closed gate does not consume PCM or advance the sequence counter.
    pub fn process_and_send_gated(
        &mut self,
        gate: &VoiceTransmitGate,
        input_pcm: &[f32],
        transport: &UdpVoiceTransport,
        session: &VoiceSession,
        activation_id: [u8; 16],
        distance: i16,
        timestamp_ms: i64,
    ) -> Result<usize, CapturePipelineError> {
        if !gate.is_open() {
            return Ok(0);
        }
        self.process_and_send(
            input_pcm, transport, session, activation_id, distance, timestamp_ms,
        )
    }

    /// Build the TCP PlayerAudioEnd packet to send after stopping capture.
    pub fn end_payload(&self, activation_id: &[u8; 16], distance: i16) -> Option<Vec<u8>> {
        if self.next_sequence == 1 {
            return None;
        }
        Some(ControlPacket::encode_player_audio_end(
            self.next_sequence - 1,
            activation_id,
            distance,
        ))
    }
}

/// Error returned by the combined control/session/audio runtime.
#[derive(Debug)]
pub enum VoiceRuntimeError {
    Session(SessionError),
    Audio(RouterError),
}
impl std::fmt::Display for VoiceRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Session(error) => write!(f, "voice session: {error}"),
            Self::Audio(error) => write!(f, "voice audio runtime: {error}"),
        }
    }
}
impl std::error::Error for VoiceRuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self { Self::Session(error) => Some(error), Self::Audio(error) => Some(error) }
    }
}
impl From<SessionError> for VoiceRuntimeError {
    fn from(value: SessionError) -> Self { Self::Session(value) }
}
impl From<RouterError> for VoiceRuntimeError {
    fn from(value: RouterError) -> Self { Self::Audio(value) }
}

/// Portable facade joining the TCP control handshake to per-source UDP audio
/// routing. The host still executes SendControlPayload/OpenUdp actions and
/// owns the actual socket, audio devices, game clock and spatial mixer.
pub struct VoiceRuntime {
    session: VoiceSession,
    audio: VoiceAudioRouter,
}
impl Default for VoiceRuntime {
    fn default() -> Self { Self::new() }
}
impl VoiceRuntime {
    pub fn new() -> Self {
        Self { session: VoiceSession::new(), audio: VoiceAudioRouter::new() }
    }

    pub fn begin(&mut self) { self.audio.clear(); self.session.begin(); }
    pub fn session(&self) -> &VoiceSession { &self.session }
    pub fn session_mut(&mut self) -> &mut VoiceSession { &mut self.session }
    pub fn audio(&self) -> &VoiceAudioRouter { &self.audio }
    pub fn audio_mut(&mut self) -> &mut VoiceAudioRouter { &mut self.audio }

    /// Process one serverbound Minecraft custom-payload body. Source metadata
    /// events are applied to the audio router before actions are returned.
    pub fn handle_control_payload(
        &mut self,
        payload: &[u8],
        minecraft_version: &str,
        mod_version: &str,
        now_ms: i64,
    ) -> Result<Vec<SessionAction>, VoiceRuntimeError> {
        let actions = self.session.handle_control_payload(payload, minecraft_version, mod_version)?;
        for action in &actions {
            match action {
                SessionAction::Configured => {
                    if let Some(config) = self.session.negotiated_config() {
                        let format = AudioFormat::new(config.sample_rate)
                            .map_err(RouterError::Audio)?;
                        self.audio.set_audio_format(format)?;
                    }
                }
                SessionAction::ControlEvent(packet) => {
                    self.audio.apply_control_packet(packet, now_ms)?;
                }
                _ => {}
            }
        }
        Ok(actions)
    }

    pub fn mark_udp_socket_open(&mut self) -> Result<(), VoiceRuntimeError> {
        self.session.mark_udp_socket_open()?;
        Ok(())
    }

    pub fn mark_udp_connected(&mut self) -> Result<(), VoiceRuntimeError> {
        self.session.mark_udp_connected()?;
        Ok(())
    }

    pub fn mark_udp_disconnected(&mut self) -> Result<(), VoiceRuntimeError> {
        self.session.mark_udp_disconnected();
        self.audio.reset_streams()?;
        Ok(())
    }

    pub fn set_source_muted(
        &mut self,
        source_id: &[u8; 16],
        muted: bool,
    ) -> Result<(), VoiceRuntimeError> {
        self.audio.set_source_muted(source_id, muted)?;
        Ok(())
    }

    pub fn set_player_muted(
        &mut self,
        player_id: &[u8; 16],
        muted: bool,
    ) -> Result<(), VoiceRuntimeError> {
        self.audio.set_player_muted(player_id, muted)?;
        Ok(())
    }

    pub fn set_deafened(&mut self, deafened: bool) -> Result<(), VoiceRuntimeError> {
        self.audio.set_deafened(deafened)?;
        Ok(())
    }

    pub fn push_udp_datagram(
        &mut self,
        datagram: &Datagram,
        now_ms: i64,
    ) -> Result<RouteResult, VoiceRuntimeError> {
        Ok(self.audio.push_datagram(datagram, now_ms)?)
    }

    /// Apply a UDP transport event to the session and audio router. The first
    /// Ping event completes UDP readiness; audio packets are routed immediately.
    pub fn handle_udp_event(
        &mut self,
        event: UdpEvent,
        now_ms: i64,
    ) -> Result<Option<RouteResult>, VoiceRuntimeError> {
        match event {
            UdpEvent::Connected => {
                self.mark_udp_connected()?;
                Ok(None)
            }
            UdpEvent::KeepAlive => Ok(None),
            UdpEvent::Packet(datagram) => {
                self.push_udp_datagram(&datagram, now_ms).map(Some)
            }
        }
    }

    /// Build one serverbound SourceInfoRequest payload for every newly unknown source.
    pub fn take_source_info_request_payloads(&mut self, now_ms: i64) -> Vec<Vec<u8>> {
        self.audio
            .take_source_info_requests(now_ms)
            .iter()
            .map(ControlPacket::encode_source_info_request)
            .collect()
    }

    pub fn next_playout(
        &mut self,
        source_id: &[u8; 16],
    ) -> Result<Option<VoicePlayout>, VoiceRuntimeError> {
        Ok(self.audio.next_playout(source_id)?)
    }

    pub fn disconnect(&mut self) {
        self.session.disconnect();
        self.audio.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_voice_audio::{VoiceEncoder, FRAME_SAMPLES};
    use horizon_voice_protocol::{
        AudioFrame, Datagram, Header, PacketKind, VoicePlayerInfo, VoiceSourceExtra,
    };

    fn source_info(id: [u8; 16], stereo: bool, player: [u8; 16]) -> VoiceSourceInfo {
        VoiceSourceInfo {
            kind: "PLAYER".into(),
            addon_id: "plasmo".into(),
            id,
            line_id: [0x22; 16],
            name: Some("test".into()),
            state: 1,
            decoder_info: Some(horizon_voice_protocol::CodecInfo {
                name: "opus".into(),
                params: Default::default(),
            }),
            stereo,
            icon_visible: true,
            angle: 360,
            extra: VoiceSourceExtra::Player(VoicePlayerInfo {
                uuid: player,
                nickname: "Player".into(),
                muted: false,
                voice_disabled: false,
                microphone_muted: false,
            }),
        }
    }

    fn source_packet(source_id: [u8; 16], sequence: i64, data: Vec<u8>) -> Datagram {
        Datagram {
            header: Header { kind: PacketKind::SourceAudio, secret: [0x11; 16], timestamp_ms: sequence },
            packet: VoicePacket::SourceAudio {
                frame: AudioFrame { sequence, data },
                source_id,
                source_state: 1,
                distance: 32,
            },
        }
    }

    fn opus_frame() -> Vec<u8> {
        let pcm = vec![0i16; FRAME_SAMPLES];
        VoiceEncoder::new(1).unwrap().encode_20ms(&pcm).unwrap()
    }

    fn stereo_opus_frame() -> Vec<u8> {
        let pcm = vec![0i16; FRAME_SAMPLES * 2];
        VoiceEncoder::new(2).unwrap().encode_20ms(&pcm).unwrap()
    }

    #[test]
    fn decoded_frame_debug_redacts_pcm_samples() {
        let frame = DecodedVoiceFrame {
            source_id: [0x33; 16],
            pcm: vec![0.125, -0.25],
            sample_rate: 48_000,
            channels: 1,
            distance: 32,
            source_state: 1,
            packet_loss_concealment: false,
        };
        let debug = format!("{frame:?}");
        assert!(debug.contains("[REDACTED]"));
        assert!(!debug.contains("0.125"));
        assert!(!debug.contains("-0.25"));
    }

    #[test]
    fn router_uses_negotiated_format_and_keeps_old_format_on_failed_reconfigure() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x33; 16];
        router.register_source(source_info(source_id, false, [0x44; 16]), 0).unwrap();

        let format = AudioFormat::new(24_000).unwrap();
        router.set_audio_format(format).unwrap();
        assert_eq!(router.audio_format(), format);

        // A server rate that Opus does not support must not partially mutate streams.
        let unsupported_opus_format = AudioFormat::new(44_100).unwrap();
        assert!(router.set_audio_format(unsupported_opus_format).is_err());
        assert_eq!(router.audio_format(), format);

        let mut encoder = VoiceEncoder::new_with_format(1, format).unwrap();
        let packet = encoder.encode_20ms(&vec![0; format.frame_samples()]).unwrap();
        for sequence in 1..=3 {
            router.push_datagram(&source_packet(source_id, sequence, packet.clone()), 100 + sequence).unwrap();
        }

        let Some(VoicePlayout::Frame(frame)) = router.next_playout(&source_id).unwrap() else {
            panic!("expected decoded frame at negotiated sample rate");
        };
        assert_eq!(frame.sample_rate, 24_000);
        assert_eq!(frame.pcm.len(), 480);
    }

    #[test]
    fn routes_decrypted_source_audio_through_per_source_opus_decoder() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x33; 16];
        router.register_source(source_info(source_id, false, [0x44; 16]), 0).unwrap();
        for sequence in 1..=3 {
            assert_eq!(
                router.push_datagram(&source_packet(source_id, sequence, opus_frame()), 100 + sequence).unwrap(),
                RouteResult::Queued(InsertResult::Inserted)
            );
        }
        let Some(VoicePlayout::Frame(frame)) = router.next_playout(&source_id).unwrap() else {
            panic!("expected decoded frame");
        };
        assert_eq!(frame.source_id, source_id);
        assert_eq!(frame.channels, 1);
        assert_eq!(frame.pcm.len(), FRAME_SAMPLES);
        assert!(!frame.packet_loss_concealment);
    }

    #[test]
    fn source_info_reconfiguration_rebuilds_stereo_decoder_and_resets_jitter() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x34; 16];
        let player_id = [0x45; 16];
        router.register_source(source_info(source_id, false, player_id), 0).unwrap();
        for sequence in 1..=3 {
            router.push_datagram(&source_packet(source_id, sequence, opus_frame()), sequence).unwrap();
        }

        router.register_source(source_info(source_id, true, player_id), 100).unwrap();
        assert_eq!(router.next_playout(&source_id).unwrap(), None);

        for sequence in 4..=6 {
            router.push_datagram(
                &source_packet(source_id, sequence, stereo_opus_frame()),
                100 + sequence,
            ).unwrap();
        }
        let Some(VoicePlayout::Frame(frame)) = router.next_playout(&source_id).unwrap() else {
            panic!("expected reconfigured stereo frame");
        };
        assert_eq!(frame.channels, 2);
        assert_eq!(frame.pcm.len(), FRAME_SAMPLES * 2);
    }

    #[test]
    fn buffers_audio_until_source_metadata_arrives() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x55; 16];
        assert_eq!(
            router.push_datagram(&source_packet(source_id, 1, opus_frame()), 10).unwrap(),
            RouteResult::BufferedUntilSourceInfo
        );
        assert_eq!(router.pending_source_count(), 1);
        router.register_source(source_info(source_id, false, [0x44; 16]), 20).unwrap();
        assert_eq!(router.pending_source_count(), 0);
        assert!(router.contains_source(&source_id));
    }

    #[test]
    fn source_line_player_remove_only_removes_that_players_line_sources() {
        let mut router = VoiceAudioRouter::new();
        let line_id = [0x22; 16];
        let first_player = [0x41; 16];
        let second_player = [0x42; 16];
        let first_source = [0x51; 16];
        let second_source = [0x52; 16];
        router.register_source(source_info(first_source, false, first_player), 0).unwrap();
        let mut second = source_info(second_source, false, second_player);
        second.line_id = line_id;
        router.register_source(second, 1).unwrap();
        router.apply_control_packet(
            &ControlPacket::SourceLinePlayerRemove { line_id, player_id: first_player },
            2,
        ).unwrap();
        assert!(!router.contains_source(&first_source));
        assert!(router.contains_source(&second_source));
    }

    #[test]
    fn self_source_metadata_tracks_server_sequence_and_distance_updates() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x31; 16];
        let player_id = [0x32; 16];
        let activation_id = [0x33; 16];
        let info = source_info(source_id, false, player_id);
        router.apply_control_packet(
            &ControlPacket::SelfSourceInfo {
                source_info: info,
                player_id,
                activation_id,
                sequence: 4,
            },
            10,
        ).unwrap();
        let status = router.self_source_status(&source_id).unwrap();
        assert_eq!(status.sequence, 4);
        assert_eq!(status.distance, 0);

        let packet = Datagram {
            header: Header { kind: PacketKind::SelfAudioInfo, secret: [0x11; 16], timestamp_ms: 20 },
            packet: VoicePacket::SelfAudioInfo {
                source_id,
                sequence: 9,
                data: None,
                distance: 48,
            },
        };
        assert_eq!(router.push_datagram(&packet, 20).unwrap(), RouteResult::Ignored);
        let status = router.self_source_status(&source_id).unwrap();
        assert_eq!(status.sequence, 9);
        assert_eq!(status.distance, 48);
    }

    #[test]
    fn source_state_mismatch_requests_metadata_and_drops_large_state_jumps() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x4a; 16];
        router.register_source(source_info(source_id, false, [0x44; 16]), 0).unwrap();
        let mut stale = source_packet(source_id, 1, opus_frame());
        if let VoicePacket::SourceAudio { source_state, .. } = &mut stale.packet {
            *source_state = 20;
        }
        assert_eq!(
            router.push_datagram(&stale, 10).unwrap(),
            RouteResult::DroppedStaleSourceState
        );
        assert_eq!(router.take_source_info_requests(10), vec![source_id]);
        assert!(router.take_source_info_requests(11).is_empty());

        let mut updated = source_info(source_id, false, [0x44; 16]);
        updated.state = 20;
        router.register_source(updated, 20).unwrap();
        assert_eq!(
            router.push_datagram(&stale, 21).unwrap(),
            RouteResult::Queued(InsertResult::Inserted)
        );
    }

    #[test]
    fn source_metadata_snapshot_returns_current_registered_metadata() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0xA1; 16];
        let player_id = [0xB2; 16];
        let mut info = source_info(source_id, false, player_id);
        info.name = Some("initial".into());
        router.register_source(info, 1).unwrap();

        let snapshot = router.source_info(&source_id).unwrap();
        assert_eq!(snapshot.id, source_id);
        assert_eq!(snapshot.name.as_deref(), Some("initial"));

        let mut updated = source_info(source_id, false, player_id);
        updated.name = Some("updated".into());
        router.register_source(updated, 2).unwrap();
        assert_eq!(
            router.source_info(&source_id).unwrap().name.as_deref(),
            Some("updated")
        );
        assert_eq!(router.source_infos().len(), 1);
    }

    #[test]
    fn source_metadata_refresh_requests_are_rate_limited_to_one_per_second() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x4b; 16];
        router.register_source(source_info(source_id, false, [0x44; 16]), 0).unwrap();
        let mut packet = source_packet(source_id, 1, opus_frame());
        if let VoicePacket::SourceAudio { source_state, .. } = &mut packet.packet {
            *source_state = 2;
        }
        assert_eq!(
            router.push_datagram(&packet, 100).unwrap(),
            RouteResult::Queued(InsertResult::Inserted)
        );
        assert_eq!(router.take_source_info_requests(100), vec![source_id]);
        if let VoicePacket::SourceAudio { frame, .. } = &mut packet.packet {
            frame.sequence = 2;
        }
        assert_eq!(
            router.push_datagram(&packet, 500).unwrap(),
            RouteResult::Queued(InsertResult::Inserted)
        );
        assert!(router.take_source_info_requests(500).is_empty());
        assert_eq!(router.take_source_info_requests(1_100), vec![source_id]);
    }

    #[test]
    fn unknown_source_info_requests_are_emitted_once_until_expiry() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x5a; 16];
        router.push_datagram(&source_packet(source_id, 1, opus_frame()), 10).unwrap();
        assert_eq!(router.take_source_info_requests(10), vec![source_id]);
        assert!(router.take_source_info_requests(11).is_empty());
        router.register_source(source_info(source_id, false, [0x44; 16]), 20).unwrap();
        assert!(router.take_source_info_requests(21).is_empty());
    }

    #[test]
    fn source_end_drains_final_sequence_then_resets_decoder() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x66; 16];
        router.register_source(source_info(source_id, false, [0x44; 16]), 0).unwrap();
        router.push_datagram(&source_packet(source_id, 10, opus_frame()), 10).unwrap();
        router.apply_control_packet(&ControlPacket::SourceAudioEnd { source_id, sequence: 10 }, 11).unwrap();
        assert!(matches!(router.next_playout(&source_id).unwrap(), Some(VoicePlayout::Frame(_))));
        assert_eq!(
            router.next_playout(&source_id).unwrap(),
            Some(VoicePlayout::Ended { source_id })
        );
    }

    #[test]
    fn per_player_mute_and_global_deafen_flush_remote_audio() {
        let mut router = VoiceAudioRouter::new();
        let player_id = [0x71; 16];
        let source_id = [0x72; 16];
        router.register_source(source_info(source_id, false, player_id), 0).unwrap();
        router.set_player_muted(&player_id, true).unwrap();
        assert!(router.is_source_muted(&source_id));
        assert_eq!(
            router.push_datagram(&source_packet(source_id, 1, opus_frame()), 1).unwrap(),
            RouteResult::Ignored
        );
        assert_eq!(router.next_playout(&source_id).unwrap(), None);
        router.set_player_muted(&player_id, false).unwrap();
        router.set_deafened(true).unwrap();
        assert!(router.is_deafened());
        assert_eq!(
            router.push_datagram(&source_packet(source_id, 2, opus_frame()), 2).unwrap(),
            RouteResult::Ignored
        );
        router.set_deafened(false).unwrap();
        assert!(!router.is_deafened());
    }

    #[test]
    fn udp_disconnect_flushes_audio_but_preserves_source_metadata() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x87; 16];
        router.register_source(source_info(source_id, false, [0x44; 16]), 0).unwrap();
        for sequence in 1..=3 {
            router.push_datagram(&source_packet(source_id, sequence, opus_frame()), sequence).unwrap();
        }
        router.reset_streams().unwrap();
        assert_eq!(router.source_count(), 1);
        assert_eq!(router.next_playout(&source_id).unwrap(), None);
    }

    #[test]
    fn player_disconnect_and_source_line_unregister_clean_up_streams() {
        let mut router = VoiceAudioRouter::new();
        let player = [0x77; 16];
        let source_id = [0x88; 16];
        router.register_source(source_info(source_id, true, player), 0).unwrap();
        router.apply_control_packet(&ControlPacket::PlayerDisconnect(player), 1).unwrap();
        assert_eq!(router.source_count(), 0);
        router.register_source(source_info(source_id, true, player), 2).unwrap();
        router.apply_control_packet(&ControlPacket::SourceLineUnregister([0x22; 16]), 3).unwrap();
        assert_eq!(router.source_count(), 0);
    }

    #[test]
    fn transmit_gate_combines_voice_mute_and_push_to_talk_state() {
        let mut gate = VoiceTransmitGate::new();
        assert!(gate.is_open());
        gate.set_push_to_talk_required(true);
        assert!(!gate.is_open());
        gate.set_push_to_talk_pressed(true);
        assert!(gate.is_open());
        gate.set_microphone_muted(true);
        assert!(!gate.is_open());
        gate.set_microphone_muted(false);
        gate.set_voice_enabled(false);
        assert!(!gate.is_open());
        gate.set_voice_enabled(true);
        assert!(gate.is_open());
    }


    #[test]
    fn finishing_activation_emits_end_payload_and_resets_sequence_to_one() {
        let mut capture = VoiceCapturePipeline::new(48_000, 1, 1).unwrap();
        assert!(capture.finish_activation(&[0x55;16], 16).is_none());
        let _frames = capture.encode_input(&vec![0.2; FRAME_SAMPLES + 1]).unwrap();
        assert_eq!(capture.next_sequence(), 1);
        // Simulate one successfully sent 20 ms packet.
        capture.next_sequence = 2;
        let end = capture.finish_activation(&[0x55;16], 16).unwrap();
        assert_eq!(capture.next_sequence(), 1);
        assert!(!end.is_empty());
        assert!(capture.finish_activation(&[0x55;16], 16).is_none());
    }

    #[test]
    fn capture_pipeline_assembles_numbered_twenty_ms_opus_frames() {
        let mut capture = VoiceCapturePipeline::new(48_000, 1, 1).unwrap();
        // One additional input sample is retained as the streaming resampler's look-ahead.
        let pcm = vec![0.1f32; FRAME_SAMPLES * 2 + 1];
        let frames = capture.encode_input(&pcm).unwrap();
        assert_eq!(frames.len(), 2);
        assert!(frames.iter().all(|packet| !packet.is_empty()));
        // Sequence numbers are committed only after a successful UDP send.
        assert_eq!(capture.next_sequence(), 1);
        assert!(capture.end_payload(&[0x22; 16], 32).is_none());
    }


    #[test]
    fn push_to_talk_controller_supports_hold_and_toggle_modes() {
        let mut hold = PushToTalkController::new(false);
        hold.key(true, true);
        assert!(hold.is_on());
        hold.key(false, true);
        assert!(!hold.is_on());
        hold.key(true, false);
        assert!(!hold.is_on());

        let mut toggle = PushToTalkController::new(true);
        toggle.key(true, true);
        toggle.key(false, true);
        assert!(toggle.is_on());
        toggle.key(true, true);
        assert!(!toggle.is_on());
        toggle.key(true, false);
        assert!(!toggle.is_on());
        toggle.key(true, true);
        toggle.release();
        assert!(!toggle.is_on());
    }

    #[test]
    fn runtime_completes_udp_readiness_on_first_ping_event() {
        let mut runtime = VoiceRuntime::new();
        runtime.begin();
        let mut connection = vec![1];
        connection.extend_from_slice(&[0x5a; 16]);
        connection.extend_from_slice(&[0, 9]);
        connection.extend_from_slice(b"127.0.0.1");
        connection.extend_from_slice(&25565u32.to_be_bytes());
        runtime.handle_control_payload(&connection, "26.3", "2.2.1", 0).unwrap();
        runtime.mark_udp_socket_open().unwrap();
        runtime.handle_udp_event(UdpEvent::Connected, 1).unwrap();
        assert_eq!(runtime.session().state(), horizon_voice_session::VoiceSessionState::AwaitingConfig);
    }

    #[test]
    fn combined_runtime_drives_control_handshake_and_disconnect_cleanup() {
        let mut runtime = VoiceRuntime::new();
        runtime.begin();
        assert_eq!(
            runtime.session().state(),
            horizon_voice_session::VoiceSessionState::AwaitingServer
        );
        let actions = runtime.handle_control_payload(&[2], "26.3", "2.2.1", 100).unwrap();
        assert!(matches!(actions.as_slice(), [SessionAction::SendControlPayload(_)]));
        runtime.disconnect();
        assert_eq!(
            runtime.session().state(),
            horizon_voice_session::VoiceSessionState::Disconnected
        );
        assert_eq!(runtime.audio().source_count(), 0);
    }

    #[test]
    fn raw_pcm_source_decodes_little_endian_samples() {
        let mut info = source_info([0x99; 16], false, [0x44; 16]);
        info.decoder_info = None;
        let mut router = VoiceAudioRouter::new();
        router.register_source(info, 0).unwrap();
        let packet = source_packet([0x99; 16], 1, vec![0x00, 0x40]);
        router.push_datagram(&packet, 1).unwrap();
        // End marker bypasses the normal three-packet prebuffer for a short stream.
        router.apply_control_packet(&ControlPacket::SourceAudioEnd { source_id: [0x99; 16], sequence: 1 }, 2).unwrap();
        let Some(VoicePlayout::Frame(frame)) = router.next_playout(&[0x99; 16]).unwrap() else {
            panic!("expected PCM frame");
        };
        assert!((frame.pcm[0] - 0.5).abs() < 0.001);
    }
    #[test]
    fn pending_audio_preserves_original_arrival_times_until_source_info() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x5b; 16];
        for (sequence, arrival_ms) in [(1, 100), (2, 120), (3, 140)] {
            router.push_datagram(
                &source_packet(source_id, sequence, opus_frame()),
                arrival_ms,
            ).unwrap();
        }

        // SourceInfo arrives after the packets. It must not reset their jitter
        // schedule to the metadata arrival time.
        router.register_source(source_info(source_id, false, [0x44; 16]), 300).unwrap();
        assert_eq!(router.next_playout_at(&source_id, 159).unwrap(), None);
        let Some(VoicePlayout::Frame(frame)) = router.next_playout_at(&source_id, 160).unwrap() else {
            panic!("expected first frame at the original arrival-based deadline");
        };
        assert_eq!(frame.source_id, source_id);
        assert_eq!(frame.channels, 1);
    }

    #[test]
    fn deafen_flushes_remote_audio_and_resumes_with_fresh_prebuffer() {
        let mut router = VoiceAudioRouter::new();
        let source_id = [0x6a; 16];
        router.register_source(source_info(source_id, false, [0x44; 16]), 0).unwrap();
        for sequence in 1..=3 {
            router.push_datagram(
                &source_packet(source_id, sequence, opus_frame()),
                100 + sequence * 20,
            ).unwrap();
        }

        router.set_deafened(true).unwrap();
        assert!(router.is_deafened());
        assert_eq!(router.next_playout_at(&source_id, 200).unwrap(), None);

        router.set_deafened(false).unwrap();
        assert!(!router.is_deafened());
        assert_eq!(router.next_playout_at(&source_id, 200).unwrap(), None);

        // A fresh source registration and packet sequence establish a clean
        // receive stream after deafen has discarded the previous queue.
        router.register_source(source_info(source_id, false, [0x44; 16]), 300).unwrap();
        for sequence in 1..=3 {
            router.push_datagram(
                &source_packet(source_id, sequence, opus_frame()),
                300 + sequence * 20,
            ).unwrap();
        }
        let Some(VoicePlayout::Frame(frame)) = router.next_playout_at(&source_id, 420).unwrap() else {
            panic!("expected fresh audio after deafen is released");
        };
        assert_eq!(frame.source_id, source_id);
    }
}
