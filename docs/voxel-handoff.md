# TAD Voice — Voxel iOS engineering handoff

This document defines the boundary between the reusable TAD Voice implementation and the Voxel-specific work required to ship it.

## Project and source provenance

- Project: **TAD Voice — iOS**
- Organization: **TAD (The Axioma Dev)**
- Project developers: **Beb3ix and Devyko**
- Source repository: https://github.com/Beb3ix/Plasmo-voice-rust-
- Integration PR: https://github.com/Beb3ix/Plasmo-voice-rust-/pull/6
- Server protocol target: Plasmo Voice 2.2.x; live compatibility verification remains required.

The handoff must identify the exact source commit SHA supplied by TAD. Generate a source/checksum manifest with scripts/make-provenance.sh from a clean checkout. For signed releases, use an offline key controlled by TAD maintainers; never send its private key to Voxel, commit it to source control or embed it in the app. Publish the public-key fingerprint independently.

## Existing portable components

| Component | Responsibility | Handoff state |
|---|---|---|
| horizon-voice-protocol | Plasmo UDP framing, control packet codecs, RSA/AES negotiation | Implemented; live-server fixtures/interop still required |
| horizon-voice-session | Control-channel/session lifecycle and negotiated config | Implemented; host event wiring required |
| horizon-voice-udp | Non-blocking UDP, ping/keepalive, encrypted audio send/receive | Implemented; host polling/reconnect required |
| horizon-voice-audio | Opus framing, capture resampling, jitter, PLC, spatial mixer | Implemented in portable core; compare against server reference |
| horizon-voice-runtime | Source routing, capture gate, per-player mute/deafen, runtime facade | Implemented; host scheduler required |
| plasmo-voice-sdk | Shared launcher API and settings/UI state model | Implemented; host UI adapter required |
| horizon-voice-ios | CoreAudio adapter, SPSC PCM rings, F32/I16/U16/I32 conversion | Source implemented; iOS/device validation required |

The native HMOD under integration/horizon/hmod is a **receive-side prototype**. It is not a complete transmit client and is not evidence that Voxel 0.17.1 embeds the same Horizon SDK revision used by CI.

## Voxel work required

1. **Confirm the exact host ABI.** Record the Voxel 26.3 engine commit, Horizon Mod API version, Mixins revision, Rust target and supported HMOD ABI. Build a minimal test mod against that exact shipped revision before voice integration.
2. **Minecraft control channel.** Register and forward the plasmo:voice/v2 custom payload. Send replies through the normal Minecraft connection. Do not create a second TCP session for voice.
3. **UDP transport.** Execute VoiceRuntime actions, open the server-announced UDP endpoint on a network worker, and poll the socket outside render/audio callbacks. Apply reconnect/backoff on disconnect and hard timeout.
4. **Microphone permission and audio session.** Supply NSMicrophoneUsageDescription; use Voxel's permission bridge and the process-wide AVAudioSession. Do not configure a competing audio session from a plugin. Stop capture immediately on mute, disconnect, permission revocation, interruption or app backgrounding.
5. **Audio callback integration.** Use the SPSC VoiceAudio adapter or Voxel's documented audio backend. Never perform networking, locking, unbounded allocation or Opus work inside a real-time CoreAudio callback.
6. **Scheduling and mixer.** Drive UDP polling on a worker and source playout at 20 ms cadence. Resolve player/entity positions from Voxel's world model and apply per-source volume, spatial attenuation and panning in the game mixer.
7. **Touch UI.** Add an in-game HUD Voice button and panel with voice status, mute, deafen, hold-to-talk, player list, per-player mute/volume, and clear permission/connection error states. Reset PTT on touch cancellation, panel close, world leave, app suspension and disconnect.
8. **Voice processing.** Apply VoiceSettings through configure_capture_pipeline and
   configure_transmit_gate. PTT is the default; when PTT is disabled, the SDK's
   voice activation threshold (default -45 dBFS) and frame hold are used. Keep
   the microphone meter and noise-floor values updated in VoiceUiState. PTT must
   release on touch cancellation, app suspension, world leave and disconnect.
