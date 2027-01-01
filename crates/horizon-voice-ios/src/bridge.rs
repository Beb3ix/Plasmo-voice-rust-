//! Connect the native iOS audio streams to the portable Plasmo runtime.
//!
//! Call these methods from the voice worker, never from a real-time CoreAudio callback.
//! The bridge owns no network socket and does not hide runtime lifecycle decisions.

use crate::audio::{AudioFormat, VoiceAudio};
use horizon_voice_runtime::{CapturePipelineError, VoiceCapturePipeline, VoiceTransmitGate};
use horizon_voice_session::VoiceSession;
use horizon_voice_udp::UdpVoiceTransport;

#[derive(Debug)]
pub enum VoiceBridgeError {
    Capture(CapturePipelineError),
    InvalidFormat(&'static str),
}
impl std::fmt::Display for VoiceBridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Capture(error) => write!(f, "iOS voice capture pipeline: {error}"),
            Self::InvalidFormat(message) => f.write_str(message),
        }
    }
}
impl std::error::Error for VoiceBridgeError {}
impl From<CapturePipelineError> for VoiceBridgeError {
    fn from(value: CapturePipelineError) -> Self { Self::Capture(value) }
}

/// Construct the portable Opus capture pipeline for the currently selected iOS input route.
pub fn create_capture_pipeline(
    audio: &VoiceAudio,
    output_channels: u8,
) -> Result<VoiceCapturePipeline, VoiceBridgeError> {
    let format = audio.input_format();
    let channels = u8::try_from(format.channels)
        .map_err(|_| VoiceBridgeError::InvalidFormat("iOS input channel count is too large"))?;
    if channels == 0 || channels > 2 {
        return Err(VoiceBridgeError::InvalidFormat("Plasmo capture currently supports mono/stereo iOS input"));
    }
    VoiceCapturePipeline::new(format.sample_rate, channels, output_channels).map_err(Into::into)
}

/// Drain native microphone PCM and send complete encrypted Plasmo Opus frames.
/// Returns the number of UDP frames successfully sent. The caller owns activation/PTT state.
pub fn capture_and_send(
    audio: &mut VoiceAudio,
    pipeline: &mut VoiceCapturePipeline,
    gate: &VoiceTransmitGate,
    transport: &UdpVoiceTransport,
    session: &VoiceSession,
    activation_id: [u8; 16],
    distance: i16,
    timestamp_ms: i64,
    max_samples: usize,
) -> Result<usize, VoiceBridgeError> {
    let pcm = audio.read_capture(max_samples);
    if pcm.is_empty() { return Ok(0); }
    pipeline.process_and_send_gated(
        gate, &pcm, transport, session, activation_id, distance, timestamp_ms,
    ).map_err(Into::into)
}

/// Convert a decoded runtime frame to the iOS output route's native sample rate/channel
/// layout and queue it for playback. Spatial attenuation/panning should be applied by
/// the host mixer before this function when the source is positional.
pub fn queue_decoded_frame(
    audio: &mut VoiceAudio,
    pcm: &[f32],
    input_sample_rate: u32,
    input_channels: u8,
) -> Result<(), VoiceBridgeError> {
    let output: AudioFormat = audio.output_format();
    if input_sample_rate == 0 || output.sample_rate == 0 {
        return Err(VoiceBridgeError::InvalidFormat("audio sample rate must be non-zero"));
    }
    if !(1..=2).contains(&input_channels) || !(1..=2).contains(&output.channels) {
        return Err(VoiceBridgeError::InvalidFormat("iOS voice playback supports mono/stereo only"));
    }
    let in_channels = usize::from(input_channels);
    let out_channels = usize::from(output.channels);
    if pcm.len() % in_channels != 0 {
        return Err(VoiceBridgeError::InvalidFormat("decoded PCM is not channel-aligned"));
    }
    let input_frames = pcm.len() / in_channels;
    if input_frames == 0 { return Ok(()); }

    let ratio = f64::from(input_sample_rate) / f64::from(output.sample_rate);
    let output_frames = ((input_frames as f64 / ratio).ceil() as usize).max(1);
    let mut converted = Vec::with_capacity(output_frames * out_channels);
    for frame in 0..output_frames {
        let position = (frame as f64 * ratio).min((input_frames - 1) as f64);
        let left_index = position.floor() as usize;
        let right_index = (left_index + 1).min(input_frames - 1);
        let fraction = (position - left_index as f64) as f32;
        let sample = |channel: usize| {
            let a = pcm[left_index * in_channels + channel];
            let b = pcm[right_index * in_channels + channel];
            a + (b - a) * fraction
        };
        let (left, right) = if in_channels == 1 {
            let mono = sample(0);
            (mono, mono)
        } else {
            (sample(0), sample(1))
        };
        if out_channels == 1 {
            converted.push((left + right) * 0.5);
        } else {
            converted.push(left);
            converted.push(right);
        }
    }
    audio.queue_playback(&converted);
    Ok(())
}
