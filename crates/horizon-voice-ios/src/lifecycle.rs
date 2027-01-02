//! Host-driven audio lifecycle coordination for iOS voice adapters.
//!
//! This module deliberately does not call AVAudioSession, UIKit, or CPAL.
//! The launcher owns platform permissions and its shared audio session, then
//! feeds lifecycle events into this controller and executes the returned
//! actions on one serialized lifecycle executor.

/// Current microphone permission as reported by the host application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicrophonePermission {
    Unknown,
    Granted,
    Denied,
}

/// Work that the host launcher must perform for the audio lifecycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioLifecycleAction {
    /// Request permission using the launcher's native permission flow.
    RequestMicrophonePermission,
    /// Configure/activate the launcher's shared AVAudioSession.
    ActivateAudioSession,
    /// Open native input/output streams with the currently active route.
    OpenStreams,
    /// Drop any existing CPAL streams.
    StopStreams,
    /// Discard queued playback before resuming or tearing down.
    ClearPlayback,
    /// Replace streams for the new route and rebuild capture/playback pipelines.
    ///
    /// The host must recreate the capture pipeline and every per-source
    /// playback resampler using the formats exposed by the replacement streams.
    RestartStreams,
}

/// Serialized state machine coordinating permissions, interruptions and routes.
///
/// All methods must be called from the same host lifecycle executor. Audio
/// callbacks must never call this controller. The controller does not own or
/// deactivate the launcher's shared AVAudioSession.
pub struct AudioLifecycleController {
    allow_background_audio: bool,
    foreground: bool,
    desired: bool,
    permission: MicrophonePermission,
    permission_request_pending: bool,
    session_active: bool,
    session_activation_pending: bool,
    interrupted: bool,
    resume_blocked: bool,
    streams_open: bool,
    streams_pending: bool,
}

impl AudioLifecycleController {
    /// Create a controller. Background capture is opt-in and should only be
    /// enabled when the host app has the required background audio policy.
    pub fn new(allow_background_audio: bool) -> Self {
        Self {
            allow_background_audio,
            foreground: true,
            desired: false,
            permission: MicrophonePermission::Unknown,
            permission_request_pending: false,
            session_active: false,
            session_activation_pending: false,
            interrupted: false,
            resume_blocked: false,
            streams_open: false,
            streams_pending: false,
        }
    }

    /// Request voice startup using the host's latest permission snapshot.
    pub fn start(&mut self, permission: MicrophonePermission) -> Vec<AudioLifecycleAction> {
        self.desired = true;
        self.resume_blocked = false;
        self.permission = permission;
        if permission != MicrophonePermission::Unknown {
            self.permission_request_pending = false;
        }
        self.reconcile()
    }

    /// Explicitly stop voice streams. The shared host audio session is not
    /// deactivated because it may also be used by the launcher or game.
    pub fn stop(&mut self) -> Vec<AudioLifecycleAction> {
        self.desired = false;
        self.permission_request_pending = false;
        self.session_activation_pending = false;
        self.stop_streams()
    }

    /// Complete the launcher's microphone permission request.
    pub fn on_permission_result(
        &mut self,
        granted: bool,
    ) -> Vec<AudioLifecycleAction> {
        self.permission_request_pending = false;
        self.permission = if granted {
            MicrophonePermission::Granted
        } else {
            MicrophonePermission::Denied
        };
        self.reconcile()
    }

    /// Complete the launcher's shared audio-session activation attempt.
    ///
    /// A failed activation does not spin in an automatic retry loop. The host
    /// may call retry after surfacing the error or receiving a suitable event.
    pub fn on_session_activation_result(
        &mut self,
        active: bool,
    ) -> Vec<AudioLifecycleAction> {
        self.session_activation_pending = false;
        self.session_active = active;
        self.reconcile()
    }

    /// Confirm whether a requested native stream open actually succeeded.
    pub fn on_streams_opened(&mut self, opened: bool) -> Vec<AudioLifecycleAction> {
        self.streams_pending = false;
        if opened && self.can_run() && self.session_active {
            self.streams_open = true;
            Vec::new()
        } else if opened {
            self.streams_open = false;
            vec![
                AudioLifecycleAction::StopStreams,
                AudioLifecycleAction::ClearPlayback,
            ]
        } else {
            self.streams_open = false;
            vec![AudioLifecycleAction::ClearPlayback]
        }
    }

    /// Confirm completion of a route-driven stream replacement.
    pub fn on_streams_restarted(&mut self, restarted: bool) -> Vec<AudioLifecycleAction> {
        self.on_streams_opened(restarted)
    }

    /// Begin an OS audio interruption. Streams are stopped before the host
    /// waits for the matching interruption-ended notification.
    pub fn on_interruption_began(&mut self) -> Vec<AudioLifecycleAction> {
        self.interrupted = true;
        self.session_active = false;
        self.session_activation_pending = false;
        self.stop_streams()
    }

