//! Opus framing and bounded playout buffering for native voice sessions.
//!
//! The default wire codec is 48 kHz Opus in 20 ms frames. The negotiated
//! server format can select another supported rate; this crate deliberately
//! does not own microphone or speaker devices.

use std::collections::{BTreeMap, VecDeque};

pub mod activation;
pub mod dsp;

use activation::VoiceActivation;
use dsp::NoiseSuppressor;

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
    InvalidSpatialConfig,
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
            Self::InvalidSpatialConfig => f.write_str("invalid spatial audio configuration"),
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

/// Stateful output-driven PCM resampler feeding a negotiated Opus clock.
///
/// This follows Earshot's streaming linear interpolator: it holds a two-sample
/// window and carries fractional phase across callback boundaries. The next
/// source sample is retained as look-ahead rather than clamping interpolation
/// to the last sample of each callback, preventing periodic boundary repeats.
pub struct PcmResampler {
    input_rate: u32,
    output_rate: u32,
    channels: usize,
    step: f64,
    phase: f64,
    previous: Option<[f32; 2]>,
    next: Option<[f32; 2]>,
    pending: VecDeque<[f32; 2]>,
}

impl PcmResampler {
    pub fn new(input_rate: u32, channels: u8) -> Result<Self, AudioError> {
        Self::new_with_output_rate(input_rate, SAMPLE_RATE, channels)
    }

    pub fn new_with_output_rate(input_rate: u32, output_rate: u32, channels: u8) -> Result<Self, AudioError> {
        let channels = validate_channels(channels)?;
        if !(8_000..=192_000).contains(&input_rate) {
            return Err(AudioError::InvalidSampleRate(input_rate));
        }
        if !(8_000..=192_000).contains(&output_rate) {
            return Err(AudioError::InvalidSampleRate(output_rate));
        }
        Ok(Self {
            input_rate, output_rate, channels,
            step: f64::from(input_rate) / f64::from(output_rate),
            phase: 0.0, previous: None, next: None,
            pending: VecDeque::new(),
        })
    }

    /// Convert an arbitrary interleaved input chunk. One source sample is retained
    /// as look-ahead so interpolation remains continuous across callback boundaries.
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
        for frame in input.chunks_exact(self.channels) {
            self.pending.push_back([frame[0], if self.channels == 2 { frame[1] } else { 0.0 }]);
        }

