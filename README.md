# TAD Voice — iOS

Native Rust voice client for iOS, implementing the **Plasmo Voice 2.2.x** protocol and designed to interoperate with unmodified Paper servers running the original Plasmo Voice plugin.

**Project team:** TAD (The Axioma Dev)  
**Developers:** Beb3ix and Devyko

This repository targets **iOS only**. The supported integration targets are Voxel for iOS and Horizon for iOS; desktop/Windows/macOS/Linux clients are explicitly out of scope. The protocol/runtime crates remain portable Rust so they can be tested on development machines. iOS-specific audio I/O, permissions, lifecycle and touch UI are still being integrated and require validation on physical devices.

## Current status

- [x] UDP packet framing and protocol primitives
- [x] AES-128/192/256-CBC packet encryption/decryption primitives
- [x] RSA-2048 PlayerInfo key exchange and ConfigPacket AES-key negotiation
- [x] Opus frame encoding/decoding and bounded, time-aware jitter buffering
- [x] Portable mono spatializer with distance attenuation and equal-power stereo panning
- [x] Protocol and audio unit tests
- [x] Control-channel lifecycle, RSA handshake and UDP session state machine
- [x] Connected non-blocking UDP socket with Plasmo ping probe/reply and 7 s / 30 s keep-alive thresholds
- [x] Per-source Opus/PCM receive routing, bounded pending-source queue, source-info requests and source-end handling
- [x] Portable PCM-to-Opus capture pipeline with encrypted UDP PlayerAudio transmission and TCP PlayerAudioEnd payload
- [x] Unified portable runtime facade joining control events to per-source audio playout
- [x] Per-source/per-player mute and global deafen state with immediate queue flushing
- [x] Portable microphone transmit gate for voice-disable, mute and push-to-talk state
- [x] Earshot-style microphone high-pass/adaptive noise suppression and input level meter
- [x] Frame-based voice activation with configurable dBFS threshold and phrase-end hold
- [x] Push-to-talk hold/toggle controller; safe default mode is push-to-talk
- [ ] iOS host adapters for Voxel and Horizon iOS
- [x] iOS-only CoreAudio adapter with lock-free SPSC queues and F32/I16/U16/I32 conversion (device validation pending)
- [ ] Complete native Voice UI in Horizon iOS and Voxel iOS (in-game HUD button + touch panel)
- [ ] End-to-end interoperability test against an unmodified Paper + Plasmo Voice server
- [x] Horizon-native diagnostic HMOD HUD prototype and CI artifact packaging
- [ ] Complete Plasmo control-channel handler and UDP/audio integration in HMOD
- [ ] Verify the HMOD against Voxel 0.17.1's exact embedded SDK on a physical iOS device

**Important:** this is an in-progress native client port, not yet a complete working voice-chat client. Passing crate tests does not establish end-to-end server compatibility.

## Workspace

- `crates/horizon-voice-protocol` — Plasmo Voice UDP packet structures, serialization and crypto primitives.
- `crates/horizon-voice-audio` — Opus framing, encoder/decoder wrappers and jitter buffer.
- `crates/horizon-voice-session` — transport-independent control-channel state machine, UDP lifecycle actions and encrypted datagram helpers.
- `crates/horizon-voice-udp` — non-blocking connected UDP socket, ping handshake/keep-alive, encrypted PlayerAudio send path and authenticated/decrypted receive path.
- `crates/horizon-voice-runtime` — unified session facade, per-source Opus/PCM receive router, source metadata lifecycle, per-player mute/global deafen, bounded pre-metadata buffering and PCM-to-Opus transmit pipeline.
- `crates/plasmo-voice-sdk` — launcher-independent public facade, shared settings model, Voice UI state/actions and audio-device descriptors.
- `crates/horizon-voice-ios` — iOS-only CoreAudio adapter, lock-free SPSC PCM transport, sample conversion and per-source streaming playback resamplers.
- `docs/host-integration.md` — low-level host adapter contract for control packets, UDP polling, source metadata, playout and microphone PCM.
- `docs/ios-audio-adapter.md` — iOS CoreAudio capture/playback adapter, startup order and current limitations.
- `docs/launcher-integration.md` — iOS-only integration architecture for Voxel and Horizon iOS.
- `docs/voxel-handoff.md` — engineering handoff and acceptance checklist for Voxel iOS.
- `docs/ownership-and-provenance.md` and `COPYRIGHT.md` — TAD attribution, source integrity and downstream reuse terms.
- `docs/horizon-adapter.md` — migration plan from the reference Horizon snapshot to the portable runtime and mixer.
- `integration/horizon/crates/horizon-client` — reference-only direct engine overlay with legacy Plasmo TCP/UDP, CPAL capture/playback and touch HUD; its migration to the portable runtime is incomplete and root CI does not compile it.
- `docs/` — protocol, platform and integration notes.

## Requirements

- Rust stable (MSRV 1.85)
- Cargo

## Build and test

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

## Target compatibility

The target is the original Plasmo Voice 2.2.x server protocol on Paper. No server-side Horizon plugin or protocol modification is intended. The core is launcher-independent, but the product target is iOS only: Voxel iOS and Horizon iOS use the same plasmo-voice-sdk crate with iOS audio, permission, lifecycle, touch input, Minecraft connection and UI adapters.

The portable runtime now joins control negotiation, UDP socket-open/Ping readiness, keep-alive and per-source receive playout. plasmo-voice-sdk exposes a shared VoiceSettings model and toolkit-neutral VoiceUiState/VoiceUiAction contract so the desktop settings UI and mobile in-game Voice panels can be implemented independently without forking protocol code. The host still executes control-channel and UDP actions, polls the socket, feeds real microphone PCM into the capture pipeline, schedules 20 ms playout, resolves world positions, spatializes/mixes PCM, handles reconnect policy and owns microphone permission, audio session, device capture and the in-game Voice panel. The Horizon integration snapshot under `integration/horizon/` is reference-only and is not compiled by this workspace.

## Developers

This project is developed by **TAD (The Axioma Dev)**:

- **Beb3ix** — developer
- **Devyko** — developer

## Copyright, provenance and third-party notices

TAD Voice project attribution and downstream handoff requirements are described in [COPYRIGHT.md](COPYRIGHT.md). The source manifest/signature procedure is documented in [docs/ownership-and-provenance.md](docs/ownership-and-provenance.md). The project code is licensed under MIT; see [LICENSE](LICENSE). Earshot and opus-rs notices are preserved in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [licenses/](licenses/).
