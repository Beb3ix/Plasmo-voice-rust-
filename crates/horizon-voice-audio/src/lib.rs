//! Opus framing and bounded playout buffering for native voice sessions.
//!
//! The default wire codec is 48 kHz Opus in 20 ms frames. The negotiated
//! server format can select another supported rate; this crate deliberately
//! does not own microphone or speaker devices.

use std::collections::BTreeMap;

use opus_rs::{Application, OpusDecoder, OpusEncoder};

/// Plasmo Voice's standard audio sample rate.
pub const SAMPLE_RATE: u32 = 48_000;
/// Plasmo Voice sends 20 ms frames.
pub const FRAME_DURATION_MS: u32 = 20;
/// Samples per channel in one 20 ms frame at 48 kHz.
pub const FRAME_SAMPLES: usize = (SAMPLE_RATE / 1000 * FRAME_DURATION_MS) as usize;
/// Largest encrypted or unencrypted Opus frame accepted by the surrounding protocol.
pub const MAX_FRAME_BYTES: usize = 2048;
/// The channel counts supported by the native voice path.
pub const MIN_CHANNELS: u8 = 1;
pub const MAX_CHANNELS: u8 = 2;

/// Audio parameters negotiated through Plasmo Voice's CaptureInfo/VoiceInfo.
/// Upstream computes frame size as `(sample_rate / 1000) * 20`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    sample_rate: u32,
    frame_samples: usize,
}

impl AudioFormat {
    pub fn new(sample_rate: u32) -> Result<Self, AudioError> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(AudioError::InvalidSampleRate(sample_rate));
        }
        let frame_samples = (sample_rate / 1_000 * FRAME_DURATION_MS) as usize;
        if frame_samples == 0 {
            return Err(AudioError::InvalidSampleRate(sample_rate));
        }
        Ok(Self { sample_rate, frame_samples })
    }

    pub fn sample_rate(self) -> u32 { self.sample_rate }
    pub fn frame_samples(self) -> usize { self.frame_samples }
}

impl Default for AudioFormat {
    fn default() -> Self {
        Self { sample_rate: SAMPLE_RATE, frame_samples: FRAME_SAMPLES }
    }
}

/// Errors from frame validation or the Opus codec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AudioError {
    InvalidChannels(u8),
    InvalidSampleRate(u32),
    InvalidPcmLength { expected: usize, actual: usize },
    EncodedFrameTooLarge(usize),
    UnsupportedCodec(String),
    MalformedPcmLength(usize),
    Codec(String),
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidChannels(channels) => {
                write!(f, "unsupported voice channel count: {channels}")
            }
            Self::InvalidSampleRate(rate) => {
                write!(f, "unsupported audio sample rate: {rate} Hz")
            }
            Self::InvalidPcmLength { expected, actual } => {
                write!(
                    f,
                    "invalid 20 ms PCM frame: expected {expected} samples, got {actual}"
                )
            }
            Self::EncodedFrameTooLarge(length) => {
                write!(
                    f,
                    "encoded voice frame exceeds {MAX_FRAME_BYTES} bytes: {length}"
                )
            }
            Self::UnsupportedCodec(codec) => write!(f, "unsupported voice source codec: {codec}"),
            Self::MalformedPcmLength(length) => write!(f, "malformed raw PCM payload length: {length} bytes"),
            Self::Codec(error) => write!(f, "Opus codec: {error}"),
        }
    }
}

impl std::error::Error for AudioError {}

fn validate_channels(channels: u8) -> Result<usize, AudioError> {
    if !(MIN_CHANNELS..=MAX_CHANNELS).contains(&channels) {
        return Err(AudioError::InvalidChannels(channels));
    }
    Ok(usize::from(channels))
}

/// Stateful Opus VOIP encoder using the negotiated server sample rate.
pub struct VoiceEncoder {
    encoder: OpusEncoder,
    channels: usize,
    sample_rate: u32,
    frame_samples: usize,
}

impl VoiceEncoder {
    pub fn new(channels: u8) -> Result<Self, AudioError> {
        Self::new_with_format(channels, AudioFormat::default())
    }

