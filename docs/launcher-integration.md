# iOS launcher integration contract

## Product scope

**This project targets iOS only.** The supported host integrations are:

| Host | Target | Voice UI |
|---|---|---|
| Voxel | iOS / arm64 | In-game Voice button and touch panel |
| Horizon | iOS / arm64 | In-game Voice button and touch panel |

Windows, macOS and Linux are not product targets. Rust core crates may still be unit-tested on development hosts, but no desktop voice client, desktop UI or desktop audio backend is planned.

The portable protocol/session/runtime remains shared between the two iOS launchers. Launcher-specific code is limited to the host bridge and UI. Do not fork the Plasmo protocol implementation.

## iOS host requirements

1. **Microphone permission:** request permission through the launcher's iOS permission bridge before opening capture. Handle denied/restricted states without crashing or repeatedly prompting.
2. **Audio session:** coordinate AVAudioSession category/mode, activation, route changes, interruptions, background/foreground transitions and restoration with the host. Do not configure a competing audio session behind the launcher's back.
3. **Capture:** provide mono/stereo PCM chunks to VoiceCapturePipeline from a bounded worker. The real-time audio callback must never block, allocate unboundedly, or call Minecraft networking.
4. **Playback:** schedule 20 ms source playout and feed the launcher's mixer/audio stream. Preserve spatial placement and avoid creating one unmanaged OS audio session per source.
5. **Touch PTT:** implement press-and-hold with guaranteed release on touch cancellation, panel close, app suspension, disconnect and permission revocation.
6. **HUD:** show an in-game Voice button while connected. Respect safe areas, dynamic resolution, notches, gesture regions and existing Voxel/Horizon controls. A home-screen-only control is insufficient.
7. **Player controls:** provide nearby speakers, per-player mute/volume, global deafen, voice enable and connection diagnostics.
8. **Persistence:** store settings in the launcher's per-app/per-instance data directory; never assume a desktop filesystem path.
9. **Diagnostics:** write a bounded, rotating `plasmo-voice.log` in the launcher's accessible mod-data directory. Never log voice keys, raw audio, private identifiers or credentials.

## Shared runtime contract

Use `plasmo-voice-sdk` and its existing `VoiceRuntime`, `VoiceCapturePipeline`, `VoiceTransmitGate`, `VoiceSettings`, `VoiceUiState` and `VoiceUiAction` APIs.

The iOS host must:

- forward `plasmo:voice/v2` custom payloads to the shared session;
- execute control-payload actions on the Minecraft connection;
- open and poll UDP off the render thread;
- feed decrypted source frames to the host mixer;
- feed captured PCM to the portable capture pipeline;
- resolve player/entity positions from the host's world model;
- handle disconnect/reconnect and all iOS audio lifecycle events.

Do not reimplement handshake, encryption, UDP packet parsing, Opus framing or jitter buffering in the iOS adapter.

## Earshot reuse policy

Earshot is an independent MIT project with a vendored opus-rs component under BSD-3-Clause. Its source may be reused where it materially improves the iOS implementation, while preserving the original copyright/license notices and the separate opus-rs license. Before porting any file, compare it with the existing Plasmo Voice Rust crates: prefer adapting a focused implementation over importing a duplicate voice engine. Earshot's current cpal device selection and desktop-oriented UI are not to be copied as an iOS integration strategy.

## Acceptance matrix

- [ ] `cargo check --workspace --target aarch64-apple-ios` succeeds.
- [ ] Voxel iOS loads the native integration on its exact embedded Horizon/Mod API revision.
- [ ] Horizon iOS loads the native integration on its exact engine revision.
- [ ] iOS microphone permission, capture, playback and audio-session routing work on a physical iPhone.
- [ ] Touch PTT, mute, deafen, per-player volume and HUD panel work on a physical iPhone.
- [ ] App interruption, background/foreground, route changes and permission revocation are handled.
- [ ] Both directions work against an unmodified Paper server running the target Plasmo Voice 2.2.x plugin.

A successful iOS target compile does not prove native-mod compatibility or device audio functionality. Mark runtime items complete only after physical-device tests.