    /// End an OS interruption. Resume only when the OS says resumption is
    /// appropriate; otherwise wait for an explicit user retry/start action.
    pub fn on_interruption_ended(
        &mut self,
        should_resume: bool,
    ) -> Vec<AudioLifecycleAction> {
        self.interrupted = false;
        self.session_active = false;
        self.resume_blocked = !should_resume;
        self.reconcile()
    }

    /// Notify the controller that the app entered the background.
    pub fn on_app_backgrounded(&mut self) -> Vec<AudioLifecycleAction> {
        self.foreground = false;
        if self.allow_background_audio {
            return Vec::new();
        }
        self.session_active = false;
        self.session_activation_pending = false;
        self.stop_streams()
    }

    /// Notify the controller that the app returned to the foreground.
    pub fn on_app_foregrounded(&mut self) -> Vec<AudioLifecycleAction> {
        self.foreground = true;
        self.reconcile()
    }

    /// Handle a system route change (receiver, speaker, wired or Bluetooth).
    ///
    /// RestartStreams is a host operation: drop old streams, open the new
    /// route, then rebuild the capture pipeline and all source resamplers.
    pub fn on_route_changed(&mut self) -> Vec<AudioLifecycleAction> {
        if !self.can_run() || !self.session_active {
            return self.reconcile();
        }
        if self.streams_open || self.streams_pending {
            self.streams_open = false;
            self.streams_pending = true;
            vec![
                AudioLifecycleAction::ClearPlayback,
                AudioLifecycleAction::RestartStreams,
            ]
        } else {
            self.reconcile()
        }
    }

    /// Report a CPAL/device stream failure. The controller stops both streams
    /// and clears queued playback, but leaves retry policy to the host.
    pub fn on_stream_failed(&mut self) -> Vec<AudioLifecycleAction> {
        self.streams_open = false;
        self.streams_pending = false;
        vec![
            AudioLifecycleAction::StopStreams,
            AudioLifecycleAction::ClearPlayback,
        ]
    }

    /// Retry startup after a recoverable host-side failure.
    pub fn retry(&mut self) -> Vec<AudioLifecycleAction> {
        self.resume_blocked = false;
        self.reconcile()
    }

    pub fn is_desired(&self) -> bool {
        self.desired
    }

    pub fn streams_open(&self) -> bool {
        self.streams_open
    }

    pub fn microphone_permission(&self) -> MicrophonePermission {
        self.permission
    }

    fn can_run(&self) -> bool {
        self.desired
            && self.permission == MicrophonePermission::Granted
            && !self.interrupted
            && !self.resume_blocked
            && (self.foreground || self.allow_background_audio)
    }

    fn reconcile(&mut self) -> Vec<AudioLifecycleAction> {
        if !self.desired {
            return self.stop_streams();
        }

        match self.permission {
            MicrophonePermission::Unknown => {
                if self.permission_request_pending {
                    Vec::new()
                } else {
                    self.permission_request_pending = true;
                    vec![AudioLifecycleAction::RequestMicrophonePermission]
                }
            }
            MicrophonePermission::Denied => self.stop_streams(),
            MicrophonePermission::Granted => {
                if !self.can_run() {
                    return self.stop_streams();
                }
                if self.session_active {
                    if self.streams_open || self.streams_pending {
                        Vec::new()
                    } else {
                        self.streams_pending = true;
                        vec![AudioLifecycleAction::OpenStreams]
                    }
                } else if self.session_activation_pending {
                    Vec::new()
                } else {
                    self.session_activation_pending = true;
                    vec![AudioLifecycleAction::ActivateAudioSession]
                }
            }
        }
    }