    pub fn new_with_format(channels: u8, format: AudioFormat) -> Result<Self, AudioError> {
        let channels = validate_channels(channels)?;
        if !matches!(format.sample_rate, 8_000 | 12_000 | 16_000 | 24_000 | 48_000) {
            return Err(AudioError::InvalidSampleRate(format.sample_rate));
        }
        let mut encoder = OpusEncoder::new(format.sample_rate as i32, channels, Application::Voip)
            .map_err(|error| AudioError::Codec(error.to_owned()))?;
        // opus-rs mirrors libopus control values as public fields.
        // A moderate VOIP bitrate; the negotiated codec profile can refine it later.
        encoder.bitrate_bps = if channels == 1 { 32_000 } else { 64_000 };
        encoder.complexity = 5;
        Ok(Self {
            encoder,
            channels,
            sample_rate: format.sample_rate,
            frame_samples: format.frame_samples,
        })
    }

    pub fn channels(&self) -> u8 { self.channels as u8 }
    pub fn sample_rate(&self) -> u32 { self.sample_rate }
    pub fn frame_samples(&self) -> usize { self.frame_samples }

    /// Encode one interleaved signed-16-bit PCM frame into an owned Opus packet.
    pub fn encode_20ms(&mut self, pcm: &[i16]) -> Result<Vec<u8>, AudioError> {
        let expected = self.frame_samples * self.channels;
        if pcm.len() != expected {
            return Err(AudioError::InvalidPcmLength {
                expected,
                actual: pcm.len(),
            });
        }
        let mut packet = vec![0u8; MAX_FRAME_BYTES];
        let written = self
            .encoder
            .encode_i16(pcm, self.frame_samples, &mut packet)
            .map_err(|error| AudioError::Codec(error.to_owned()))?;
        if written == 0 || written > MAX_FRAME_BYTES {
            return Err(AudioError::EncodedFrameTooLarge(written));
        }
        packet.truncate(written);
        Ok(packet)
    }
}

/// Stateful Opus decoder. Its output is interleaved normalized f32 PCM.
pub struct VoiceDecoder {
    decoder: OpusDecoder,
    channels: usize,
    sample_rate: u32,
    frame_samples: usize,
}

impl VoiceDecoder {
    pub fn new(channels: u8) -> Result<Self, AudioError> {
        Self::new_with_format(channels, AudioFormat::default())
    }

    pub fn new_with_format(channels: u8, format: AudioFormat) -> Result<Self, AudioError> {
        let channels = validate_channels(channels)?;
        if !matches!(format.sample_rate, 8_000 | 12_000 | 16_000 | 24_000 | 48_000) {
            return Err(AudioError::InvalidSampleRate(format.sample_rate));
        }
        let decoder = OpusDecoder::new(format.sample_rate as i32, channels)
            .map_err(|error| AudioError::Codec(error.to_owned()))?;
        Ok(Self { decoder, channels, sample_rate: format.sample_rate, frame_samples: format.frame_samples })
    }

    pub fn channels(&self) -> u8 { self.channels as u8 }
    pub fn sample_rate(&self) -> u32 { self.sample_rate }
    pub fn frame_samples(&self) -> usize { self.frame_samples }

    /// Decode one Opus frame. Pass None for a missing frame to invoke Opus PLC.
    /// The output buffer reserves the negotiated 20 ms frame size.
    pub fn decode_20ms(&mut self, packet: Option<&[u8]>) -> Result<Vec<f32>, AudioError> {
        let input = packet.unwrap_or(&[]);
        if input.len() > MAX_FRAME_BYTES {
            return Err(AudioError::EncodedFrameTooLarge(input.len()));
        }
        let mut pcm = vec![0.0f32; self.frame_samples * self.channels];
        let decoded = self
            .decoder
            .decode(input, self.frame_samples, &mut pcm)
            .map_err(|error| AudioError::Codec(error.to_owned()))?;
        let decoded_samples = decoded
            .checked_mul(self.channels)
            .ok_or_else(|| AudioError::Codec("decoded sample count overflow".into()))?;
        if decoded_samples > pcm.len() {
            return Err(AudioError::Codec(
                "decoder returned an invalid sample count".into(),
            ));
        }
        pcm.truncate(decoded_samples);
        Ok(pcm)
    }
}

/// Per-source decoder selected from Plasmo Voice SourceInfo metadata.
/// A missing codec descriptor means signed 16-bit little-endian PCM.
pub enum VoiceSourceDecoder {
    Opus(VoiceDecoder),
    RawPcm { channels: usize, format: AudioFormat },
}

impl VoiceSourceDecoder {
    /// codec_name=None selects raw PCM. The upstream codec registry uses
    /// case-sensitive names; `opus` is currently the supported named codec.
    pub fn new(channels: u8, codec_name: Option<&str>) -> Result<Self, AudioError> {
        Self::new_with_format(channels, codec_name, AudioFormat::default())
    }

