# iOS voice audio adapter

The workspace crate `horizon-voice-ios` exposes `horizon_voice_ios::audio::VoiceAudio`
and `horizon_voice_ios::bridge`. Both modules are compiled only for `target_os = "ios"`;
the adapter uses CPAL's Apple CoreAudio backend. No desktop
audio backend is part of the iOS product dependency graph.

## Startup order

1. On the UIKit main thread, call `horizon_ios::prepare_voice_audio_session()`.
2. Handle any returned error and let iOS present the microphone permission prompt when the
   input stream is first opened. The app must provide `NSMicrophoneUsageDescription`.
3. Open `VoiceAudio::open()` from the voice runtime's lifecycle thread.
4. Read microphone samples with `read_capture(max_samples)`; the returned PCM is interleaved
   f32 at `input_format()`'s native sample rate and channel count.
5. Feed the samples through the existing capture resampler/Opus encoder and Plasmo transmit
   pipeline.
6. Queue interleaved f32 speaker PCM using `queue_playback()`. Its native rate and channel
   count are reported by `output_format()`.
7. On mute/deafen/disconnect, clear queued playback as appropriate and drop `VoiceAudio`
   to stop both streams.

## Current limitations

- The first adapter supports the iOS default input/output routes and f32 streams. It returns a
  clear error for another sample format rather than silently misinterpreting PCM.
- Device changes, interruptions, route changes, Bluetooth transitions and audio-session
  reactivation still need lifecycle handling.
- The callback queues are bounded but currently mutex-backed; replace them with a lock-free
  ring buffer before treating this as latency-hardened production audio.
- This adapter is not yet connected to the Plasmo runtime/HMOD event loop and has not been
  compiled against the exact Voxel iOS SDK or tested on a physical iPhone.

The bridge now feeds captured PCM into the existing `VoiceCapturePipeline` and
`VoiceTransmitGate`, then sends encrypted frames through the existing UDP transport. It also
converts decoded PCM to the iOS output route's sample rate/channel layout before queueing.

This is still a host-facing bridge, not a complete in-game integration: the HMOD event loop
must own `VoiceAudio`, construct the capture pipeline after Plasmo negotiation, call
`capture_and_send` on its worker, and forward decoded source frames through
`queue_decoded_frame`. No end-to-end iPhone test has been performed.
