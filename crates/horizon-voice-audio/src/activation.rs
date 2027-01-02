//! Voice activation helpers ported from Earshot's platform-independent audio logic.
/// RMS level of a PCM frame in dBFS. Silence is floored at -127 dBFS.
pub fn level_dbfs(frame: &[f32]) -> f32 {
    if frame.is_empty() { return -127.0; }
    let mean_square = frame.iter()
        .map(|sample| if sample.is_finite() { sample * sample } else { 0.0 })
        .sum::<f32>() / frame.len() as f32;
    if !mean_square.is_finite() || mean_square <= 0.0 {
        -127.0
    } else {
        (10.0 * mean_square.log10()).max(-127.0)
    }
}

/// Hysteresis/hold detector for 20 ms voice frames.
/// It keeps the microphone open after speech falls below threshold so word endings survive.
#[derive(Debug, Clone)]
pub struct VoiceActivation {
    threshold_dbfs: f32,
    hold_frames: u32,
    held_frames: u32,
}
impl VoiceActivation {
    pub fn new(threshold_dbfs: f32, hold_frames: u32) -> Result<Self, &'static str> {
        if !threshold_dbfs.is_finite() || !(-127.0..=0.0).contains(&threshold_dbfs) {
            return Err("voice activation threshold must be between -127 and 0 dBFS");
        }
        Ok(Self { threshold_dbfs, hold_frames, held_frames: 0 })
    }

    pub fn should_transmit(&mut self, frame: &[f32]) -> bool {
        let level = level_dbfs(frame);
        if level >= self.threshold_dbfs {
            self.held_frames = self.hold_frames;
            true
        } else if self.held_frames > 0 {
            self.held_frames -= 1;
            true
        } else {
            false
        }
    }

    pub fn set_threshold_dbfs(&mut self, threshold_dbfs: f32) -> Result<(), &'static str> {
        if !threshold_dbfs.is_finite() || !(-127.0..=0.0).contains(&threshold_dbfs) {
            return Err("voice activation threshold must be between -127 and 0 dBFS");
        }
        self.threshold_dbfs = threshold_dbfs;
        self.held_frames = 0;
        Ok(())
    }

    pub fn set_hold_frames(&mut self, hold_frames: u32) { self.hold_frames = hold_frames; }
    pub fn threshold_dbfs(&self) -> f32 { self.threshold_dbfs }
    pub fn held_frames(&self) -> u32 { self.held_frames }
    pub fn reset(&mut self) { self.held_frames = 0; }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_match_dbfs_reference_and_handle_silence() {
        assert_eq!(level_dbfs(&[]), -127.0);
        assert_eq!(level_dbfs(&[0.0; 960]), -127.0);
        assert!((level_dbfs(&[1.0; 960])).abs() < 1e-4);
        assert!((level_dbfs(&[0.1; 960]) + 20.0).abs() < 1e-3);
        assert_eq!(level_dbfs(&[f32::NAN, f32::INFINITY]), -127.0);
    }

    #[test]
    fn voice_activation_holds_after_speech_then_releases() {
        let mut vad = VoiceActivation::new(-40.0, 3).unwrap();
        assert!(!vad.should_transmit(&[0.001; 960]));
        assert!(vad.should_transmit(&[0.1; 960]));
        for _ in 0..3 { assert!(vad.should_transmit(&[0.001; 960])); }
        assert!(!vad.should_transmit(&[0.001; 960]));
    }

    #[test]
    fn invalid_thresholds_are_rejected() {
        assert!(VoiceActivation::new(f32::NAN, 15).is_err());
        assert!(VoiceActivation::new(1.0, 15).is_err());
        assert!(VoiceActivation::new(-128.0, 15).is_err());
    }
}