    pub fn new_with_format(
        channels: u8,
        codec_name: Option<&str>,
        format: AudioFormat,
    ) -> Result<Self, AudioError> {
        let channels = validate_channels(channels)?;
        match codec_name {
            Some("opus") => {
                Ok(Self::Opus(VoiceDecoder::new_with_format(channels as u8, format)?))
            }
            Some(name) => Err(AudioError::UnsupportedCodec(name.to_owned())),
            None => Ok(Self::RawPcm { channels, format }),
        }
    }

    pub fn channels(&self) -> u8 {
        match self {
            Self::Opus(decoder) => decoder.channels(),
            Self::RawPcm { channels, .. } => *channels as u8,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        match self {
            Self::Opus(decoder) => decoder.sample_rate(),
            Self::RawPcm { format, .. } => format.sample_rate,
        }
    }

    pub fn frame_samples(&self) -> usize {
        match self {
            Self::Opus(decoder) => decoder.frame_samples(),
            Self::RawPcm { format, .. } => format.frame_samples,
        }
    }

    /// Upstream Plasmo Voice performs Opus PLC for mono sources only.
    pub fn uses_packet_loss_concealment(&self) -> bool {
        matches!(self, Self::Opus(decoder) if decoder.channels() == 1)
    }

    /// Decode one negotiated 20 ms source frame. None invokes Opus PLC or silence for PCM.
    pub fn decode_20ms(&mut self, packet: Option<&[u8]>) -> Result<Vec<f32>, AudioError> {
        match self {
            Self::Opus(decoder) => {
                // Upstream only invokes Opus PLC for mono sources; stereo gaps are silent.
                if packet.is_none() && decoder.channels() == 2 {
                    Ok(vec![0.0; decoder.frame_samples() * 2])
                } else {
                    decoder.decode_20ms(packet)
                }
            }
            Self::RawPcm { channels, format } => match packet {
                None => Ok(vec![0.0; format.frame_samples * *channels]),
                Some(bytes) => {
                    let samples = bytes.len() / 2;
                    if bytes.len() % 2 != 0 || samples % *channels != 0 {
                        return Err(AudioError::MalformedPcmLength(bytes.len()));
                    }
                    Ok(bytes
                        .chunks_exact(2)
                        .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0)
                        .collect())
                }
            },
        }
    }
}

/// Stateful linear PCM resampler feeding a negotiated Opus clock.
pub struct PcmResampler {
    input_rate: u32,
    output_rate: u32,
    channels: usize,
    phase: f64,
    pending: Vec<f32>,
}

impl PcmResampler {
    pub fn new(input_rate: u32, channels: u8) -> Result<Self, AudioError> {
        Self::new_with_output_rate(input_rate, SAMPLE_RATE, channels)
    }

    pub fn new_with_output_rate(
        input_rate: u32,
        output_rate: u32,
        channels: u8,
    ) -> Result<Self, AudioError> {
        let channels = validate_channels(channels)?;
        if !(8_000..=192_000).contains(&input_rate) {
            return Err(AudioError::InvalidSampleRate(input_rate));
        }
        if !(8_000..=192_000).contains(&output_rate) {
            return Err(AudioError::InvalidSampleRate(output_rate));
        }
        Ok(Self {
            input_rate,
            output_rate,
            channels,
            phase: 0.0,
            pending: Vec::new(),
        })
    }

    /// Convert interleaved input PCM to the negotiated output sample rate, preserving
    /// mono/stereo layout. One input sample of look-ahead is retained for
    /// linear interpolation across callback boundaries.
    pub fn process(&mut self, input: &[f32]) -> Result<Vec<f32>, AudioError> {
        if input.len() % self.channels != 0 {
            return Err(AudioError::InvalidPcmLength {
                expected: input.len() + (self.channels - input.len() % self.channels),
                actual: input.len(),
            });
        }
        if input.iter().any(|sample| !sample.is_finite()) {
            return Err(AudioError::Codec("non-finite microphone sample".into()));
        }
        self.pending.extend_from_slice(input);
        let frames = self.pending.len() / self.channels;
        if frames < 2 {
            return Ok(Vec::new());
        }

        let step = f64::from(self.input_rate) / f64::from(self.output_rate);
        let estimated = ((frames as f64 - self.phase) / step).ceil() as usize;
        let mut output = Vec::with_capacity(estimated * self.channels);
        while self.phase < frames as f64 {
            let index = self.phase.floor() as usize;
            let next_index = (index + 1).min(frames - 1);
            let fraction = (self.phase - index as f64) as f32;
            for channel in 0..self.channels {
                let first = self.pending[index * self.channels + channel];
                let next = self.pending[next_index * self.channels + channel];
                output.push(first * (1.0 - fraction) + next * fraction);
            }
            self.phase += step;
        }

        let consumed = (self.phase.floor() as usize).min(frames);
        if consumed > 0 {
            self.pending.drain(..consumed * self.channels);
            self.phase -= consumed as f64;
        }
        Ok(output)
    }