        let available = self.pending.len()
            + usize::from(self.previous.is_some())
            + usize::from(self.next.is_some());
        let capacity = ((available as f64 / self.step).ceil() as usize)
            .saturating_add(2).saturating_mul(self.channels);
        let mut output = Vec::with_capacity(capacity);
        while let Some(frame) = self.next_output_frame() {
            output.push(frame[0]);
            if self.channels == 2 { output.push(frame[1]); }
        }
        Ok(output)
    }

    fn next_output_frame(&mut self) -> Option<[f32; 2]> {
        if self.previous.is_none() { self.previous = self.pending.pop_front(); }
        if self.next.is_none() { self.next = self.pending.pop_front(); }
        while self.phase >= 1.0 {
            let incoming = self.pending.pop_front()?;
            self.previous = self.next;
            self.next = Some(incoming);
            self.phase -= 1.0;
        }
        let a = self.previous?;
        let b = self.next?;
        let t = self.phase as f32;
        let output = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        self.phase += self.step;
        Some(output)
    }

    pub fn channels(&self) -> u8 { self.channels as u8 }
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
    pending: Vec<f32>,
    noise_suppressor: Option<NoiseSuppressor>,
    voice_activation: Option<VoiceActivation>,
    last_input_level_dbfs: f32,
    microphone_gain: f32,
    voice_active: bool,
    voice_end_pending: bool,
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
            noise_suppressor: Some(NoiseSuppressor::new(format.sample_rate, format.frame_samples, channels as u8)
                .map_err(|error| AudioError::Codec(error.to_owned()))?),
            voice_activation: None,
            last_input_level_dbfs: -127.0,
            microphone_gain: 1.0,
            voice_active: false,
            voice_end_pending: false,
        })
    }

    /// Enable or disable Earshot-style high-pass/adaptive noise suppression.
    pub fn set_noise_suppression(&mut self, enabled: bool) {
        self.noise_suppressor = if enabled {
            NoiseSuppressor::new(self.encoder.sample_rate(), self.encoder.frame_samples(), self.channels as u8).ok()
        } else { None };
    }

    pub fn noise_suppression_enabled(&self) -> bool { self.noise_suppressor.is_some() }
    pub fn noise_floor_dbfs(&self) -> Option<f32> {
        self.noise_suppressor.as_ref().map(NoiseSuppressor::floor_dbfs)
    }

    /// Enable voice activation with a dBFS threshold. Passing None disables VAD
    /// and leaves push-to-talk/host gating in control.
    pub fn set_voice_activation(&mut self, threshold_dbfs: Option<f32>, hold_frames: u32) -> Result<(), AudioError> {
        if self.voice_active && threshold_dbfs.is_none() {
            self.voice_active = false;
            self.voice_end_pending = true;
        }
        self.voice_activation = match threshold_dbfs {
            Some(threshold) => Some(
                VoiceActivation::new(threshold, hold_frames)
                    .map_err(|error| AudioError::Codec(error.to_owned()))?
            ),
            None => None,
        };
        Ok(())
    }

    pub fn voice_activation_threshold_dbfs(&self) -> Option<f32> {
        self.voice_activation.as_ref().map(VoiceActivation::threshold_dbfs)
    }

    /// True when the VAD has ended a previously active voice segment.
    pub fn voice_end_pending(&self) -> bool { self.voice_end_pending }

    /// Acknowledge an activation end after its TCP PlayerAudioEnd was queued.
    pub fn acknowledge_voice_end(&mut self) { self.voice_end_pending = false; }

    pub fn is_voice_active(&self) -> bool { self.voice_active }

    pub fn input_level_dbfs(&self) -> f32 { self.last_input_level_dbfs }

    pub fn set_microphone_gain(&mut self, gain: f32) -> Result<(), AudioError> {
        if !gain.is_finite() || !(0.0..=2.0).contains(&gain) {
            return Err(AudioError::Codec("microphone gain must be finite and between 0 and 2".into()));
        }
        self.microphone_gain = gain;
        Ok(())
    }

    pub fn microphone_gain(&self) -> f32 { self.microphone_gain }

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
        let gain = self.microphone_gain;
        self.pending.extend(adapted.into_iter().map(|sample| (sample * gain).clamp(-1.0, 1.0)));

        let frame_len = self.encoder.frame_samples() * self.channels;
        let mut frames = Vec::new();
        while self.pending.len() >= frame_len {
            let mut frame = self.pending.drain(..frame_len).collect::<Vec<_>>();
            self.last_input_level_dbfs = activation::level_dbfs(&frame);
            if let Some(suppressor) = self.noise_suppressor.as_mut() {
                suppressor.process(&mut frame)
                    .map_err(|error| AudioError::Codec(error.to_owned()))?;
            }
            let should_transmit = self.voice_activation.as_mut()
                .is_none_or(|activation| activation.should_transmit(&frame));
            if !should_transmit {
                if self.voice_active {
                    self.voice_active = false;
                    self.voice_end_pending = true;
                }
                continue;
            }
            if self.voice_activation.is_some() { self.voice_active = true; }
            let pcm = frame.into_iter().map(|sample| {
                if sample <= -1.0 { i16::MIN }
                else { (sample * f32::from(i16::MAX)).round() as i16 }
            }).collect::<Vec<_>>();
            frames.push(self.encoder.encode_20ms(&pcm)?);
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

/// One queued frame together with its monotonic network-arrival timestamp.
#[derive(Clone, Debug)]
struct TimedFrame {
    packet: Vec<u8>,
    arrival_ms: i64,
}

/// Bounded, time-aware Plasmo Voice jitter buffer for one remote source.
///
/// Scheduling mirrors Plasmo Voice 2.2.2 StaticJitterBuffer: a packet is
/// eligible at anchor_time + sequence_delta * 20ms + configured delay. Missing
/// frames are concealed on 20ms slots, stale holes trigger re-anchoring, and
/// PLC bursts are capped.
pub struct JitterBuffer {
    frames: BTreeMap<i64, TimedFrame>,
    next_sequence: Option<i64>,
    legacy_prebuffer_frames: usize,
    capacity: usize,
    end_sequence: Option<i64>,
    consecutive_losses: usize,
    delay_ms: i64,
    stale_threshold_ms: i64,
    max_plc_packets: usize,
    stale_hole_ms: i64,
    stream_restart_gap_ms: i64,
    anchor_time_ms: Option<i64>,
    anchor_sequence: i64,
    last_sequence: i64,
    last_plc_time_ms: Option<i64>,
    last_arrival_time_ms: Option<i64>,
    legacy_clock_ms: Option<i64>,
}

impl Default for JitterBuffer {
    fn default() -> Self {
        Self::new(3, 100)
    }
}

impl JitterBuffer {
    /// Create a jitter buffer with the upstream defaults for timing and a
    /// configurable startup delay (in 20ms packets) and bounded queue size.
    pub fn new(prebuffer_frames: usize, capacity: usize) -> Self {
        let capacity = capacity.max(1);
        let delay_frames = prebuffer_frames.clamp(0, 16);
        Self {
            frames: BTreeMap::new(),
            next_sequence: None,
            legacy_prebuffer_frames: delay_frames.clamp(1, capacity.min(100)),
            capacity: capacity.min(100),
            end_sequence: None,
            consecutive_losses: 0,
            delay_ms: delay_frames as i64 * 20,
            stale_threshold_ms: 500,
            max_plc_packets: 5,
            stale_hole_ms: 30,
            stream_restart_gap_ms: 200,
            anchor_time_ms: None,
            anchor_sequence: -1,
            last_sequence: -1,
            last_plc_time_ms: None,
            last_arrival_time_ms: None,
            legacy_clock_ms: None,
        }
    }

    pub fn len(&self) -> usize { self.frames.len() }
    pub fn is_empty(&self) -> bool { self.frames.is_empty() }
    pub fn is_playing(&self) -> bool { self.next_sequence.is_some() }
    pub fn end_sequence(&self) -> Option<i64> { self.end_sequence }
    pub fn next_sequence(&self) -> Option<i64> { self.next_sequence }

    /// Compatibility insertion API. Production callers should use insert_at.
    pub fn insert(&mut self, sequence: i64, packet: Vec<u8>) -> InsertResult {
        self.insert_at(sequence, packet, 0)
    }

    /// Insert a frame using monotonic milliseconds from the same clock used by
    /// pop_next_at. Packets are ordered by sequence, not arrival order.
    pub fn insert_at(&mut self, sequence: i64, packet: Vec<u8>, arrival_ms: i64) -> InsertResult {
        if self.end_sequence.is_some_and(|end| sequence > end) {
            self.reset();
        }
        if packet.is_empty() || packet.len() > MAX_FRAME_BYTES {
            return InsertResult::TooFarAhead;
        }
        if let Some(next) = self.next_sequence {
            if sequence < next { return InsertResult::Late; }
            let distance = i128::from(sequence) - i128::from(next);
            if distance >= self.capacity as i128 { return InsertResult::TooFarAhead; }
        }
        if self.frames.contains_key(&sequence) { return InsertResult::Duplicate; }
        if self.frames.len() >= self.capacity { return InsertResult::Full; }

        let previous_arrival = self.last_arrival_time_ms;
        self.last_arrival_time_ms = Some(arrival_ms);
        if self.anchor_time_ms.is_none() {
            self.anchor_time_ms = Some(arrival_ms);
            self.anchor_sequence = sequence;
        } else if previous_arrival.is_some_and(|previous| {
            arrival_ms.saturating_sub(previous) >= self.stream_restart_gap_ms
                && sequence > self.last_sequence
                && self.frames.is_empty()
        }) {
            self.reanchor(arrival_ms, sequence);
        }

        self.frames.insert(sequence, TimedFrame { packet, arrival_ms });
        InsertResult::Inserted
    }

    /// Mark the final sequence number. As in upstream, packets in the draining
    /// tail are released without waiting for their scheduled playback deadline.
    pub fn mark_end(&mut self, sequence: i64) {
        let anchor = self.next_sequence.or_else(|| self.frames.keys().next().copied());
        let capacity = i64::try_from(self.capacity).unwrap_or(i64::MAX);
        self.end_sequence = Some(anchor.map_or(sequence, |next| sequence.min(next.saturating_add(capacity))));
    }

    /// Compatibility polling API with a synthetic monotonic clock. Hosts
    /// should use pop_next_at with their real monotonic timestamp.
    pub fn pop_next(&mut self) -> PlayoutFrame {
        if self.next_sequence.is_none()
            && self.end_sequence.is_none()
            && self.frames.len() < self.legacy_prebuffer_frames
        {
            return PlayoutFrame::Waiting;
        }
        let base = self.legacy_clock_ms.unwrap_or_else(|| {
            self.anchor_time_ms.unwrap_or(0).saturating_add(self.delay_ms)
        });
        let now = base.max(self.legacy_clock_ms.unwrap_or(base));
        self.legacy_clock_ms = Some(now.saturating_add(20));
        self.pop_next_at(now)
    }

    /// Poll the next frame using monotonic milliseconds. Returns Waiting until
    /// its scheduled deadline; PLC is emitted no faster than one frame per 20ms.
    pub fn pop_next_at(&mut self, now_ms: i64) -> PlayoutFrame {
        if self.frames.is_empty() {
            if let Some(end) = self.end_sequence {
                if self.last_sequence < 0 || self.last_sequence >= end {
                    self.reset();
                    return PlayoutFrame::Ended;
                }
                let missing = self.last_sequence.saturating_add(1);
                let scheduled = self.anchor_time_ms.map_or(now_ms, |anchor| self.scheduled_time(anchor, missing));
                if now_ms < scheduled { return PlayoutFrame::Waiting; }
                if now_ms >= scheduled.saturating_add(self.stale_hole_ms)
                    || self.consecutive_losses >= self.max_plc_packets
                {
                    self.reset();
                    return PlayoutFrame::Ended;
                }
                if self.last_plc_time_ms.is_none_or(|last| now_ms >= last.saturating_add(20)) {
                    self.last_sequence = missing;
                    self.next_sequence = Some(missing.saturating_add(1));
                    self.last_plc_time_ms = Some(now_ms);
                    self.consecutive_losses += 1;
                    return PlayoutFrame::Lost;
                }
                return PlayoutFrame::Waiting;
            }
            return PlayoutFrame::Waiting;
        }

        loop {
            let Some((&head_sequence, head)) = self.frames.first_key_value() else {
                return PlayoutFrame::Waiting;
            };
            if now_ms.saturating_sub(head.arrival_ms) >= self.stale_threshold_ms {
                self.frames.pop_first();
                continue;
            }

            let Some(anchor_time) = self.anchor_time_ms else {
                self.anchor_time_ms = Some(head.arrival_ms);
                self.anchor_sequence = head_sequence;
                continue;
            };

            if self.last_sequence >= 0 && head_sequence > self.last_sequence.saturating_add(1) {
                let missing = self.last_sequence.saturating_add(1);
                let scheduled = self.scheduled_time(anchor_time, missing);
                if now_ms >= scheduled {
                    if now_ms >= scheduled.saturating_add(self.stale_hole_ms) {
                        self.reanchor(head.arrival_ms, head_sequence);
                        continue;
                    }
                    if self.consecutive_losses >= self.max_plc_packets {
                        self.reanchor(now_ms.saturating_sub(self.delay_ms), head_sequence);
                    } else if self.last_plc_time_ms.is_none_or(|last| now_ms >= last.saturating_add(20)) {
                        self.last_sequence = missing;
                        self.next_sequence = Some(missing.saturating_add(1));
                        self.last_plc_time_ms = Some(now_ms);
                        self.consecutive_losses += 1;
                        return PlayoutFrame::Lost;
                    } else {
                        return PlayoutFrame::Waiting;
                    }
                } else {
                    return PlayoutFrame::Waiting;
                }
            }

            let draining_tail = self.end_sequence.is_some_and(|end| head_sequence <= end);
            if draining_tail || now_ms >= self.scheduled_time(
                self.anchor_time_ms.unwrap_or(anchor_time), head_sequence
            ) {
                let frame = self.frames.pop_first().expect("head exists").1;
                self.last_sequence = self.last_sequence.max(head_sequence);
                self.next_sequence = Some(head_sequence.saturating_add(1));
                self.last_plc_time_ms = None;
                self.consecutive_losses = 0;
                return PlayoutFrame::Packet(frame.packet);
            }
            return PlayoutFrame::Waiting;
        }
    }

    fn scheduled_time(&self, anchor_time: i64, sequence: i64) -> i64 {
        anchor_time.saturating_add(sequence.saturating_sub(self.anchor_sequence).saturating_mul(20))
            .saturating_add(self.delay_ms)
    }

    fn reanchor(&mut self, time_ms: i64, sequence: i64) {
        self.anchor_time_ms = Some(time_ms);
        self.anchor_sequence = sequence;
        self.last_sequence = sequence.saturating_sub(1);
        self.next_sequence = Some(sequence);
        self.last_plc_time_ms = None;
        self.consecutive_losses = 0;
    }

    /// Drop queued packets and restart prebuffering (e.g. after source recreation).
    pub fn reset(&mut self) {
        self.frames.clear();
        self.next_sequence = None;
        self.end_sequence = None;
        self.consecutive_losses = 0;
        self.anchor_time_ms = None;
        self.anchor_sequence = -1;
        self.last_sequence = -1;
        self.last_plc_time_ms = None;
        self.last_arrival_time_ms = None;
        self.legacy_clock_ms = None;
    }
}


/// World-space position used by the portable spatial audio mixer.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SpatialPosition {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

/// Configuration for distance attenuation and equal-power stereo panning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialAudioConfig {
    /// Distance at which attenuation begins.
    pub reference_distance: f32,
    /// Distance at which the source becomes silent.
    pub max_distance: f32,
    /// Output multiplier applied after distance attenuation.
    pub output_gain: f32,
}

