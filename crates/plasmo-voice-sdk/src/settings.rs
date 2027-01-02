use crate::{SettingsError, VoiceSettings, VoiceUiAction};

/// Host category used to validate platform-specific settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostPlatform {
    Desktop,
    Mobile,
}

/// Applies a settings-related UI action using one shared policy on every host.
///
/// Returns true when a setting changed, false for actions owned by another
/// subsystem (player controls/device refresh) or a no-op. Invalid settings are
/// rejected without partially mutating the current settings.
pub fn apply_settings_action(
    settings: &mut VoiceSettings,
    action: &VoiceUiAction,
    platform: HostPlatform,
) -> Result<bool, SettingsError> {
    let mut next = settings.clone();

    match action {
        VoiceUiAction::SetVoiceEnabled(value) => next.voice_enabled = *value,
        VoiceUiAction::SetMicrophoneMuted(value) => next.microphone_muted = *value,
        VoiceUiAction::SetDeafened(value) => next.deafened = *value,
        VoiceUiAction::SetPushToTalk(value) => next.push_to_talk = *value,
        VoiceUiAction::SetPushToTalkToggle(value) => next.push_to_talk_toggle = *value,
        VoiceUiAction::SetVoiceActivationThreshold(value) => next.voice_activation_threshold_dbfs = *value,
        VoiceUiAction::SetVoiceActivationHoldFrames(value) => next.voice_activation_hold_frames = *value,
        VoiceUiAction::SetNoiseSuppression(value) => next.noise_suppression = *value,
        VoiceUiAction::SetActivationDistance(value) => next.activation_distance = *value,
        VoiceUiAction::SetMicrophoneGain(value) => next.microphone_gain = *value,
        VoiceUiAction::SetOutputGain(value) => next.output_gain = *value,
        VoiceUiAction::SelectInputDevice(value) => next.input_device_id = value.clone(),
        VoiceUiAction::SelectOutputDevice(value) => next.output_device_id = value.clone(),
        VoiceUiAction::SetPushToTalkBinding(value) => next.push_to_talk_binding = value.clone(),
        VoiceUiAction::SetPlayerMuted { .. }
        | VoiceUiAction::SetPlayerVolume { .. }
        | VoiceUiAction::RequestDeviceRefresh => return Ok(false),
    }

    match platform {
        HostPlatform::Desktop => next.validate_for_desktop()?,
        HostPlatform::Mobile => next.validate()?,
    }

    let changed = *settings != next;
    *settings = next;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_actions_update_settings() {
        let mut settings = VoiceSettings::default();
        assert!(apply_settings_action(
            &mut settings,
            &VoiceUiAction::SetMicrophoneMuted(true),
            HostPlatform::Mobile,
        ).unwrap());
        assert!(settings.microphone_muted);
    }

    #[test]
    fn desktop_ptt_requires_binding_but_mobile_touch_ptt_does_not() {
        let mut mobile = VoiceSettings { push_to_talk: false, ..VoiceSettings::default() };
        assert!(apply_settings_action(
            &mut mobile,
            &VoiceUiAction::SetPushToTalk(true),
            HostPlatform::Mobile,
        ).unwrap());
        assert!(mobile.push_to_talk);

        let mut desktop = VoiceSettings { push_to_talk: false, ..VoiceSettings::default() };
        assert_eq!(
            apply_settings_action(
                &mut desktop,
                &VoiceUiAction::SetPushToTalk(true),
                HostPlatform::Desktop,
            ),
            Err(SettingsError::MissingPushToTalkBinding),
        );
        assert!(!desktop.push_to_talk);
    }

    #[test]
    fn invalid_action_does_not_partially_change_settings() {
        let mut settings = VoiceSettings::default();
        let before = settings.clone();
        assert_eq!(
            apply_settings_action(
                &mut settings,
                &VoiceUiAction::SetOutputGain(f32::NAN),
                HostPlatform::Mobile,
            ),
            Err(SettingsError::InvalidOutputGain),
        );
        assert_eq!(settings, before);
    }

    #[test]
    fn desktop_can_set_binding_before_enabling_ptt() {
        let mut settings = VoiceSettings::default();
        apply_settings_action(
            &mut settings,
            &VoiceUiAction::SetPushToTalkBinding(Some("V".into())),
            HostPlatform::Desktop,
        ).unwrap();
        apply_settings_action(
            &mut settings,
            &VoiceUiAction::SetPushToTalk(true),
            HostPlatform::Desktop,
        ).unwrap();
        assert!(settings.push_to_talk);
    }


    #[test]
    fn voice_activation_and_noise_actions_update_settings() {
        let mut settings = VoiceSettings::default();
        assert!(apply_settings_action(
            &mut settings,
            &VoiceUiAction::SetVoiceActivationThreshold(Some(-42.0)),
            HostPlatform::Mobile,
        ).unwrap());
        assert_eq!(settings.voice_activation_threshold_dbfs, Some(-42.0));
        assert!(apply_settings_action(
            &mut settings,
            &VoiceUiAction::SetNoiseSuppression(false),
            HostPlatform::Mobile,
        ).unwrap());
        assert!(!settings.noise_suppression);
    }

    #[test]
    fn non_settings_actions_are_left_to_the_host_adapter() {
        let mut settings = VoiceSettings::default();
        assert!(!apply_settings_action(
            &mut settings,
            &VoiceUiAction::RequestDeviceRefresh,
            HostPlatform::Desktop,
        ).unwrap());
    }
}
