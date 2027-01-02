//! Launcher-independent public API for embedding the native Plasmo Voice client.
//!
//! Horizon, Voxel and other launchers should depend on this crate rather than
//! implementing or copying the protocol. Platform-specific code supplies the
//! Minecraft connection, audio devices, input handling and UI rendering.

pub use horizon_voice_audio as audio;
pub use horizon_voice_protocol as protocol;
pub use horizon_voice_runtime as runtime;
pub use horizon_voice_session as session;
pub use horizon_voice_udp as udp;

pub use horizon_voice_audio::{SpatialAudioConfig, SpatialAudioMixer, SpatialPosition};

pub use horizon_voice_runtime::{
    DecodedVoiceFrame, PushToTalkController, SelfSourceStatus, VoiceAudioRouter, VoiceCapturePipeline,
    VoicePlayout, VoiceRuntime, VoiceTransmitGate,
};
pub use horizon_voice_session::{SessionAction, SessionError, VoiceSession, VoiceSessionState};
pub use horizon_voice_udp::{UdpEvent, UdpHealth, UdpTransportError, UdpVoiceTransport};

/// Embedded project provenance and developer attribution.
pub mod identity;

mod settings;

pub use settings::{HostPlatform, apply_settings_action};

use std::collections::BTreeMap;

/// Platform-neutral preferences. The host launcher is responsible for persistence.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceSettings {
    pub voice_enabled: bool,
    pub microphone_muted: bool,
    pub deafened: bool,
    pub push_to_talk: bool,
    /// Toggle mode switches transmission on/off per press instead of holding.
    pub push_to_talk_toggle: bool,
    /// Voice activation threshold in dBFS; None selects push-to-talk/manual gating.
    pub voice_activation_threshold_dbfs: Option<f32>,
    /// Frames retained after speech falls below threshold (20 ms per frame).
    pub voice_activation_hold_frames: u32,
    /// High-pass filter and adaptive noise gate.
    pub noise_suppression: bool,
    pub activation_distance: u16,
    /// Linear gain multiplier; 1.0 is unchanged. Valid range is 0.0..=2.0.
    pub microphone_gain: f32,
    /// Linear gain multiplier; 1.0 is unchanged. Valid range is 0.0..=2.0.
    pub output_gain: f32,
    /// Stable device identifiers supplied by the platform audio backend.
    pub input_device_id: Option<String>,
    pub output_device_id: Option<String>,
    /// Keyboard shortcut used by desktop hosts. Mobile hosts may ignore it and
    /// expose an on-screen hold-to-talk control instead.
    pub push_to_talk_binding: Option<String>,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            voice_enabled: true,
            microphone_muted: false,
            deafened: false,
            push_to_talk: true,
            push_to_talk_toggle: false,
            voice_activation_threshold_dbfs: Some(-45.0),
            voice_activation_hold_frames: 15,
            noise_suppression: true,
            activation_distance: 16,
            microphone_gain: 1.0,
            output_gain: 1.0,
            input_device_id: None,
            output_device_id: None,
            push_to_talk_binding: None,
        }
    }
}