9. **Lifecycle.** Handle AVAudioSession interruption/route-change notifications, Bluetooth/headset changes, foreground/background transitions and device reinitialization. Rebuild resamplers after device sample-rate/channel changes.
10. **Credits.** Preserve the source notices below and add a Voxel About/Credits entry identifying TAD Voice as an integrated third-party component. Credit Voxel engineers for their own host adapter/UI changes separately.

## Stable SDK entry points

Use plasmo-voice-sdk as the public host boundary. Principal types include:

- VoiceRuntime — session, control events and source playout.
- VoiceCapturePipeline — capture PCM to resampled 20 ms Opus frames.
- VoiceTransmitGate — voice-enabled, mic mute and PTT gating.
- UdpVoiceTransport — encrypted UDP send/receive and keepalive.
- VoiceAudioRouter — source metadata, jitter, Opus/PCM decode and mute/deafen.
- VoiceSettings, VoiceUiState, VoiceUiAction — UI state/action contract.
- horizon_voice_ios::audio::VoiceAudio and horizon_voice_ios::bridge — iOS capture/playback adapter.
- plasmo_voice_sdk::identity::record() — project provenance string for diagnostics/About screen.

Read docs/host-integration.md, docs/launcher-integration.md, docs/ios-audio-adapter.md and docs/voxel-hmod-integration.md before coding.

## Scope inherited from Earshot

The original Earshot client also contains Simple Voice Chat-specific group
management, group invitations, whisper and group join/leave chimes. Those are not
ported into this Plasmo-only target because Plasmo Voice 2.2.x does not expose the
same group/whisper protocol. They are not missing implementations for this target.

## Required acceptance tests

- [ ] Build against the exact Voxel 0.17.1 / Minecraft 26.3 engine and HMOD ABI.
- [ ] Confirm the mod can register the channel, send TCP custom payloads and open UDP.
- [ ] Request microphone permission once and behave correctly for allow/deny/revoke.
- [ ] Capture and play audio on a physical iPhone using receiver, speaker and headset routes.
- [ ] Verify SPSC ring underrun, overflow, clear, mono/stereo, multichannel downmix and F32/I16/U16/I32.
- [ ] Verify PTT hold/toggle, release on interruption, VAD threshold/hold and noise-suppression controls.
- [ ] Verify audio-session interruption, route change, background/foreground and reconnect.
- [ ] Verify 20 ms Opus packetization at the server-negotiated sample rate.
- [ ] Verify encryption, ping/keepalive and both packet directions against unmodified Paper + Plasmo Voice 2.2.x.
- [ ] Join with an unmodified Plasmo Voice client and verify two-way voice.
- [ ] Verify source end, player disconnect, mute, deafen, PTT release and spatial audio.
- [ ] Record tested Voxel/Horizon/Mixins revisions and attach CI/device logs.
- [ ] Preserve TAD and third-party notices in the distributed build.

A root workspace CI pass proves only the Rust checks in that workflow. It does not prove Voxel ABI compatibility or real-device audio. A live two-client server test is mandatory before describing the integration as complete.

## Attribution, license and downstream changes

The root LICENSE is MIT. MIT permits use, modification, redistribution and commercial inclusion, provided the copyright and permission notice is retained in copies or substantial portions. It does **not** require Voxel to publish its proprietary launcher source code. It also does not transfer authorship of TAD Voice source to the integrator.

The following must be kept with any source or binary redistribution:

- Root LICENSE and COPYRIGHT.md.
- THIRD_PARTY_NOTICES.md and the complete licenses/ directory.
- TAD Voice project credit: TAD (The Axioma Dev), developers Beb3ix and Devyko.
- Earshot author/license credit and opus-rs BSD-3-Clause notice where applicable.

Voxel may separately identify and copyright its own changes. It must not replace the upstream source history, remove notices, or describe unchanged TAD Voice components as wholly authored by Voxel. The TAD Voice name and logo must not be used to imply an official Voxel/TAD partnership or official TAD release without authorization.

For any broader commercial or exclusive licensing arrangement, obtain a separate written agreement from the relevant rights holders. This document records the project's intended attribution; it is not legal advice or a substitute for a signed agreement.
