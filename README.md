# Plasmo Voice Rust

Native Rust client implementation of the **Plasmo Voice 2.2.x** protocol, intended to interoperate with unmodified Paper servers running the original Plasmo Voice plugin.

This repository extracts the protocol and audio crates from the Horizon iOS integration so the voice implementation can be developed independently.

## Current status

- [x] UDP packet framing and protocol primitives
- [x] AES-128/192/256-CBC packet encryption/decryption primitives
- [x] RSA-2048 PlayerInfo key exchange and ConfigPacket AES-key negotiation
- [x] Opus frame encoding/decoding and bounded jitter buffering
- [x] Protocol and audio unit tests
- [x] Initial control-channel lifecycle and UDP session state machine
- [ ] Full player/source metadata model and production UDP transport
- [ ] Production UDP transport/session management
- [ ] Microphone capture and speaker playback on iOS
- [ ] Push-to-talk, mute/deafen and user-facing settings
- [ ] End-to-end interoperability test against an unmodified Paper + Plasmo Voice server
- [ ] Horizon `.hmod` packaging

**Important:** this is an in-progress native client port, not yet a complete working voice-chat client. Passing crate tests does not establish end-to-end server compatibility.

## Workspace

- `crates/horizon-voice-protocol` — Plasmo Voice UDP packet structures, serialization and crypto primitives.
- `crates/horizon-voice-audio` — Opus framing, encoder/decoder wrappers and jitter buffer.
- `crates/horizon-voice-session` — transport-independent control-channel state machine, UDP lifecycle actions and encrypted datagram helpers.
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

The iOS/Horizon host integration (microphone permission, audio session, UDP socket lifecycle and in-game Voice panel) is tracked separately from these portable crates and will be brought into this repository as it is decoupled from Horizon's client workspace.

## License

MIT. See [LICENSE](LICENSE).