impl VoiceSettings {
    /// Reject invalid values before a host persists or applies settings.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.voice_activation_threshold_dbfs.is_some_and(|value| !value.is_finite() || !(-127.0..=0.0).contains(&value)) {
            return Err(SettingsError::InvalidVoiceActivationThreshold);
        }
        if self.activation_distance == 0 {
            return Err(SettingsError::ZeroActivationDistance);
        }
        if !self.microphone_gain.is_finite() || !(0.0..=2.0).contains(&self.microphone_gain) {
            return Err(SettingsError::InvalidMicrophoneGain);
        }
        if !self.output_gain.is_finite() || !(0.0..=2.0).contains(&self.output_gain) {
            return Err(SettingsError::InvalidOutputGain);
        }
        Ok(())
    }

    /// Apply enable/mute/PTT policy to the runtime gate. The host updates
    /// pressed state from PushToTalkController on every key/touch transition.
    pub fn configure_transmit_gate(&self, gate: &mut VoiceTransmitGate) {
        gate.set_voice_enabled(self.voice_enabled);
        gate.set_microphone_muted(self.microphone_muted);
        gate.set_push_to_talk_required(self.push_to_talk);
        gate.set_push_to_talk_pressed(false);
    }

    pub fn configure_ptt_controller(&self, controller: &mut PushToTalkController) {
        controller.set_toggle(self.push_to_talk_toggle);
    }

    /// Desktop hosts must have a keyboard binding when keyboard PTT is enabled.
    /// Mobile hosts can use a touch-and-hold control and should call validate().
    /// Apply capture preferences to an existing pipeline. Call again when the
    /// user changes noise suppression or voice activation settings.
    pub fn apply_capture_preferences(
        &self,
        pipeline: &mut VoiceCapturePipeline,
    ) -> Result<(), String> {
        self.validate().map_err(|error| error.to_string())?;
        pipeline.set_noise_suppression(self.noise_suppression);
        pipeline.set_microphone_gain(self.microphone_gain).map_err(|error| error.to_string())?;
        pipeline.set_voice_activation(
            if self.push_to_talk { None } else { self.voice_activation_threshold_dbfs },
            self.voice_activation_hold_frames,
        ).map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn validate_for_desktop(&self) -> Result<(), SettingsError> {
        self.validate()?;
        if self.push_to_talk && self.push_to_talk_binding.as_deref().is_none_or(str::is_empty) {
            return Err(SettingsError::MissingPushToTalkBinding);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsError {
    ZeroActivationDistance,
    InvalidMicrophoneGain,
    InvalidOutputGain,
    InvalidVoiceActivationThreshold,
    MissingPushToTalkBinding,
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::ZeroActivationDistance => "activation distance must be greater than zero",
            Self::InvalidMicrophoneGain => "microphone gain must be finite and between 0 and 2",
            Self::InvalidOutputGain => "output gain must be finite and between 0 and 2",
            Self::InvalidVoiceActivationThreshold => "voice activation threshold must be finite and between -127 and 0 dBFS",
            Self::MissingPushToTalkBinding => "desktop push-to-talk requires a key binding",
        };
        f.write_str(message)
    }
}
impl std::error::Error for SettingsError {}

/// Connection state for launcher UI. It deliberately contains no toolkit types.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VoiceConnectionState {
    #[default]
    Unavailable,
    Disconnected,
    Connecting,
    Connected,
    Degraded,
}

#[derive(Clone, Debug, PartialEq)]
pub struct VoicePlayer {
    pub id: [u8; 16],
    pub display_name: String,
    pub muted: bool,
    /// Per-player output gain multiplier, valid range 0.0..=2.0.
    pub volume: f32,
}

/// Data required to render the same Voice panel on desktop and mobile.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceUiState {
    pub connection: VoiceConnectionState,
    pub settings: VoiceSettings,
    pub players: Vec<VoicePlayer>,
    pub available_input_devices: Vec<AudioDevice>,
    pub available_output_devices: Vec<AudioDevice>,
    /// Last captured input level, measured before noise suppression.
    pub input_level_dbfs: f32,
    pub noise_floor_dbfs: Option<f32>,
    pub transmitting: bool,
    pub last_error: Option<String>,
}