    pub fn channels(&self) -> u8 {
        self.channels as u8
    }

    pub fn input_rate(&self) -> u32 { self.input_rate }
    pub fn output_rate(&self) -> u32 { self.output_rate }
}

/// Capture-side frame assembler: resample device PCM, convert to signed 16-bit,
/// and encode complete 20 ms Opus packets.
pub struct VoiceCaptureEncoder {
    resampler: PcmResampler,
    encoder: VoiceEncoder,
    input_channels: usize,
    channels: usize,
    pending: Vec<i16>,
}

impl VoiceCaptureEncoder {
    /// Preserve the input device's channel count in the encoded Opus stream.
    pub fn new(input_rate: u32, channels: u8) -> Result<Self, AudioError> {
        Self::new_with_channels(input_rate, channels, channels)
    }

    /// Build a capture encoder that can downmix stereo devices to mono when the
    /// server's selected activation does not support stereo transmission.
    pub fn new_with_channels(
        input_rate: u32,
        input_channels: u8,
        output_channels: u8,
    ) -> Result<Self, AudioError> {
        Self::new_with_format(input_rate, input_channels, output_channels, AudioFormat::default())
    }

    pub fn new_with_format(
        input_rate: u32,
        input_channels: u8,
        output_channels: u8,
        format: AudioFormat,
    ) -> Result<Self, AudioError> {
        let input_channels = validate_channels(input_channels)?;
        let channels = validate_channels(output_channels)?;
        Ok(Self {
            resampler: PcmResampler::new_with_output_rate(input_rate, format.sample_rate, input_channels as u8)?,
            encoder: VoiceEncoder::new_with_format(channels as u8, format)?,
            input_channels,
            channels,
            pending: Vec::new(),
        })
    }

    /// Feed arbitrary input callback chunks. Returns zero or more complete
    /// encrypted-ready Opus payloads; packet encryption is applied by the UDP layer.
    pub fn encode_ready_frames(&mut self, input: &[f32]) -> Result<Vec<Vec<u8>>, AudioError> {
        let resampled = self.resampler.process(input)?;
        let adapted = match (self.input_channels, self.channels) {
            (2, 1) => resampled
                .chunks_exact(2)
                .map(|pair| (pair[0] + pair[1]) * 0.5)
                .collect::<Vec<_>>(),
            (1, 2) => resampled
                .into_iter()
                .flat_map(|sample| [sample, sample])
                .collect::<Vec<_>>(),
            _ => resampled,
        };
        self.pending.extend(adapted.into_iter().map(|sample| {
            let sample = sample.clamp(-1.0, 1.0);
            if sample <= -1.0 {
                i16::MIN
            } else {
                (sample * f32::from(i16::MAX)).round() as i16
            }
        }));

        let frame_len = self.encoder.frame_samples() * self.channels;
        let mut frames = Vec::new();
        while self.pending.len() >= frame_len {
            let frame = self.pending.drain(..frame_len).collect::<Vec<_>>();
            frames.push(self.encoder.encode_20ms(&frame)?);
        }
        // Keep the frame assembler bounded if the network/game thread stalls.
        const MAX_PENDING_FRAMES: usize = 8;
        if self.pending.len() > frame_len * MAX_PENDING_FRAMES {
            let keep = frame_len * 2;
            let discard = self.pending.len() - keep;
            self.pending.drain(..discard);
        }
        Ok(frames)
    }

    pub fn channels(&self) -> u8 { self.channels as u8 }
    pub fn sample_rate(&self) -> u32 { self.encoder.sample_rate() }
    pub fn frame_samples(&self) -> usize { self.encoder.frame_samples() }
}

/// Result of requesting the next 20 ms playout slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayoutFrame {
    /// Not enough packets have arrived to start playout, or the queue is empty
    /// before its initial prebuffer has filled.
    Waiting,
    /// The next in-order encoded Opus frame.
    Packet(Vec<u8>),
    /// The next sequence number did not arrive; the caller should invoke Opus PLC.
    Lost,
    /// The source's end marker has been consumed; reset decoder state for a future stream.
    Ended,
}

