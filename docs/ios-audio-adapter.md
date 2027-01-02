# iOS voice audio adapter

The workspace crate `horizon-voice-ios` exposes `horizon_voice_ios::audio::VoiceAudio`
and `horizon_voice_ios::bridge`. The CoreAudio device layer is compiled only for
`target_os = "ios"`; its bounded SPSC ring is host-testable on non-iOS systems.

## Current implementation

- Opens the current default iOS input and output devices through CPAL/CoreAudio.
- Accepts the same common sample formats used by Earshot's CPAL adapter:
  `F32`, `I16`, `U16` and `I32`.
- Downmixes any interleaved microphone channel layout to mono in the SPSC
  callback before the portable capture pipeline resamples and encodes it.
- Converts samples directly inside bounded ring operations; the real-time callbacks
  do not allocate temporary PCM buffers or acquire a mutex.
- Uses one producer/consumer pair per direction. Producer overflow drops incoming
  samples; output underruns are filled with the sample format's silence value.
- SPSC ownership is strict: the capture callback is the sole capture producer and
  the voice worker is its sole consumer; the playback worker is the sole playback
  producer and the output callback is its sole consumer. Do not clone either endpoint
  or call it concurrently from multiple threads.
- A playback clear is a generation request. The consumer applies it at the next
  callback boundary; samples already queued at that boundary are discarded. A clear
  racing with another clear remains pending for the next consumer pass.
- Caps each queue near 250 ms (the ring rounds its capacity to a power of two).
- Playback clear is requested atomically by the runtime and applied by the output
  callback, preserving single-consumer ownership.
- Downmixes all input layouts to mono before portable resampling, matching Earshot's capture path.
- Applies configurable microphone gain, 80 Hz high-pass and adaptive noise gate outside the real-time callback.
- Exposes input meter (dBFS), estimated noise floor and native sample rate to the runtime. A streaming
  VoicePlaybackResampler preserves interpolation phase across frames and maps
  each source to the output route's rate and mono/stereo layout.

## Startup order

1. On the UIKit main thread, the launcher configures and activates its shared
   `AVAudioSession` using the supported host API. It must not compete with the
   launcher's own audio-session policy.
2. The app bundle supplies `NSMicrophoneUsageDescription` and requests microphone
   permission through the launcher's iOS permission flow.
3. Open `VoiceAudio::open()` from the voice lifecycle/worker thread.
4. Call `read_capture(max_samples)` on the voice worker, then pass the native-rate
   interleaved f32 samples to `create_capture_pipeline` and `capture_and_send`.
5. For each remote source, create and retain one `VoicePlaybackResampler` using
   `create_playback_resampler`. Feed subsequent decoded frames through
   `queue_decoded_frame`; do not share one converter between sources.
6. Apply PTT and VAD state through `VoiceSettings::configure_transmit_gate` and
   `apply_capture_preferences`. Default mode is PTT (closed until a press); voice
   activation is an explicit alternate mode with a default threshold of -45 dBFS.
7. On mute, deafen, disconnect or teardown, call `clear_playback()` when needed
   and drop `VoiceAudio` to stop both CPAL streams.

## Remaining iOS work

- Explicit device selection and fallback/retry behavior after a route becomes
  unavailable.
- AVAudioSession interruption, route-change, Bluetooth, background/foreground and
  reactivation handling, coordinated with the launcher rather than configured
  independently by this crate.
- A lifecycle manager that restarts the CPAL streams after route changes and rebuilds
  the capture pipeline and every source playback resampler using the new device format.
- Physical iPhone tests for speaker, receiver, wired headset and Bluetooth routes.
- Full Voxel integration against its exact embedded Horizon SDK and a live Paper +
  Plasmo Voice 2.2.x server.

The ring buffer's unit tests are not proof of CoreAudio behavior. Likewise,
`cargo check --target aarch64-apple-ios` is not proof that Voxel's HMOD sandbox
can access microphone capture, networking or the in-game UI.