impl Default for VoiceUiState {
    fn default() -> Self {
        Self {
            connection: VoiceConnectionState::default(),
            settings: VoiceSettings::default(),
            players: Vec::new(),
            available_input_devices: Vec::new(),
            available_output_devices: Vec::new(),
            input_level_dbfs: -127.0,
            noise_floor_dbfs: None,
            transmitting: false,
            last_error: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDevice {
    pub id: String,
    pub name: String,
}

/// Actions emitted by any UI implementation. The host applies them to
/// VoiceRuntime, the audio backend and its own settings persistence.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceUiAction {
    SetVoiceEnabled(bool),
    SetMicrophoneMuted(bool),
    SetDeafened(bool),
    SetPushToTalk(bool),
    SetPushToTalkToggle(bool),
    SetVoiceActivationThreshold(Option<f32>),
    SetVoiceActivationHoldFrames(u32),
    SetNoiseSuppression(bool),
    SetActivationDistance(u16),
    SetMicrophoneGain(f32),
    SetOutputGain(f32),
    SelectInputDevice(Option<String>),
    SelectOutputDevice(Option<String>),
    SetPushToTalkBinding(Option<String>),
    SetPlayerMuted { player_id: [u8; 16], muted: bool },
    SetPlayerVolume { player_id: [u8; 16], volume: f32 },
    RequestDeviceRefresh,
}

/// Optional convenience index for hosts that want deterministic player ordering.
pub fn players_by_id(players: &[VoicePlayer]) -> BTreeMap<[u8; 16], &VoicePlayer> {
    players.iter().map(|player| (player.id, player)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_for_desktop_and_mobile_hosts() {
        assert!(VoiceSettings::default().validate().is_ok());
    }

    #[test]
    fn mobile_ptt_does_not_require_a_keyboard_binding() {
        let settings = VoiceSettings { push_to_talk: true, ..VoiceSettings::default() };
        assert!(settings.validate().is_ok());
        assert_eq!(settings.validate_for_desktop(), Err(SettingsError::MissingPushToTalkBinding));
    }

    #[test]
    fn desktop_ptt_requires_a_keyboard_binding() {
        let settings = VoiceSettings {
            push_to_talk: true,
            push_to_talk_binding: Some("V".into()),
            ..VoiceSettings::default()
        };
        assert!(settings.validate_for_desktop().is_ok());
    }

    #[test]
    fn rejects_invalid_gain_and_distance() {
        let mut settings = VoiceSettings { microphone_gain: f32::NAN, ..VoiceSettings::default() };
        assert_eq!(settings.validate(), Err(SettingsError::InvalidMicrophoneGain));
        settings.microphone_gain = 1.0;
        settings.activation_distance = 0;
        assert_eq!(settings.validate(), Err(SettingsError::ZeroActivationDistance));
    }


    #[test]
    fn voice_activation_and_noise_suppression_defaults_are_valid() {
        let settings = VoiceSettings::default();
        assert!(settings.noise_suppression);
        assert!(!settings.push_to_talk_toggle);
        assert!(settings.push_to_talk);
        assert_eq!(settings.voice_activation_threshold_dbfs, Some(-45.0));
        assert_eq!(settings.voice_activation_hold_frames, 15);
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn rejects_invalid_voice_activation_thresholds() {
        let settings = VoiceSettings { voice_activation_threshold_dbfs: Some(f32::NAN), ..VoiceSettings::default() };
        assert_eq!(settings.validate(), Err(SettingsError::InvalidVoiceActivationThreshold));
        let settings = VoiceSettings { voice_activation_threshold_dbfs: Some(2.0), ..VoiceSettings::default() };
        assert_eq!(settings.validate(), Err(SettingsError::InvalidVoiceActivationThreshold));
    }



    #[test]
    fn default_settings_configure_a_closed_push_to_talk_gate() {
        let settings = VoiceSettings::default();
        let mut gate = VoiceTransmitGate::new();
        settings.configure_transmit_gate(&mut gate);
        assert!(!gate.is_open());
        let mut controller = PushToTalkController::new(false);
        settings.configure_ptt_controller(&mut controller);
        controller.key(true, true);
        gate.set_push_to_talk_pressed(controller.is_on());
        assert!(gate.is_open());
        controller.key(false, true);
        gate.set_push_to_talk_pressed(controller.is_on());
        assert!(!gate.is_open());
    }

    #[test]
    fn settings_apply_audio_processing_preferences_to_capture_pipeline() {
        let settings = VoiceSettings {
            push_to_talk: false,
            voice_activation_threshold_dbfs: Some(-42.0),
            noise_suppression: false,
            ..VoiceSettings::default()
        };
        let mut pipeline = VoiceCapturePipeline::new(48_000, 1, 1).unwrap();
        settings.apply_capture_preferences(&mut pipeline).unwrap();
        assert_eq!(pipeline.voice_activation_threshold_dbfs(), Some(-42.0));
        assert_eq!(pipeline.noise_floor_dbfs(), None);
    }


    #[test]
    fn capture_preferences_apply_microphone_gain() {
        let settings = VoiceSettings {
            microphone_gain: 1.5,
            ..VoiceSettings::default()
        };
        let mut pipeline = VoiceCapturePipeline::new(48_000, 1, 1).unwrap();
        settings.apply_capture_preferences(&mut pipeline).unwrap();
        assert_eq!(pipeline.microphone_gain(), 1.5);
    }

    #[test]
    fn default_ui_state_starts_with_a_silent_input_meter() {
        let state = VoiceUiState::default();
        assert_eq!(state.input_level_dbfs, -127.0);
        assert_eq!(state.noise_floor_dbfs, None);
        assert!(!state.transmitting);
    }

    #[test]
    fn players_can_be_indexed_without_changing_the_ui_list() {
        let players = vec![VoicePlayer {
            id: [7; 16], display_name: "Alex".into(), muted: false, volume: 1.0,
        }];
        assert_eq!(players_by_id(&players).len(), 1);
        assert_eq!(players_by_id(&players)[&[7; 16]].display_name, "Alex");
    }
}
