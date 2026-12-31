# Plasmo Voice Rust

Native Rust client implementation of the **Plasmo Voice 2.2.x** protocol, intended to interoperate with unmodified Paper servers running the original Plasmo Voice plugin.

This repository extracts the protocol and audio crates from the Horizon iOS integration so the voice implementation can be developed independently.

## Current status

- [x] UDP packet framing and protocol primitives
- [x] AES-128/192/256-CBC packet encryption/decryption primitives
- [x] RSA-2048 PlayerInfo key exchange and ConfigPacket AES-key negotiation
- [x] Opus frame encoding/decoding and bounded jitter buffering
- [x] Protocol and audio unit tests
- [x] Control-channel lifecycle, RSA handshake and UDP session state machine
- [x] Connected non-blocking UDP socket with Plasmo ping probe/reply and 7 s / 30 s keep-alive thresholds
- [x] Per-source Opus/PCM receive routing, bounded pending-source queue, source-info requests and source-end handling
- [x] Portable PCM-to-Opus capture pipeline with encrypted UDP PlayerAudio transmission and TCP PlayerAudioEnd payload
- [x] Unified portable runtime facade joining control events to per-source audio playout
- [x] Per-source/per-player mute and global deafen state with immediate queue flushing
- [x] Portable microphone transmit gate for voice-disable, mute and push-to-talk state
- [ ] Horizon game-loop, spatial mixer and platform audio-device integration
- [ ] Physical microphone capture and speaker playback on iOS
- [ ] Voice activity detection and user-facing settings UI
- [ ] End-to-end interoperability test against an unmodified Paper + Plasmo Voice server
- [ ] Horizon `.hmod` packaging

**Important:** this is an in-progress native client port, not yet a complete working voice-chat client. Passing crate tests does not establish end-to-end server compatibility.

## Workspace

- `crates/horizon-voice-protocol` — Plasmo Voice UDP packet structures, serialization and crypto primitives.
- `crates/horizon-voice-audio` — Opus framing, encoder/decoder wrappers and jitter buffer.
- `crates/horizon-voice-session` — transport-independent control-channel state machine, UDP lifecycle actions and encrypted datagram helpers.
- `crates/horizon-voice-udp` — non-blocking connected UDP socket, ping handshake/keep-alive, encrypted PlayerAudio send path and authenticated/decrypted receive path.
- `crates/horizon-voice-runtime` — unified session facade, per-source Opus/PCM receive router, source metadata lifecycle, per-player mute/global deafen, bounded pre-metadata buffering and PCM-to-Opus transmit pipeline.
- `docs/host-integration.md` — host adapter contract for control packets, UDP polling, source metadata, playout and microphone PCM.
- `docs/horizon-adapter.md` — migration plan from the reference Horizon snapshot to the portable runtime and mixer.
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

The target is the original Plasmo Voice 2.2.x server protocol on Paper. No server-side Horizon plugin or protocol modification is intended.

The portable runtime now joins control negotiation, UDP socket-open/Ping readiness, keep-alive and per-source receive playout. The host still executes control-channel and UDP actions, polls the socket, feeds real microphone PCM into the capture pipeline, schedules 20 ms playout, resolves world positions, spatializes/mixes PCM, handles reconnect policy and owns microphone permission, audio session, device capture and the in-game Voice panel. The Horizon integration snapshot under `integration/horizon/` is reference-only and is not compiled by this workspace.

## License

MIT. See [LICENSE](LICENSE).
