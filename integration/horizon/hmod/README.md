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

## Current implementation status

- **Receive-only:** microphone transmit/uplink is not implemented. The pinned SDK exposes microphone types, but its `open_microphone_capture` backend returns `CaptureRefusal::Unavailable`.
- **Spatial receive playback:** HMOD resolves static source coordinates and transforms camera-relative direct-source offsets using camera orientation. The stream uses Horizon's `StreamPlacement::At` and updates placement as sources move. Entity/player metadata remains non-positional because the published native `ClientHost` SDK currently does not expose the required client-side entity-position/UUID lookup methods. Directional cones and per-player gain are not yet mapped.
- **HUD/UI:** the current HUD has a Voice button and a minimal panel with receive/deafen controls. It is not yet wired to the SDK's portable `VoiceUiState`/`VoiceUiAction` contract; player list, per-player mute/volume and a touchscreen-specific interaction pass remain.
- **UDP endpoint fallback:** if Plasmo advertises an unspecified address such as `0.0.0.0`, HMOD now reads the current Minecraft server address from Horizon's `ClientSession::client_server` and substitutes its host for UDP probes. Concrete Plasmo endpoints remain authoritative.
- **Mutex/error handling:** shared HMOD mutex access recovers poisoned locks; there are no direct `unwrap()`/ `expect()` calls in the HMOD file.
- **Cleanup and metadata:** source end, player disconnect, line unregister and line-player removal are handled by the portable router; HMOD stops output streams and removes completed source state. The runtime exposes cloned source metadata snapshots for host-side audio/UI use.
- **No Voxel guarantee:** the SDK pin used in CI must be compared with the exact engine and Mod API revision embedded in Voxel. The iOS touch path and UI layout still need validation on-device.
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

1. Validate the receive path end-to-end against a live Paper server running the matching Plasmo Voice 2.2.x server plugin, using an unmodified Plasmo Voice client as the second participant.
2. Wire the minimal panel to the portable `VoiceUiState`/`VoiceUiAction` contract; add player list, per-player mute/volume and a touch-first control layout.
3. Implement microphone capture through a supported SDK/host backend, then complete transmit encoding, uplink and push-to-talk gating.
4. Build and validate the HMOD on the exact Horizon iOS and Voxel engine revisions, including audio-session interruption handling, background/foreground behavior and a signed IPA pipeline.
5. Keep the exact engine, Horizon Mod API and Mixins revisions recorded for each supported launcher build; do not infer Voxel compatibility from the CI SDK pin.


## Runtime diagnostics

The HMOD writes one-time lifecycle markers through Horizon's shared `log` facade into the game's normal log:

- `PVHMOD_DIAG LOAD` — the native mod's `register` hook ran.
- `PVHMOD_DIAG HUD_HOOK` — the HUD render hook ran; includes `playing` and `gui_hidden`.
- `PVHMOD_DIAG CLIENT_TICK_HOOK` — the client tick hook ran and whether a server connection was present.
- `PVHMOD_DIAG CLIENT_PACKET_HOOK` — the client packet hook ran.
- `PVHMOD_DIAG PLASMO_CHANNEL_SEEN` — a `plasmo:voice/v2` play payload was observed.
- `PVHMOD_DIAG SCREEN_RENDER_HOOK` — the screen render hook ran.

Search the game's `logs/latest.log` for `PVHMOD_DIAG` after launching the game, entering a world/server and waiting several seconds. These markers are emitted once per game process to avoid flooding the log. If none appear, the HMOD was not loaded or the host's log facade is not forwarding mod records; if LOAD appears but HUD_HOOK does not, investigate hook registration/dispatch. Do not include voice secrets, server addresses or player identifiers in diagnostics.