impl Default for SpatialAudioConfig {
    fn default() -> Self {
        Self { reference_distance: 1.0, max_distance: 32.0, output_gain: 1.0 }
    }
}

/// Portable mono-to-stereo spatializer. The host supplies world positions and
/// the listener's normalized horizontal right vector; no engine types leak in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialAudioMixer {
    config: SpatialAudioConfig,
}

impl SpatialAudioMixer {
    pub fn new(config: SpatialAudioConfig) -> Result<Self, AudioError> {
        if !config.reference_distance.is_finite()
            || !config.max_distance.is_finite()
            || !config.output_gain.is_finite()
            || config.reference_distance <= 0.0
            || config.max_distance <= config.reference_distance
            || !(0.0..=2.0).contains(&config.output_gain)
        {
            return Err(AudioError::InvalidSpatialConfig);
        }
        Ok(Self { config })
    }

    /// Convert one mono PCM block to interleaved stereo using equal-power pan.
    /// The listener_right vector is normalized internally in the XZ plane.
    pub fn spatialize_mono(
        &self,
        mono: &[f32],
        source: SpatialPosition,
        listener: SpatialPosition,
        listener_right: [f32; 2],
    ) -> Vec<f32> {
        let dx = source.x - listener.x;
        let dz = source.z - listener.z;
        let distance = (dx * dx + dz * dz + (source.y - listener.y).powi(2)).sqrt();
        if !distance.is_finite() || distance >= self.config.max_distance {
            return vec![0.0; mono.len().saturating_mul(2)];
        }

        let right_length = (listener_right[0] * listener_right[0]
            + listener_right[1] * listener_right[1]).sqrt();
        let pan = if right_length > f32::EPSILON {
            ((dx * listener_right[0] + dz * listener_right[1])
                / (distance.max(f32::EPSILON) * right_length)).clamp(-1.0, 1.0)
        } else {
            0.0
        };

        let span = (self.config.max_distance - self.config.reference_distance).max(f32::EPSILON);
        let attenuation = if distance <= self.config.reference_distance {
            1.0
        } else {
            (1.0 - (distance - self.config.reference_distance) / span).clamp(0.0, 1.0)
        } * self.config.output_gain;
        let left_gain = ((1.0 - pan) * 0.5).sqrt() * attenuation;
        let right_gain = ((1.0 + pan) * 0.5).sqrt() * attenuation;

        let mut output = Vec::with_capacity(mono.len().saturating_mul(2));
        for sample in mono {
            let sample = if sample.is_finite() { sample.clamp(-1.0, 1.0) } else { 0.0 };
            output.push(sample * left_gain);
            output.push(sample * right_gain);
        }
        output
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
        let tone = |start: usize, frames: usize| {
            (start..start + frames)
                .map(|index| {
                    let t = index as f32 / 44_100.0;
                    (std::f32::consts::TAU * 440.0 * t).sin() * 0.5
                })
                .collect::<Vec<_>>()
        };
        // Include the next callback's first sample for streaming interpolation look-ahead.
        let mut encoded = capture.encode_ready_frames(&tone(0, 883)).unwrap();
        assert_eq!(encoded.len(), 1);
        encoded.extend(capture.encode_ready_frames(&tone(883, 882)).unwrap());
        assert_eq!(encoded.len(), 2);
        assert!(encoded.iter().all(|packet| !packet.is_empty() && packet.len() <= MAX_FRAME_BYTES));
    }