/// Result of inserting a frame into a jitter buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertResult {
    Inserted,
    Duplicate,
    Late,
    Full,
    TooFarAhead,
}

/// Bounded, sequence-aware jitter buffer for one remote voice source.
///
/// Playout starts after prebuffer_frames distinct packets have accumulated.
/// Once started, each call to pop_next advances exactly one 20 ms slot;
/// a missing sequence yields Lost, allowing the decoder to run PLC.
pub struct JitterBuffer {
    frames: BTreeMap<i64, Vec<u8>>,
    next_sequence: Option<i64>,
    prebuffer_frames: usize,
    capacity: usize,
    end_sequence: Option<i64>,
    consecutive_losses: usize,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new(3, 32)
    }
}

impl JitterBuffer {
    /// Create a jitter buffer with a startup prebuffer and a hard packet cap.
    /// The prebuffer is clamped to 1..=capacity; capacity is clamped to at least 1.
    pub fn new(prebuffer_frames: usize, capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            frames: BTreeMap::new(),
            next_sequence: None,
            prebuffer_frames: prebuffer_frames.clamp(1, capacity),
            capacity,
            end_sequence: None,
            consecutive_losses: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn is_playing(&self) -> bool {
        self.next_sequence.is_some()
    }

    pub fn end_sequence(&self) -> Option<i64> {
        self.end_sequence
    }

    /// Sequence number that the next playout slot will consume.
    pub fn next_sequence(&self) -> Option<i64> {
        self.next_sequence
    }

    /// Insert an encoded frame. Old, duplicate and unbounded-future packets
    /// are discarded without allocating unbounded queue memory.
    pub fn insert(&mut self, sequence: i64, packet: Vec<u8>) -> InsertResult {
        if self.end_sequence.is_some_and(|end| sequence > end) {
            self.reset();
        }
        if packet.is_empty() || packet.len() > MAX_FRAME_BYTES {
            return InsertResult::TooFarAhead;
        }
        if let Some(next) = self.next_sequence {
            if sequence < next {
                return InsertResult::Late;
            }
            let distance = i128::from(sequence) - i128::from(next);
            if distance >= self.capacity as i128 {
                return InsertResult::TooFarAhead;
            }
        }
        if self.frames.contains_key(&sequence) {
            return InsertResult::Duplicate;
        }
        if self.frames.len() >= self.capacity {
            return InsertResult::Full;
        }
        self.frames.insert(sequence, packet);
        InsertResult::Inserted
    }

    /// Mark the final sequence number received in a source stream. The end
    /// marker is consumed after that sequence (including PLC for missing frames).
    pub fn mark_end(&mut self, sequence: i64) {
        let anchor = self.next_sequence.or_else(|| self.frames.keys().next().copied());
        let capacity = i64::try_from(self.capacity).unwrap_or(i64::MAX);
        let bounded = anchor.map_or(sequence, |next| {
            sequence.min(next.saturating_add(capacity))
        });
        self.end_sequence = Some(bounded);
    }

    /// Pop one 20 ms playout slot.
    pub fn pop_next(&mut self) -> PlayoutFrame {
        if self.frames.is_empty() && self.next_sequence.is_none() && self.end_sequence.is_some() {
            self.reset();
            return PlayoutFrame::Ended;
        }
        if self.next_sequence.is_some_and(|next| self.end_sequence.is_some_and(|end| next > end)) {
            self.reset();
            return PlayoutFrame::Ended;
        }
        let next = match self.next_sequence {
            Some(next) => next,
            None => {
                if self.frames.len() < self.prebuffer_frames && self.end_sequence.is_none() {
                    return PlayoutFrame::Waiting;
                }
                let Some(first) = self.frames.keys().next().copied() else {
                    return PlayoutFrame::Waiting;
                };
                self.next_sequence = Some(first);
                first
            }
        };

        self.next_sequence = Some(next.saturating_add(1));
        if let Some(packet) = self.frames.remove(&next) {
            self.consecutive_losses = 0;
            return PlayoutFrame::Packet(packet);
        }

        let next_buffered = self.frames.keys().next().copied();
        if let Some(future) = next_buffered {
            if self.consecutive_losses >= 5 {
                self.next_sequence = Some(future);
                self.consecutive_losses = 0;
                return self.pop_next();
            }
            self.consecutive_losses += 1;
            return PlayoutFrame::Lost;
        }

        if let Some(end) = self.end_sequence {
            if self.consecutive_losses >= 5 {
                self.next_sequence = Some(end.saturating_add(1));
                self.reset();
                return PlayoutFrame::Ended;
            }
            self.consecutive_losses += 1;
            return PlayoutFrame::Lost;
        }

        // Do not synthesize PLC forever when the network simply has no new
        // packet yet. Wait until a later sequence proves that a frame was lost.
        self.next_sequence = Some(next);
        PlayoutFrame::Waiting
    }

    /// Drop queued packets and restart prebuffering (e.g. after source recreation).
    pub fn reset(&mut self) {
        self.frames.clear();
        self.next_sequence = None;
        self.end_sequence = None;
        self.consecutive_losses = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm_frame(channels: usize) -> Vec<i16> {
        (0..FRAME_SAMPLES * channels)
            .map(|index| {
                let phase = (index / channels) as f32 / SAMPLE_RATE as f32;
                (phase * std::f32::consts::TAU * 440.0)
                    .sin()
                    .mul_add(12_000.0, 0.0) as i16
            })
            .collect()
    }

    #[test]
    fn source_decoder_decodes_raw_pcm_and_silences_missing_frames() {
        let mut mono = VoiceSourceDecoder::new(1, None).unwrap();
        let decoded = mono.decode_20ms(Some(&[0x00, 0x40, 0x00, 0xC0])).unwrap();
        assert_eq!(decoded, vec![0.5, -0.5]);
        assert_eq!(mono.decode_20ms(None).unwrap(), vec![0.0; FRAME_SAMPLES]);

        let mut stereo = VoiceSourceDecoder::new(2, None).unwrap();
        let decoded = stereo.decode_20ms(Some(&[0x00, 0x20, 0x00, 0xE0])).unwrap();
        assert_eq!(decoded, vec![0.25, -0.25]);
        assert!(matches!(
            stereo.decode_20ms(Some(&[0x01])),
            Err(AudioError::MalformedPcmLength(1))
        ));
        assert!(matches!(
            stereo.decode_20ms(Some(&[0x01, 0x00])),
            Err(AudioError::MalformedPcmLength(2))
        ));
    }

    #[test]
    fn source_decoder_selects_opus_and_rejects_unknown_codecs() {
        let mut opus = VoiceSourceDecoder::new(1, Some("opus")).unwrap();
        let mut encoder = VoiceEncoder::new(1).unwrap();
        let packet = encoder.encode_20ms(&vec![0; FRAME_SAMPLES]).unwrap();
        assert_eq!(opus.decode_20ms(Some(&packet)).unwrap().len(), FRAME_SAMPLES);
        assert!(matches!(
            VoiceSourceDecoder::new(1, Some("speex")),
            Err(AudioError::UnsupportedCodec(ref codec)) if codec == "speex"
        ));
        assert!(matches!(
            VoiceSourceDecoder::new(1, Some("Opus")),
            Err(AudioError::UnsupportedCodec(ref codec)) if codec == "Opus"
        ));

        let mut stereo = VoiceSourceDecoder::new(2, Some("opus")).unwrap();
        assert_eq!(stereo.decode_20ms(None).unwrap(), vec![0.0; FRAME_SAMPLES * 2]);
    }

    #[test]
    fn negotiated_sample_rate_and_frame_size_drive_pcm_opus_and_capture() {
        let format = AudioFormat::new(24_000).unwrap();
        assert_eq!(format.frame_samples, 480);

        let mut raw = VoiceSourceDecoder::new_with_format(1, None, format).unwrap();
        assert_eq!(raw.sample_rate(), 24_000);
        assert_eq!(raw.frame_samples(), 480);
        assert_eq!(raw.decode_20ms(None).unwrap().len(), 480);

        let mut encoder = VoiceEncoder::new_with_format(1, format).unwrap();
        let packet = encoder.encode_20ms(&vec![0; 480]).unwrap();
        let mut opus = VoiceSourceDecoder::new_with_format(1, Some("opus"), format).unwrap();
        let decoded = opus.decode_20ms(Some(&packet)).unwrap();
        assert_eq!(decoded.len(), 480);

        let mut capture = VoiceCaptureEncoder::new_with_format(44_100, 1, 1, format).unwrap();
        let encoded = capture.encode_ready_frames(&vec![0.25; 882]).unwrap();
        assert_eq!(encoded.len(), 1);
        assert_eq!(capture.sample_rate(), 24_000);
        assert_eq!(capture.frame_samples(), 480);

        // Plasmo Voice 2.2.2 computes this using integer division before * 20.
        assert_eq!(AudioFormat::new(44_100).unwrap().frame_samples, 880);
    }

    #[test]
    fn encodes_and_decodes_mono_and_stereo_twenty_ms_frames() {
        for channels in [1u8, 2] {
            let pcm = pcm_frame(usize::from(channels));
            let mut encoder = VoiceEncoder::new(channels).unwrap();
            let packet = encoder.encode_20ms(&pcm).unwrap();
            assert!(!packet.is_empty());
            assert!(packet.len() <= MAX_FRAME_BYTES);

            let mut decoder = VoiceDecoder::new(channels).unwrap();
            let decoded = decoder.decode_20ms(Some(&packet)).unwrap();
            assert_eq!(decoded.len(), FRAME_SAMPLES * usize::from(channels));
            assert!(decoded.iter().all(|sample| sample.is_finite()));
        }
    }

    #[test]
    fn rejects_invalid_channel_counts_and_frame_lengths() {
        assert!(matches!(
            VoiceEncoder::new(0),
            Err(AudioError::InvalidChannels(0))
        ));
        assert!(matches!(
            VoiceDecoder::new(3),
            Err(AudioError::InvalidChannels(3))
        ));
        let mut encoder = VoiceEncoder::new(1).unwrap();
        assert_eq!(
            encoder.encode_20ms(&[0; FRAME_SAMPLES - 1]),
            Err(AudioError::InvalidPcmLength {
                expected: FRAME_SAMPLES,
                actual: FRAME_SAMPLES - 1,
            })
        );
    }

    #[test]
    fn resamples_44100_hz_mono_into_complete_20ms_opus_frames() {
        let mut capture = VoiceCaptureEncoder::new(44_100, 1).unwrap();
        let tone = |frames: usize| {
            (0..frames)
                .map(|index| {
                    let t = index as f32 / 44_100.0;
                    (std::f32::consts::TAU * 440.0 * t).sin() * 0.5
                })
                .collect::<Vec<_>>()
        };
        let mut encoded = capture.encode_ready_frames(&tone(882)).unwrap();
        assert_eq!(encoded.len(), 1);
        encoded.extend(capture.encode_ready_frames(&tone(882)).unwrap());
        assert_eq!(encoded.len(), 2);
        assert!(
            encoded
                .iter()
                .all(|packet| !packet.is_empty() && packet.len() <= MAX_FRAME_BYTES)
        );
    }

    #[test]
    fn resamples_stereo_and_rejects_bad_input() {
        let mut resampler = PcmResampler::new(48_000, 2).unwrap();
        let input = (0..961).flat_map(|_| [0.25f32, -0.25]).collect::<Vec<_>>();
        let output = resampler.process(&input).unwrap();
        assert_eq!(output.len() % 2, 0);
        assert!(output.len() >= 1_900);
        assert!(PcmResampler::new(4_000, 1).is_err());
        assert!(resampler.process(&[0.0]).is_err());
    }

    #[test]
    fn capture_encoder_downmixes_when_server_activation_is_mono_only() {
        let mut capture = VoiceCaptureEncoder::new_with_channels(48_000, 2, 1).unwrap();
        let stereo = (0..FRAME_SAMPLES)
            .flat_map(|_| [0.5f32, -0.5f32])
            .collect::<Vec<_>>();
        let packets = capture.encode_ready_frames(&stereo).unwrap();
        assert_eq!(capture.channels(), 1);
        assert_eq!(packets.len(), 1);
        let mut decoder = VoiceDecoder::new(1).unwrap();
        assert_eq!(
            decoder.decode_20ms(Some(&packets[0])).unwrap().len(),
            FRAME_SAMPLES
        );
    }

    #[test]
    fn capture_encoder_can_duplicate_mono_for_stereo_activation() {
        let mut capture = VoiceCaptureEncoder::new_with_channels(48_000, 1, 2).unwrap();
        let mono = vec![0.25f32; FRAME_SAMPLES];
        let packets = capture.encode_ready_frames(&mono).unwrap();
        assert_eq!(capture.channels(), 2);
        assert_eq!(packets.len(), 1);
        let mut decoder = VoiceDecoder::new(2).unwrap();
        assert_eq!(
            decoder.decode_20ms(Some(&packets[0])).unwrap().len(),
            FRAME_SAMPLES * 2
        );
    }

    #[test]
    fn decoder_uses_packet_loss_concealment_for_missing_frames() {
        let mut decoder = VoiceDecoder::new(1).unwrap();
        let recovered = decoder.decode_20ms(None).unwrap();
        assert_eq!(recovered.len(), FRAME_SAMPLES);
        assert!(recovered.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn jitter_buffer_reorders_packets_and_waits_for_prebuffer() {
        let mut buffer = JitterBuffer::new(3, 8);
        assert_eq!(buffer.insert(10, vec![10]), InsertResult::Inserted);
        assert_eq!(buffer.insert(12, vec![12]), InsertResult::Inserted);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Waiting);
        assert_eq!(buffer.insert(11, vec![11]), InsertResult::Inserted);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![10]));
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![11]));
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![12]));
    }

    #[test]
    fn jitter_buffer_reports_loss_and_rejects_late_duplicate_and_far_packets() {
        let mut buffer = JitterBuffer::new(2, 8);
        assert_eq!(buffer.insert(20, vec![20]), InsertResult::Inserted);
        assert_eq!(buffer.insert(21, vec![21]), InsertResult::Inserted);
        assert_eq!(buffer.insert(21, vec![0]), InsertResult::Duplicate);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![20]));
        assert_eq!(buffer.insert(20, vec![0]), InsertResult::Late);
        assert_eq!(buffer.insert(30, vec![30]), InsertResult::TooFarAhead);
        assert_eq!(buffer.insert(23, vec![23]), InsertResult::Inserted);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![21]));
        assert_eq!(buffer.pop_next(), PlayoutFrame::Lost);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![23]));
    }

    #[test]
    fn jitter_buffer_waits_without_future_packets_and_limits_plc_bursts() {
        let mut buffer = JitterBuffer::new(1, 16);
        assert_eq!(buffer.insert(1, vec![1]), InsertResult::Inserted);
        assert_eq!(buffer.insert(10, vec![10]), InsertResult::Inserted);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![1]));
        for _ in 0..5 {
            assert_eq!(buffer.pop_next(), PlayoutFrame::Lost);
        }
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![10]));
        assert_eq!(buffer.pop_next(), PlayoutFrame::Waiting);
    }

    #[test]
    fn jitter_buffer_has_a_hard_capacity_and_can_reset() {
        let mut buffer = JitterBuffer::new(2, 2);
        assert_eq!(buffer.insert(1, vec![1]), InsertResult::Inserted);
        assert_eq!(buffer.insert(2, vec![2]), InsertResult::Inserted);
        assert_eq!(buffer.insert(3, vec![3]), InsertResult::Full);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![1]));
        buffer.reset();
        assert!(!buffer.is_playing());
        assert_eq!(buffer.len(), 0);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Waiting);
    }
    
    #[test]
    fn packet_after_source_end_starts_a_fresh_jitter_stream() {
        let mut buffer = JitterBuffer::new(3, 8);
        assert_eq!(buffer.insert(10, vec![10]), InsertResult::Inserted);
        buffer.mark_end(10);
        assert_eq!(buffer.end_sequence(), Some(10));
        assert_eq!(buffer.insert(11, vec![11]), InsertResult::Inserted);
        assert_eq!(buffer.end_sequence(), None);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Waiting);
    }

    #[test]
    fn jitter_buffer_drains_through_end_sequence_then_signals_end() {
        let mut buffer = JitterBuffer::new(3, 8);
        assert_eq!(buffer.insert(10, vec![10]), InsertResult::Inserted);
        buffer.mark_end(11);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![10]));
        assert_eq!(buffer.pop_next(), PlayoutFrame::Lost);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Ended);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Waiting);
    }

    #[test]
    fn jitter_buffer_end_marker_can_finish_an_empty_stream() {
        let mut buffer = JitterBuffer::default();
        buffer.mark_end(0);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Ended);
        assert_eq!(buffer.len(), 0);
    }

    #[test]
    fn jitter_buffer_bounds_plc_gap_before_end_marker() {
        let mut buffer = JitterBuffer::new(1, 2);
        assert_eq!(buffer.insert(1, vec![1]), InsertResult::Inserted);
        buffer.mark_end(10_000);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Packet(vec![1]));
        assert_eq!(buffer.pop_next(), PlayoutFrame::Lost);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Lost);
        assert_eq!(buffer.pop_next(), PlayoutFrame::Ended);
    }
}
