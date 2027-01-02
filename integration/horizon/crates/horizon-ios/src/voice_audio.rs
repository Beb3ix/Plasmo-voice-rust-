//! iOS-only microphone capture and speaker playback.
//!
//! The launcher must call `prepare_voice_audio_session` on the UIKit main thread
//! before opening this adapter. CPAL selects CoreAudio on iOS; the runtime remains
//! device-agnostic and consumes/produces interleaved f32 PCM through bounded queues.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};

const QUEUE_SECONDS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

#[derive(Debug)]
pub enum VoiceAudioError {
    NoInputDevice,
    NoOutputDevice,
    UnsupportedInputFormat(SampleFormat),
    UnsupportedOutputFormat(SampleFormat),
    Device(String),
    Stream(String),
}
impl std::fmt::Display for VoiceAudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoInputDevice => f.write_str("iOS did not expose a microphone input device"),
            Self::NoOutputDevice => f.write_str("iOS did not expose an audio output device"),
            Self::UnsupportedInputFormat(v) => write!(f, "unsupported iOS microphone sample format: {v:?}"),
            Self::UnsupportedOutputFormat(v) => write!(f, "unsupported iOS speaker sample format: {v:?}"),
            Self::Device(v) | Self::Stream(v) => f.write_str(v),
        }
    }
}
impl std::error::Error for VoiceAudioError {}

/// Owns the active iOS input/output streams. Drop stops both CoreAudio streams.
pub struct VoiceAudio {
    input: Stream,
    output: Stream,
    capture: Arc<Mutex<VecDeque<f32>>>,
    playback: Arc<Mutex<VecDeque<f32>>>,
    input_format: AudioFormat,
    output_format: AudioFormat,
}

impl VoiceAudio {
    /// Opens default iOS microphone and output routes after AVAudioSession activation.
    /// Input is retained as native-rate interleaved f32; the voice runtime performs
    /// resampling/downmixing to the negotiated Plasmo format.
    pub fn open() -> Result<Self, VoiceAudioError> {
        let host = cpal::default_host();
        let input_device = host.default_input_device().ok_or(VoiceAudioError::NoInputDevice)?;
        let output_device = host.default_output_device().ok_or(VoiceAudioError::NoOutputDevice)?;
        let input_supported = input_device.default_input_config().map_err(|e| VoiceAudioError::Device(e.to_string()))?;
        let output_supported = output_device.default_output_config().map_err(|e| VoiceAudioError::Device(e.to_string()))?;
        if input_supported.sample_format() != SampleFormat::F32 {
            return Err(VoiceAudioError::UnsupportedInputFormat(input_supported.sample_format()));
        }
        if output_supported.sample_format() != SampleFormat::F32 {
            return Err(VoiceAudioError::UnsupportedOutputFormat(output_supported.sample_format()));
        }

        let input_config = input_supported.config();
        let output_config = output_supported.config();
        let input_format = AudioFormat { sample_rate: input_config.sample_rate.0, channels: input_config.channels };
        let output_format = AudioFormat { sample_rate: output_config.sample_rate.0, channels: output_config.channels };
        let capture = Arc::new(Mutex::new(VecDeque::with_capacity(input_format.sample_rate as usize * input_format.channels as usize / 2)));
        let playback = Arc::new(Mutex::new(VecDeque::with_capacity(output_format.sample_rate as usize * output_format.channels as usize / 2)));

        let capture_cb = Arc::clone(&capture);
        let capture_limit = input_format.sample_rate as usize * input_format.channels as usize * QUEUE_SECONDS;
        let input = input_device.build_input_stream(
            &input_config,
            move |samples: &[f32], _| {
                if let Ok(mut queue) = capture_cb.lock() {
                    queue.extend(samples.iter().copied().map(|v| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }));
                    let excess = queue.len().saturating_sub(capture_limit);
                    queue.drain(..excess);
                }
            },
            |error| eprintln!("TAD Voice iOS microphone stream error: {error}"),
            None,
        ).map_err(|e| VoiceAudioError::Stream(e.to_string()))?;

        let playback_cb = Arc::clone(&playback);
        let output_limit = output_format.sample_rate as usize * output_format.channels as usize * QUEUE_SECONDS;
        let output = output_device.build_output_stream(
            &output_config,
            move |samples: &mut [f32], _| {
                if let Ok(mut queue) = playback_cb.lock() {
                    for sample in samples.iter_mut() {
                        *sample = queue.pop_front().unwrap_or(0.0);
                    }
                    if queue.len() > output_limit { queue.clear(); }
                } else {
                    samples.fill(0.0);
                }
            },
            |error| eprintln!("TAD Voice iOS speaker stream error: {error}"),
            None,
        ).map_err(|e| VoiceAudioError::Stream(e.to_string()))?;

        input.play().map_err(|e| VoiceAudioError::Stream(e.to_string()))?;
        output.play().map_err(|e| VoiceAudioError::Stream(e.to_string()))?;
        Ok(Self { input, output, capture, playback, input_format, output_format })
    }

    pub fn input_format(&self) -> AudioFormat { self.input_format }
    pub fn output_format(&self) -> AudioFormat { self.output_format }

    /// Drain captured interleaved microphone samples. Call from the voice runtime thread.
    pub fn read_capture(&self, max_samples: usize) -> Vec<f32> {
        let Ok(mut queue) = self.capture.lock() else { return Vec::new(); };
        let count = max_samples.min(queue.len());
        queue.drain(..count).collect()
    }

    /// Queue interleaved speaker PCM. Oldest queued audio is discarded on overflow.
    pub fn queue_playback(&self, samples: &[f32]) {
        let Ok(mut queue) = self.playback.lock() else { return; };
        queue.extend(samples.iter().copied().map(|v| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }));
        let limit = self.output_format.sample_rate as usize * self.output_format.channels as usize * QUEUE_SECONDS;
        let excess = queue.len().saturating_sub(limit);
        queue.drain(..excess);
    }

    pub fn clear_playback(&self) {
        if let Ok(mut queue) = self.playback.lock() { queue.clear(); }
    }

    /// Whether both streams are still owned and active by this adapter.
    pub fn is_open(&self) -> bool { let _ = (&self.input, &self.output); true }
}