    #[test]
    fn capture_encoder_can_enable_voice_activation_and_holds_word_endings() {
        let mut capture = VoiceCaptureEncoder::new(48_000, 1).unwrap();
        capture.set_noise_suppression(false);
        capture.set_voice_activation(Some(-25.0), 2).unwrap();
        let loud = vec![0.5; FRAME_SAMPLES + 1];
        let quiet = vec![0.001; FRAME_SAMPLES + 1];
        assert_eq!(capture.encode_ready_frames(&loud).unwrap().len(), 1);
        assert_eq!(capture.encode_ready_frames(&quiet).unwrap().len(), 1);
        assert_eq!(capture.encode_ready_frames(&quiet).unwrap().len(), 1);
        assert_eq!(capture.encode_ready_frames(&quiet).unwrap().len(), 0);
    }


    #[test]
    fn voice_activation_reports_segment_end_after_hold_expires() {
        let mut capture = VoiceCaptureEncoder::new(48_000, 1).unwrap();
        capture.set_noise_suppression(false);
        capture.set_voice_activation(Some(-30.0), 1).unwrap();
        assert_eq!(capture.encode_ready_frames(&vec![0.5; FRAME_SAMPLES + 1]).unwrap().len(), 1);
        assert!(capture.is_voice_active());
        assert!(!capture.voice_end_pending());
        assert_eq!(capture.encode_ready_frames(&vec![0.001; FRAME_SAMPLES + 1]).unwrap().len(), 1);
        assert!(capture.is_voice_active());
        assert_eq!(capture.encode_ready_frames(&vec![0.001; FRAME_SAMPLES + 1]).unwrap().len(), 0);
        assert!(!capture.is_voice_active());
        assert!(capture.voice_end_pending());
        capture.acknowledge_voice_end();
        assert!(!capture.voice_end_pending());
    }

