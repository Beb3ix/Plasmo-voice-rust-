# Plasmo Voice Rust

Native Rust client implementation of the **Plasmo Voice 2.2.x** protocol, intended to interoperate with unmodified Paper servers running the original Plasmo Voice plugin.

This repository provides a launcher-independent Rust client SDK for the original Plasmo Voice protocol. Horizon (desktop and iOS), Voxel (iOS), and other compatible launchers should integrate the same core through thin host adapters. No launcher-specific UI or OS audio framework belongs in the portable core.

## Current status

- [x] UDP packet framing and protocol primitives
- [x] AES-128/192/256-CBC packet encryption/decryption primitives
- [x] RSA-2048 PlayerInfo key exchange and ConfigPacket AES-key negotiation
- [x] Opus frame encoding/decoding and bounded jitter buffering
- [x] Protocol and audio unit tests
- [x] Control-channel lifecycle, RSA handshake and UDP session state machine
- [x] Connected non-blocking UDP socket with Plasmo ping probe/reply and 7 s / 30 s keep-alive thresholds
- [x] Per-source Opus/PCM receive routing, bounded pending-source queue, source-info requests and source-end handling
- [x] Negotiated sample-rate/frame-size handling for receive decoders and microphone encoding
- [x] Portable PCM-to-Opus capture pipeline with encrypted UDP PlayerAudio transmission and TCP PlayerAudioEnd payload
- [x] Unified portable runtime facade joining control events to per-source audio playout
- [x] Per-source/per-player mute and global deafen state with immediate queue flushing
- [x] Portable microphone transmit gate for voice-disable, mute and push-to-talk state
- [ ] Host adapters for Horizon desktop, Horizon iOS, Voxel iOS and other launchers
- [ ] Physical microphone capture and speaker playback on iOS
- [ ] Complete native Voice UI in Horizon iOS and Voxel iOS (in-game HUD button + touch panel)
- [ ] Desktop Voice settings and in-game controls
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
- `docs/host-integration.md` — low-level host adapter contract for control packets, UDP polling, source metadata, playout and microphone PCM.
- `docs/launcher-integration.md` — cross-launcher architecture and UI requirements for desktop and iOS hosts.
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

The target is the original Plasmo Voice 2.2.x server protocol on Paper. No server-side Horizon plugin or protocol modification is intended. The core is launcher-independent: Horizon desktop, Horizon iOS, Voxel iOS and other compatible hosts use the same plasmo-voice-sdk crate. Each host supplies only its platform audio, input, Minecraft connection and UI adapter.

The portable runtime now joins control negotiation, UDP socket-open/Ping readiness, keep-alive and per-source receive playout. It applies the server's negotiated CaptureInfo sample rate and the upstream 20 ms frame-size calculation to the per-source decoders; decoded frames include their sample rate for host-side resampling. plasmo-voice-sdk exposes a shared VoiceSettings model and toolkit-neutral VoiceUiState/VoiceUiAction contract so the desktop settings UI and mobile in-game Voice panels can be implemented independently without forking protocol code. The host still executes control-channel and UDP actions, polls the socket, feeds real microphone PCM into the capture pipeline, schedules 20 ms playout, resolves world positions, spatializes/mixes PCM, handles reconnect policy and owns microphone permission, audio session, device capture and the in-game Voice panel. The Horizon integration snapshot under `integration/horizon/` is reference-only and is not compiled by this workspace.

## License

MIT. See [LICENSE](LICENSE).
