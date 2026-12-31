# Horizon adapter migration

The files under `integration/horizon/` are reference snapshots from the Horizon native-port branch. They are not workspace members and are not compiled by this repository's Rust CI.

## Existing Horizon-side pieces in the snapshot

- The client audio module already exposes a voice mixer with source position/gain/distance controls, PCM queueing, source removal and listener updates.
- The audio module contains a CPAL microphone capture path.
- The iOS module contains AVAudioSession setup and permission-related scaffolding.
- The remote connection module still contains its earlier, separate Plasmo Voice control/UDP worker and state. That implementation should be migrated to the portable `VoiceRuntime`, not run alongside it.

The existence of these files is not proof that microphone capture, output routing or the complete voice handshake works on a physical iPhone.

## Replace the duplicate remote voice state

The Horizon remote connection should own one `VoiceRuntime` and one `UdpVoiceTransport`:

1. Register the Minecraft custom-payload channel and call `VoiceRuntime::begin()`.
2. Forward incoming Plasmo Voice TCP payloads to `VoiceRuntime::handle_control_payload`.
3. Execute `SendControlPayload` and `OpenUdp` actions on the existing network connection.
4. After creating the UDP socket, call `mark_udp_socket_open()`.
5. Poll `tick` and `try_recv`; forward each returned event to `VoiceRuntime::handle_udp_event`.
6. Send any payloads from `take_source_info_request_payloads` through the existing Minecraft connection.
7. On disconnect, call `VoiceRuntime::disconnect()`; on UDP-only loss, drop the socket and call `mark_udp_disconnected()`.

Do not keep the old RSA handshake, endpoint secret, AES session key, UDP ping worker or duplicate source jitter buffers in `remote.rs` after this migration. There must be one source of truth for session state.

## Bridge decoded PCM to the Horizon mixer

The portable router returns `VoicePlayout::Frame` with interleaved 48 kHz f32 PCM. Map each source ID to the existing Horizon mixer:

- Update source position, gain and maximum audible distance with the mixer source configuration API.
- Feed `frame.pcm` and `frame.channels` into the mixer PCM queue.
- Remove the mixer source when `VoicePlayout::Ended` is returned.
- Update the mixer's listener position/orientation from the local player each frame.

The portable router does not know entity positions. Resolve player/entity/static source positions from `VoiceSourceInfo` and the Horizon world model before configuring the mixer.

## Bridge microphone capture

The Horizon audio backend should capture PCM and hand bounded chunks to `VoiceCapturePipeline::process_and_send_gated`. Do not perform RSA, AES, Opus encoding, DNS or UDP socket operations directly inside the real-time CPAL callback. Use a bounded channel/worker between the callback and the network sender.

Use `VoiceTransmitGate` for voice-disable, microphone mute and push-to-talk. On gate close, send `PlayerAudioEnd` if a stream was active and update the server with `player_state_payload`. On app interruption, permission loss or Minecraft disconnect, stop the capture stream and clear the sender state.

## Acceptance checklist

- [ ] Horizon workspace depends on the portable crates and builds for its supported iOS target.
- [ ] No duplicate legacy voice handshake or UDP worker remains active.
- [ ] First Ping completes session readiness; audio is not sent before Ready.
- [ ] Two real Paper clients can hear each other in both directions.
- [ ] Player mute, global deafen, push-to-talk and source cleanup work in-game.
- [ ] Microphone permission, app backgrounding/interruption and audio route changes work on a physical iPhone.
- [ ] Output spatialization follows the local listener and remote source positions.
- [ ] The resulting Horizon build is packaged and tested as an iOS artifact.

A green portable-crate CI run is necessary but not sufficient for this checklist.
