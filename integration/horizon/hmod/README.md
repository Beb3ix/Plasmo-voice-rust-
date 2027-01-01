# Plasmo Voice HMOD — receive-side integration

This is the Horizon-native client adapter for the portable Plasmo Voice 2.2.x Rust crates. It is intentionally a receive-side implementation: it joins the Plasmo control session, establishes the encrypted UDP receive path, decodes incoming source audio and plays PCM through Horizon's game mixer.

## SDK and build pin

The prototype workflow builds against the public Horizon SDK revision `b7fad5b4222906033b3a3621924169e9256b1eee`. This is a reproducible SDK pin for the CI prototype, not proof that the same SDK revision is embedded in Voxel 0.17.1 or any other launcher build.

Do not hand-write the `[native]` Horizon and Mixins commit pins for a target launcher. Generate the native mod against the exact engine build installed by that launcher:

```sh
cargo install --locked --git https://github.com/Cha0sCollective/Horizon cargo-horizon-mod
cargo horizon-mod new plasmo_voice --template native --horizon <exact-horizon-commit>
```

Keep the generated `game`, `horizon` and `mixins` values. The workflow enables the documented `[native] udp_socket = true` permission and links the portable crates from this repository.

## Implemented receive path

- The `client_packet` hook reads the raw `plasmo:voice/v2` custom payload bytes before the game handles the play packet.
- The portable `VoiceSession` handles the Plasmo control handshake. Replies are sent as standard `minecraft:custom_payload` play packets through Horizon's `send_packet` API.
- A mod-scoped UDP socket opens only after the control session announces a voice endpoint.
- The adapter sends Plasmo UDP Ping probes, validates incoming datagrams against the session secret and packet direction, responds to server Ping/keepalive packets, and reconnects after the 30-second hard keep-alive timeout (showing degraded status after 7 seconds).
- Incoming encrypted audio datagrams are decrypted and routed through `VoiceAudioRouter`, including per-source sequence/jitter handling, missing-source metadata requests, and Opus/PCM decoding.
- Decoded mono/stereo PCM at the server-negotiated sample rate is pushed into a Horizon `AudioStreamSource` in the game's Voice sound category.
- Disconnects, UDP socket loss and source end/update events release or reset the associated receive state.

## Explicit limitations

- **Receive-only:** microphone transmit/uplink is not implemented. The pinned SDK exposes microphone types, but its `open_microphone_capture` backend returns `CaptureRefusal::Unavailable`.
- **No positional mix yet:** streams currently use flat placement. Source position, direction, distance attenuation, and per-player volume controls are not yet mapped into Horizon's spatial audio API.
- **No Voxel guarantee:** the SDK pin used in CI must be compared with the exact engine and Mod API revision embedded in Voxel. The iOS touch path and UI layout still need validation on-device.
- **UDP endpoint fallback is incomplete:** if the server advertises an unspecified address such as `0.0.0.0`, this adapter cannot yet derive the Minecraft server hostname through the current mod API. The portable `UdpVoiceTransport` handles this when a host adapter supplies the fallback; HMOD currently requires a concrete address from Plasmo Voice.
- **No end-to-end server certification yet:** a successful HMOD compile is not a successful live Paper + Plasmo Voice interoperability test. The complete TCP handshake, UDP path, codec compatibility and playback need testing against a real server.
- **No IPA is produced by this workflow:** CI builds a Linux x86_64 HMOD package against the pinned public SDK. It does not build Horizon iOS, Voxel, or an iOS IPA.

## Build and validate

The repository workflow runs:

```sh
cargo horizon-mod check
cargo horizon-mod build
```

The output is `target/horizon-mod/plasmo_voice.hmod`. Install it only in a disposable game instance built from the same pinned Horizon revision. Native mods run with the user's permissions; review the source and dependencies before approving an install.

## Next implementation stages

1. Validate the receive path against a live Paper server running the matching Plasmo Voice 2.2.x server plugin.
2. Add source spatialization and per-line/player volume state.
3. Add a real microphone capture backend for each supported host, then implement the transmit encoder and UDP uplink.
4. Build and validate the HMOD on the exact Horizon iOS and Voxel engine revisions, including touchscreen UI and audio-session behavior.