    #[test]
    fn capture_encoder_noise_suppression_can_be_disabled_and_reported() {
        let mut capture = VoiceCaptureEncoder::new(48_000, 1).unwrap();
        assert!(capture.noise_suppression_enabled());
        assert!(capture.noise_floor_dbfs().is_some());
        capture.set_noise_suppression(false);
        assert!(!capture.noise_suppression_enabled());
        assert_eq!(capture.noise_floor_dbfs(), None);
        capture.set_noise_suppression(true);
        assert!(capture.noise_suppression_enabled());
    }

    #[test]
    fn streaming_resampler_preserves_continuity_across_chunks() {
        let mut resampler = PcmResampler::new_with_output_rate(48_000, 48_000, 1).unwrap();
        assert_eq!(resampler.process(&[0.0, 1.0]).unwrap(), vec![0.0]);
        assert_eq!(resampler.process(&[2.0, 3.0]).unwrap(), vec![1.0, 2.0]);
        assert_eq!(resampler.process(&[4.0]).unwrap(), vec![3.0]);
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
        let stereo = (0..=FRAME_SAMPLES)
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
        let mono = vec![0.25f32; FRAME_SAMPLES + 1];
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
    #[test]
    fn timed_jitter_buffer_releases_packets_at_the_configured_deadline() {
        let mut buffer = JitterBuffer::new(3, 8);
        assert_eq!(buffer.insert_at(10, vec![10], 100), InsertResult::Inserted);
        assert_eq!(buffer.insert_at(11, vec![11], 120), InsertResult::Inserted);
        assert_eq!(buffer.insert_at(12, vec![12], 140), InsertResult::Inserted);
        assert_eq!(buffer.pop_next_at(159), PlayoutFrame::Waiting);
        assert_eq!(buffer.pop_next_at(160), PlayoutFrame::Packet(vec![10]));
        assert_eq!(buffer.pop_next_at(179), PlayoutFrame::Waiting);
        assert_eq!(buffer.pop_next_at(180), PlayoutFrame::Packet(vec![11]));
        assert_eq!(buffer.pop_next_at(200), PlayoutFrame::Packet(vec![12]));
    }

    #[test]
    fn timed_jitter_buffer_conceals_a_gap_on_twenty_ms_slots() {
        let mut buffer = JitterBuffer::new(3, 8);
        buffer.insert_at(1, vec![1], 0);
        buffer.insert_at(3, vec![3], 40);
        assert_eq!(buffer.pop_next_at(60), PlayoutFrame::Packet(vec![1]));
        assert_eq!(buffer.pop_next_at(79), PlayoutFrame::Waiting);
        assert_eq!(buffer.pop_next_at(80), PlayoutFrame::Lost);
        assert_eq!(buffer.pop_next_at(99), PlayoutFrame::Waiting);
        assert_eq!(buffer.pop_next_at(100), PlayoutFrame::Packet(vec![3]));
    }

    #[test]
    fn timed_jitter_buffer_reanchors_after_a_stale_hole() {
        let mut buffer = JitterBuffer::new(3, 8);
        buffer.insert_at(1, vec![1], 0);
        buffer.insert_at(3, vec![3], 40);
        assert_eq!(buffer.pop_next_at(60), PlayoutFrame::Packet(vec![1]));
        // Missing sequence 2 was due at 80ms; by 110ms the hole is stale.
        assert_eq!(buffer.pop_next_at(120), PlayoutFrame::Packet(vec![3]));
    }

    #[test]
    fn timed_jitter_buffer_caps_plc_bursts_and_skips_to_live_audio() {
        let mut buffer = JitterBuffer::new(3, 16);
        buffer.insert_at(1, vec![1], 0);
        buffer.insert_at(10, vec![10], 0);
        assert_eq!(buffer.pop_next_at(60), PlayoutFrame::Packet(vec![1]));
        for now in [80, 100, 120, 140, 160] {
            assert_eq!(buffer.pop_next_at(now), PlayoutFrame::Lost);
        }
        assert_eq!(buffer.pop_next_at(180), PlayoutFrame::Packet(vec![10]));
    }

    #[test]
    fn timed_jitter_buffer_discards_packets_older_than_stale_threshold() {
        let mut buffer = JitterBuffer::new(3, 8);
        buffer.insert_at(1, vec![1], 0);
        assert_eq!(buffer.pop_next_at(500), PlayoutFrame::Waiting);
        assert_eq!(buffer.len(), 0);
    }

    #[test]
    fn timed_jitter_buffer_reanchors_after_a_long_arrival_gap() {
        let mut buffer = JitterBuffer::new(3, 8);
        buffer.insert_at(1, vec![1], 0);
        assert_eq!(buffer.pop_next_at(60), PlayoutFrame::Packet(vec![1]));
        buffer.insert_at(2, vec![2], 200);
        assert_eq!(buffer.pop_next_at(259), PlayoutFrame::Waiting);
        assert_eq!(buffer.pop_next_at(260), PlayoutFrame::Packet(vec![2]));
    }

    #[test]
    fn spatial_mixer_centers_sources_and_preserves_equal_power() {
        let mixer = SpatialAudioMixer::new(SpatialAudioConfig::default()).unwrap();
        let output = mixer.spatialize_mono(
            &[1.0, -1.0],
            SpatialPosition { x: 0.0, y: 0.0, z: 1.0 },
            SpatialPosition::default(),
            [1.0, 0.0],
        );
        assert!((output[0] - output[1]).abs() < 1e-6);
        assert!((output[0] - 0.5_f32.sqrt()).abs() < 1e-5);
        assert!((output[2] - output[3]).abs() < 1e-6);
        assert!((output[2] + 0.5_f32.sqrt()).abs() < 1e-5);
    }

    #[test]
    fn spatial_mixer_pans_sources_left_and_right() {
        let mixer = SpatialAudioMixer::new(SpatialAudioConfig::default()).unwrap();
        let left = mixer.spatialize_mono(
            &[1.0], SpatialPosition { x: -2.0, y: 0.0, z: 0.0 },
            SpatialPosition::default(), [1.0, 0.0],
        );
        let right = mixer.spatialize_mono(
            &[1.0], SpatialPosition { x: 2.0, y: 0.0, z: 0.0 },
            SpatialPosition::default(), [1.0, 0.0],
        );
        assert!(left[0] > left[1]);
        assert!(right[0] < right[1]);
    }

    #[test]
    fn spatial_mixer_attenuates_with_distance_and_silences_out_of_range() {
        let mixer = SpatialAudioMixer::new(SpatialAudioConfig::default()).unwrap();
        let near = mixer.spatialize_mono(
            &[1.0], SpatialPosition { x: 2.0, y: 0.0, z: 0.0 },
            SpatialPosition::default(), [1.0, 0.0],
        );
        let far = mixer.spatialize_mono(
            &[1.0], SpatialPosition { x: 16.0, y: 0.0, z: 0.0 },
            SpatialPosition::default(), [1.0, 0.0],
        );
        let silent = mixer.spatialize_mono(
            &[1.0], SpatialPosition { x: 32.0, y: 0.0, z: 0.0 },
            SpatialPosition::default(), [1.0, 0.0],
        );
        assert!(near[0] + near[1] > far[0] + far[1]);
        assert_eq!(silent, vec![0.0, 0.0]);
    }

    #[test]
    fn spatial_mixer_rejects_invalid_configuration_and_sanitizes_samples() {
        assert!(SpatialAudioMixer::new(SpatialAudioConfig {
            reference_distance: 10.0, max_distance: 5.0, output_gain: 1.0,
        }).is_err());
        let mixer = SpatialAudioMixer::new(SpatialAudioConfig::default()).unwrap();
        let output = mixer.spatialize_mono(
            &[f32::NAN, 4.0],
            SpatialPosition::default(), SpatialPosition::default(), [1.0, 0.0],
        );
        assert_eq!(output, vec![0.0, 0.0, 0.5_f32.sqrt(), 0.5_f32.sqrt()]);
    }

}
