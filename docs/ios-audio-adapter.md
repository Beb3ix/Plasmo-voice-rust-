# iOS voice audio adapter

The workspace crate `horizon-voice-ios` exposes the host-testable
`horizon_voice_ios::lifecycle`, `ring` and `playback` modules. The native
CoreAudio device layer is compiled only for `target_os = "ios"`.

## Current implementation

- Opens the current default iOS input and output devices through CPAL/CoreAudio.
- Accepts the common `F32`, `I16`, `U16` and `I32` device sample formats.
- Downmixes interleaved microphone input to mono before portable resampling.
- Converts samples directly inside bounded ring operations; real-time callbacks
  do not allocate temporary PCM buffers or acquire a mutex.
- Uses one strict SPSC producer/consumer pair per direction. The capture
  callback is the sole capture producer and the voice worker is its sole
  consumer; the playback worker is the sole playback producer and the output
  callback is its sole consumer. Endpoints must not be cloned or called
  concurrently from multiple threads.
- Drops incoming samples on capture/playback queue overflow and fills output
  underruns with the device format's silence value.
- Caps each queue near 250 ms (capacity rounds to a power of two).
- Applies configurable microphone gain, 80 Hz high-pass and adaptive noise gate
  outside the real-time callback.
- Exposes capture level/noise-floor information and native sample rate to the
  runtime. Each remote source retains an independent streaming playback
  resampler so interpolation phase is not shared across speakers.
- Applies playback clear requests at a consumer boundary. A clear racing with
  another clear remains observable on the next consumer pass.

## Host-driven lifecycle controller

`lifecycle::AudioLifecycleController` is a portable state machine. It does not
call UIKit, AVAudioSession or CPAL and does not take ownership of the launcher's
shared audio session. Horizon, Voxel or another host must create one controller
per voice runtime and call it from one serialized lifecycle executor. Never
call it from an audio callback.

The host passes platform events into the controller and executes each returned
`AudioLifecycleAction`:

| Action | Host responsibility |
| --- | --- |
| `RequestMicrophonePermission` | Use the host's native microphone permission flow, then call `on_permission_result`. |
| `ActivateAudioSession` | Configure/activate the launcher's shared AVAudioSession, then call `on_session_activation_result`. |
| `OpenStreams` | Open `VoiceAudio::open()`, construct the capture pipeline and per-source playback resamplers, then call `on_streams_opened`. |
| `ClearPlayback` | Call `VoiceAudio::clear_playback()` before dropping or replacing the streams. |
| `StopStreams` | Drop the current `VoiceAudio` instance so both CPAL streams stop. |
| `RestartStreams` | Drop old streams, open the new route, rebuild the capture pipeline and every source resampler, then call `on_streams_restarted`. |

Call `start(permission_snapshot)` when voice is enabled. Forward microphone
permission results, audio-session activation results, interruption begin/end,
app background/foreground and route-change notifications to the matching
controller methods. On a stream error, call `on_stream_failed`; the controller
clears playback and stops the streams without entering an automatic retry loop.
The host may call `retry` after an appropriate user action or recoverable
platform event.

Background capture is disabled by default. Construct the controller with
`allow_background_audio = true` only when the host has configured and is
entitled to use the required iOS background audio mode. If an interruption ends
with `should_resume = false`, the controller waits for an explicit retry/start
instead of silently restarting the microphone. The controller intentionally
does not deactivate AVAudioSession during voice teardown because that session
may also be used by the launcher or game.

## Startup and data flow

1. The launcher configures its shared `AVAudioSession` on the appropriate
   platform thread and obtains microphone permission through its native flow.
2. The host starts the lifecycle controller with the current permission state
   and executes the returned actions.
3. Once streams are open, call `read_capture(max_samples)` on the voice worker,
   then pass the native-rate mono f32 samples to
   `create_capture_pipeline` and `capture_and_send`.
4. For each remote source, retain one `VoicePlaybackResampler` created with
   `create_playback_resampler`. Feed decoded frames through
   `queue_decoded_frame`; do not share a converter between sources.
5. Apply PTT and VAD state through `VoiceSettings::configure_transmit_gate`
   and `apply_capture_preferences`. Default mode is PTT (closed until a
   press); voice activation is an explicit alternate mode with a default
   threshold of -45 dBFS.
6. On mute, deafen, disconnect or teardown, clear playback and drop
   `VoiceAudio`.

## Remaining verification

- Wire the lifecycle controller to Horizon and Voxel's real iOS permission,
  AVAudioSession interruption, route-change and app-state notifications.
- Confirm the exact Voxel HMOD ABI and the host's microphone/network/UI
  entitlements.
- Test on a physical iPhone: speaker, receiver, wired headset, Bluetooth,
  interruptions, background/foreground and route changes.
- Run live end-to-end interoperability against Paper and Plasmo Voice 2.2.x,
  including microphone uplink, playback, and `PlayerAudioEnd`.

The ring/lifecycle unit tests are not proof of CoreAudio behavior.
Likewise, `cargo check --target aarch64-apple-ios` is not proof that the
Voxel HMOD sandbox can access microphone capture, networking or in-game UI.
