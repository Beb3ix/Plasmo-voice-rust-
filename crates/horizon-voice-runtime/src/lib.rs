//! Per-source receive routing for Plasmo Voice audio.
//!
//! Feed this router decrypted SourceAudio datagrams and the corresponding
//! SourceInfo control packets. Call next_playout() once per 20 ms audio slot
//! for each active source; the host remains responsible for spatial mixing.

use std::collections::{HashMap, VecDeque};

use horizon_voice_audio::{
    AudioError, InsertResult, JitterBuffer, PlayoutFrame, VoiceDecoder, FRAME_SAMPLES,
};
use horizon_voice_protocol::{
    ControlPacket, VoicePacket, VoiceSourceExtra, VoiceSourceInfo,
};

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
            Self::MalformedPcmLength(length) => write!(f, "raw PCM payload has an odd byte count: {length}"),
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
    Ignored,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DecodedVoiceFrame {
    pub source_id: [u8; 16],
    /// Interleaved normalized f32 PCM at 48 kHz.
    pub pcm: Vec<f32>,
    pub channels: u8,
    pub distance: i16,
    pub source_state: u8,
    /// True when Opus packet-loss concealment generated this frame.
    pub packet_loss_concealment: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoicePlayout {
    Frame(DecodedVoiceFrame),
    /// The server sent SourceAudioEnd and all preceding sequence slots were drained.
    Ended { source_id: [u8; 16] },
}

enum Decoder {
    Opus(VoiceDecoder),
    RawPcm { channels: u8 },
}
impl Decoder {
    fn new(info: &VoiceSourceInfo) -> Result<Self, RouterError> {
        let channels = if info.stereo { 2 } else { 1 };
        match info.decoder_info.as_ref() {
            Some(codec) if codec.name.eq_ignore_ascii_case("opus") => {
                Ok(Self::Opus(VoiceDecoder::new(channels)?))
            }
            Some(codec) => Err(RouterError::UnsupportedCodec(codec.name.clone())),
            None => Ok(Self::RawPcm { channels }),
        }
    }

    fn channels(&self) -> u8 {
        match self { Self::Opus(decoder) => decoder.channels(), Self::RawPcm { channels } => *channels }
    }

    fn decode(&mut self, packet: Option<&[u8]>) -> Result<Vec<f32>, RouterError> {
        match self {
            Self::Opus(decoder) => Ok(decoder.decode_20ms(packet)?),
            Self::RawPcm { channels } => match packet {
                None => Ok(vec![0.0; FRAME_SAMPLES * usize::from(*channels)]),
                Some(bytes) => {
                    if bytes.len() % 2 != 0 {
                        return Err(RouterError::MalformedPcmLength(bytes.len()));
                    }
                    Ok(bytes.chunks_exact(2).map(|pair| {
                        f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0
                    }).collect())
                }
            },
        }
    }
}

struct SourceStream {
    info: VoiceSourceInfo,
    decoder: Decoder,
    jitter: JitterBuffer,
    distance: i16,
    source_state: u8,
}
impl SourceStream {
    fn new(info: VoiceSourceInfo) -> Result<Self, RouterError> {
        let decoder = Decoder::new(&info)?;
        let source_state = info.state;
        Ok(Self {
            info,
            decoder,
            jitter: JitterBuffer::new(3, 32),
            distance: 0,
            source_state,
        })
    }

    fn update(&mut self, info: VoiceSourceInfo) -> Result<(), RouterError> {
        let decoder_changed = self.info.stereo != info.stereo
            || self.info.decoder_info != info.decoder_info;
        if decoder_changed {
            self.decoder = Decoder::new(&info)?;
            self.jitter.reset();
        }
        self.source_state = info.state;
        self.info = info;
        Ok(())
    }
}

enum PendingPacket {
    Audio { sequence: i64, data: Vec<u8>, distance: i16, source_state: u8 },
    End { sequence: i64 },
}
struct PendingSource {
    created_at_ms: i64,
    packets: VecDeque<PendingPacket>,
}

/// Maintains independent decoder and jitter state for each Plasmo Voice source.
#[derive(Default)]
pub struct VoiceAudioRouter {
    sources: HashMap<[u8; 16], SourceStream>,
    pending: HashMap<[u8; 16], PendingSource>,
}
impl VoiceAudioRouter {
    pub fn new() -> Self { Self::default() }
    pub fn source_count(&self) -> usize { self.sources.len() }
    pub fn pending_source_count(&self) -> usize { self.pending.len() }
    pub fn contains_source(&self, source_id: &[u8; 16]) -> bool { self.sources.contains_key(source_id) }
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
            ControlPacket::SelfSourceInfo { source_info, .. } => {
                self.register_source(source_info.clone(), now_ms)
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
            source.update(info)?;
        } else {
            self.sources.insert(id, SourceStream::new(info)?);
        }
        if let Some(pending) = self.pending.remove(&id) {
            if now_ms.saturating_sub(pending.created_at_ms) <= PENDING_SOURCE_TTL_MS {
                for packet in pending.packets {
                    self.apply_pending(id, packet);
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
                let pending = PendingPacket::Audio {
                    sequence: frame.sequence,
                    data: frame.data.clone(),
                    distance: *distance,
                    source_state: *source_state,
                };
                if self.sources.contains_key(source_id) {
                    self.apply_pending(*source_id, pending);
                    let source = self.sources.get(source_id).expect("source checked");
                    let sequence = match &datagram.packet {
                        VoicePacket::SourceAudio { frame, .. } => frame.sequence,
                        _ => unreachable!(),
                    };
                    let _ = source;
                    let _ = sequence;
                    Ok(RouteResult::Queued(InsertResult::Inserted))
                } else {
                    let entry = self.pending.entry(*source_id).or_insert_with(|| PendingSource {
                        created_at_ms: now_ms,
                        packets: VecDeque::new(),
                    });
                    if entry.packets.len() >= MAX_PENDING_PACKETS_PER_SOURCE {
                        entry.packets.pop_front();
                    }
                    entry.packets.push_back(pending);
                    Ok(RouteResult::BufferedUntilSourceInfo)
                }
            }
            VoicePacket::Ping { .. } | VoicePacket::SelfAudioInfo { .. } => Ok(RouteResult::Ignored),
            VoicePacket::PlayerAudio { .. } => Err(RouterError::WrongPacketDirection),
        }
    }

    fn apply_pending(&mut self, source_id: [u8; 16], packet: PendingPacket) {
        let Some(source) = self.sources.get_mut(&source_id) else { return };
        match packet {
            PendingPacket::Audio { sequence, data, distance, source_state } => {
                source.jitter.insert(sequence, data);
                source.distance = distance;
                source.source_state = source_state;
            }
            PendingPacket::End { sequence } => source.jitter.mark_end(sequence),
        }
    }

    fn end_source(&mut self, source_id: [u8; 16], sequence: i64, now_ms: i64) {
        if let Some(source) = self.sources.get_mut(&source_id) {
            source.jitter.mark_end(sequence);
        } else {
            let entry = self.pending.entry(source_id).or_insert_with(|| PendingSource {
                created_at_ms: now_ms,
                packets: VecDeque::new(),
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
        let source = self.sources.get_mut(source_id)
            .ok_or(RouterError::UnknownSource(*source_id))?;
        match source.jitter.pop_next() {
            PlayoutFrame::Waiting => Ok(None),
            PlayoutFrame::Ended => {
                source.decoder = Decoder::new(&source.info)?;
                Ok(Some(VoicePlayout::Ended { source_id: *source_id }))
            }
            PlayoutFrame::Packet(packet) => {
                let pcm = source.decoder.decode(Some(&packet))?;
                Ok(Some(VoicePlayout::Frame(DecodedVoiceFrame {
                    source_id: *source_id,
                    pcm,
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
                    channels: source.decoder.channels(),
                    distance: source.distance,
                    source_state: source.source_state,
                    packet_loss_concealment: true,
                })))
            }
        }
    }

    pub fn remove_source(&mut self, source_id: &[u8; 16]) {
        self.sources.remove(source_id);
        self.pending.remove(source_id);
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

    pub fn clear(&mut self) {
        self.sources.clear();
        self.pending.clear();
    }

    fn expire_pending(&mut self, now_ms: i64) {
        self.pending.retain(|_, source| {
            now_ms.saturating_sub(source.created_at_ms) <= PENDING_SOURCE_TTL_MS
        });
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
}