    fn stop_streams(&mut self) -> Vec<AudioLifecycleAction> {
        if self.streams_open || self.streams_pending {
            self.streams_open = false;
            self.streams_pending = false;
            vec![
                AudioLifecycleAction::StopStreams,
                AudioLifecycleAction::ClearPlayback,
            ]
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use AudioLifecycleAction as Action;
    use MicrophonePermission as Permission;

    fn start_to_open(controller: &mut AudioLifecycleController) {
        assert_eq!(
            controller.start(Permission::Granted),
            vec![Action::ActivateAudioSession]
        );
        assert_eq!(
            controller.on_session_activation_result(true),
            vec![Action::OpenStreams]
        );
        assert!(controller.on_streams_opened(true).is_empty());
        assert!(controller.streams_open());
    }

    #[test]
    fn requests_permission_before_activating_audio_session() {
        let mut lifecycle = AudioLifecycleController::new(false);
        assert_eq!(
            lifecycle.start(Permission::Unknown),
            vec![Action::RequestMicrophonePermission]
        );
        assert!(lifecycle.on_app_foregrounded().is_empty());
        assert_eq!(
            lifecycle.on_permission_result(true),
            vec![Action::ActivateAudioSession]
        );
        assert_eq!(
            lifecycle.on_session_activation_result(true),
            vec![Action::OpenStreams]
        );
        assert!(lifecycle.on_streams_opened(true).is_empty());
        assert!(lifecycle.streams_open());
    }

    #[test]
    fn denied_permission_never_opens_streams() {
        let mut lifecycle = AudioLifecycleController::new(false);
        assert!(lifecycle.start(Permission::Denied).is_empty());
        assert!(lifecycle.on_permission_result(false).is_empty());
        assert!(!lifecycle.streams_open());
        assert_eq!(lifecycle.microphone_permission(), Permission::Denied);
    }

    #[test]
    fn interruption_stops_streams_and_resumes_only_when_allowed() {
        let mut lifecycle = AudioLifecycleController::new(false);
        start_to_open(&mut lifecycle);
        assert_eq!(
            lifecycle.on_interruption_began(),
            vec![Action::StopStreams, Action::ClearPlayback]
        );
        assert!(!lifecycle.streams_open());
        assert_eq!(
            lifecycle.on_interruption_ended(true),
            vec![Action::ActivateAudioSession]
        );
        assert_eq!(
            lifecycle.on_session_activation_result(true),
            vec![Action::OpenStreams]
        );
        assert!(lifecycle.on_streams_opened(true).is_empty());
        assert!(lifecycle.streams_open());
    }

    #[test]
    fn declined_interruption_resume_waits_for_explicit_retry() {
        let mut lifecycle = AudioLifecycleController::new(false);
        start_to_open(&mut lifecycle);
        lifecycle.on_interruption_began();
        assert!(lifecycle.on_interruption_ended(false).is_empty());
        assert_eq!(lifecycle.retry(), vec![Action::ActivateAudioSession]);
        assert_eq!(
            lifecycle.on_session_activation_result(true),
            vec![Action::OpenStreams]
        );
    }

    #[test]
    fn background_pauses_by_default_and_foreground_reactivates() {
        let mut lifecycle = AudioLifecycleController::new(false);
        start_to_open(&mut lifecycle);
        assert_eq!(
            lifecycle.on_app_backgrounded(),
            vec![Action::StopStreams, Action::ClearPlayback]
        );
        assert!(!lifecycle.streams_open());
        assert_eq!(
            lifecycle.on_app_foregrounded(),
            vec![Action::ActivateAudioSession]
        );
    }

    #[test]
    fn explicitly_enabled_background_audio_keeps_streams_open() {
        let mut lifecycle = AudioLifecycleController::new(true);
        start_to_open(&mut lifecycle);
        assert!(lifecycle.on_app_backgrounded().is_empty());
        assert!(lifecycle.streams_open());
        assert!(lifecycle.on_app_foregrounded().is_empty());
    }

    #[test]
    fn route_change_restarts_streams_and_requires_host_confirmation() {
        let mut lifecycle = AudioLifecycleController::new(false);
        start_to_open(&mut lifecycle);
        assert_eq!(
            lifecycle.on_route_changed(),
            vec![Action::ClearPlayback, Action::RestartStreams]
        );
        assert!(!lifecycle.streams_open());
        assert!(lifecycle.on_streams_restarted(true).is_empty());
        assert!(lifecycle.streams_open());
    }

    #[test]
    fn failed_stream_restart_does_not_claim_audio_is_running() {
        let mut lifecycle = AudioLifecycleController::new(false);
        start_to_open(&mut lifecycle);
        lifecycle.on_route_changed();
        assert_eq!(
            lifecycle.on_streams_restarted(false),
            vec![Action::ClearPlayback]
        );
        assert!(!lifecycle.streams_open());
        assert_eq!(lifecycle.retry(), vec![Action::OpenStreams]);
    }

    #[test]
    fn stop_does_not_reopen_after_late_activation_until_restarted() {
        let mut lifecycle = AudioLifecycleController::new(false);
        assert_eq!(
            lifecycle.start(Permission::Granted),
            vec![Action::ActivateAudioSession]
        );
        assert!(lifecycle.stop().is_empty());
        assert!(lifecycle.on_session_activation_result(true).is_empty());
        assert!(!lifecycle.streams_open());
        assert_eq!(
            lifecycle.start(Permission::Granted),
            vec![Action::OpenStreams]
        );
        assert!(lifecycle.on_streams_opened(true).is_empty());
        assert!(lifecycle.streams_open());
        assert_eq!(
            lifecycle.stop(),
            vec![Action::StopStreams, Action::ClearPlayback]
        );
    }

    #[test]
    fn stream_failure_clears_playback_without_automatic_retry_loop() {
        let mut lifecycle = AudioLifecycleController::new(false);
        start_to_open(&mut lifecycle);
        assert_eq!(
            lifecycle.on_stream_failed(),
            vec![Action::StopStreams, Action::ClearPlayback]
        );
        assert!(!lifecycle.streams_open());
        assert_eq!(lifecycle.retry(), vec![Action::OpenStreams]);
    }
}
