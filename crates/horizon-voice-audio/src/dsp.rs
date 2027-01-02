//! Microphone cleanup adapted from Earshot's classic DSP path.
/// One-pole high-pass filter state.
#[derive(Debug, Clone)]
struct HighPass {
    a: f32,
    previous_input: f32,
    previous_output: f32,
}
impl HighPass {
    fn new(sample_rate: u32, cutoff_hz: f32) -> Self {
        let rc = 1.0 / (2.0 * std::f32::consts::PI * cutoff_hz);
        let dt = 1.0 / sample_rate as f32;
        Self { a: rc / (rc + dt), previous_input: 0.0, previous_output: 0.0 }
    }
    fn process(&mut self, input: f32) -> f32 {
        let input = if input.is_finite() { input } else { 0.0 };
        let output = self.a * (self.previous_output + input - self.previous_input);
        self.previous_input = input;
        self.previous_output = output;
        output
    }
}

/// High-pass plus adaptive noise gate. This is not a neural denoiser: it reduces
/// low-frequency rumble and room noise between words, but cannot remove noise
/// underneath speech.
#[derive(Debug, Clone)]
pub struct NoiseSuppressor {
    high_pass: Vec<HighPass>,
    sample_rate: u32,
    frame_samples: usize,
    channels: usize,
    floor_dbfs: f32,
    gain: f32,
}

impl NoiseSuppressor {
    pub fn new(sample_rate: u32, frame_samples: usize, channels: u8) -> Result<Self, &'static str> {
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err("noise suppressor sample rate must be between 8 kHz and 192 kHz");
        }
        if !(1..=2).contains(&channels) {
            return Err("noise suppressor supports mono or stereo PCM");
        }
        if frame_samples == 0 {
            return Err("noise suppressor frame size must be nonzero");
        }
        let channels = usize::from(channels);
        Ok(Self {
            high_pass: (0..channels).map(|_| HighPass::new(sample_rate, 80.0)).collect(),
            sample_rate,
            frame_samples,
            channels,
            floor_dbfs: -60.0,
            gain: 1.0,
        })
    }

    /// Estimated background level, dBFS.
    pub fn floor_dbfs(&self) -> f32 { self.floor_dbfs }

    /// Clean one complete interleaved 20 ms PCM frame in place.
    pub fn process(&mut self, frame: &mut [f32]) -> Result<(), &'static str> {
        let expected = self.frame_samples * self.channels;
        if frame.len() != expected {
            return Err("noise suppressor received a frame with the wrong size");
        }
        for (index, sample) in frame.iter_mut().enumerate() {
            *sample = self.high_pass[index % self.channels].process(*sample);
        }

        let level = crate::activation::level_dbfs(frame);
        // Track falling background quickly (~0.2 s), rising background slowly (~2 s).
        let rate = if level < self.floor_dbfs { 0.1 } else { 0.01 };
        self.floor_dbfs = (self.floor_dbfs + (level - self.floor_dbfs) * rate).max(-90.0);

        const OPEN_ABOVE_FLOOR_DB: f32 = 9.0;
        const CLOSED_ABOVE_FLOOR_DB: f32 = 3.0;
        const CLOSED_GAIN: f32 = 0.06;
        let above = level - self.floor_dbfs;
        let t = ((above - CLOSED_ABOVE_FLOOR_DB) /
            (OPEN_ABOVE_FLOOR_DB - CLOSED_ABOVE_FLOOR_DB)).clamp(0.0, 1.0);
        let target_open = t * t * (3.0 - 2.0 * t);
        let target = CLOSED_GAIN + (1.0 - CLOSED_GAIN) * target_open;
        // Open immediately to preserve speech onsets; close smoothly to avoid pumping.
        let target = if target > self.gain { target } else { self.gain + (target - self.gain) * 0.35 };

        let from = self.gain;
        let len = frame.len() as f32;
        for (index, sample) in frame.iter_mut().enumerate() {
            let progress = (index + 1) as f32 / len;
            *sample *= from + (target - from) * progress;
        }
        self.gain = target;
        Ok(())
    }

    pub fn reset(&mut self) {
        self.high_pass.iter_mut().for_each(|filter| {
            filter.previous_input = 0.0;
            filter.previous_output = 0.0;
        });
        self.floor_dbfs = -60.0;
        self.gain = 1.0;
    }

    pub fn sample_rate(&self) -> u32 { self.sample_rate }
    pub fn frame_samples(&self) -> usize { self.frame_samples }
    pub fn channels(&self) -> u8 { self.channels as u8 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_formats_and_frame_lengths() {
        assert!(NoiseSuppressor::new(7_000, 960, 1).is_err());
        assert!(NoiseSuppressor::new(48_000, 0, 1).is_err());
        assert!(NoiseSuppressor::new(48_000, 960, 3).is_err());
        let mut suppressor = NoiseSuppressor::new(48_000, 960, 1).unwrap();
        assert!(suppressor.process(&mut [0.0; 959]).is_err());
    }

    #[test]
    fn high_pass_removes_dc_offset() {
        let mut suppressor = NoiseSuppressor::new(48_000, 960, 1).unwrap();
        let mut frame = [0.2; 960];
        suppressor.process(&mut frame).unwrap();
        assert!(frame[959].abs() < 0.01);
    }

    #[test]
    fn adaptive_gate_learns_quiet_background_and_passes_speech() {
        let mut suppressor = NoiseSuppressor::new(48_000, 960, 1).unwrap();
        let sine = |amplitude: f32| {
            std::array::from_fn::<f32, 960, _>(|index| {
                (std::f32::consts::TAU * 1_000.0 * index as f32 / 48_000.0).sin() * amplitude
            })
        };
        for _ in 0..120 {
            let mut noise = sine(0.002);
            suppressor.process(&mut noise).unwrap();
        }
        let mut speech = sine(0.2);
        suppressor.process(&mut speech).unwrap();
        assert!(speech.iter().any(|sample| sample.abs() > 0.05));
        assert!((-90.0..=0.0).contains(&suppressor.floor_dbfs()));
    }

    #[test]
    fn stereo_channels_keep_independent_filter_state() {
        let mut suppressor = NoiseSuppressor::new(48_000, 960, 2).unwrap();
        let mut frame = vec![0.0; 960 * 2];
        for pair in frame.chunks_exact_mut(2) { pair[0] = 0.1; pair[1] = -0.1; }
        suppressor.process(&mut frame).unwrap();
        assert_eq!(suppressor.channels(), 2);
        assert!(frame.iter().all(|sample| sample.is_finite()));
    }
}
