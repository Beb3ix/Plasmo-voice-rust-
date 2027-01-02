# Host integration contract

This workspace contains the portable protocol, session, UDP and audio-runtime pieces. An iOS game client (Voxel or Horizon iOS) supplies the host services around them.

## 1. Start the voice session

After the Minecraft connection has registered the `plasmo:voice/v2` custom-payload channel:

1. Create `VoiceRuntime` and call `begin()`.
2. Forward each serverbound custom-payload body to `handle_control_payload(payload, minecraft_version, mod_version, now_ms)`.
3. Execute the returned actions in order:
   - `SendControlPayload(bytes)`: send those bytes through the existing Minecraft connection.
   - `OpenUdp { .. }`: create `UdpVoiceTransport::connect_with_fallback(runtime.session(), Some(minecraft_server_host))`. The fallback is used only if the server announced an unspecified address such as `0.0.0.0`.
   - After socket creation succeeds, call `runtime.mark_udp_socket_open()`. The session is not Ready yet.
   - `Configured`: the AES configuration is ready. The session becomes `Ready` only after the socket is open, a valid server Ping has arrived, and ConfigPacket has been accepted.
   - `ControlEvent`: source metadata is already applied by `VoiceRuntime`; the host may additionally update player, activation and source-line UI models.

Create and resolve the socket on a network worker, not on the render/game thread.

## 2. Poll UDP and route received audio

- Call `UdpVoiceTransport::tick(runtime.session(), now_ms)` periodically (about once per second) while the transport is connecting. It sends the initial Plasmo Voice Ping probe.
- Poll `try_recv(runtime.session(), now_ms)` frequently from the network worker. Pass each event to `runtime.handle_udp_event(event, now_ms)`: it marks the session ready on the first `UdpEvent::Connected`, ignores `UdpEvent::KeepAlive`, and routes authenticated/decrypted `UdpEvent::Packet(datagram)` values.
- After each receive, call `runtime.take_source_info_request_payloads(now_ms)` and send any returned payloads over the Minecraft custom-payload channel. The router rate-limits source-state refresh requests.
- If `UdpHealth::TimedOut` is returned, drop the transport, call `runtime.mark_udp_disconnected()` to flush stale audio and apply the host's reconnect policy. The portable crate does not reconnect by itself.

## 3. Schedule playout

Every 20 ms, collect the active source IDs and call `runtime.next_playout(&source_id)` for each:

- `Frame(frame)`: pass negotiated-rate f32 PCM to the host mixer. `channels`, `distance` and `source_state` accompany the PCM. For mono sources, the SDK exports `SpatialAudioMixer`, `SpatialAudioConfig` and `SpatialPosition`; the host supplies source/listener world positions and the listener's horizontal right vector to apply distance attenuation and equal-power stereo panning. Player-volume policy and world/entity position resolution remain host responsibilities.
- `Ended { source_id }`: stop that source's output channel.
- `None`: the jitter buffer is waiting for its prebuffer or for a later sequence to prove packet loss.

The router maintains independent decoders and jitter buffers. `runtime.set_player_muted(player_id, true/false)` mutes one player's sources; `runtime.set_deafened(true/false)` flushes and suppresses all remote sources. The host still owns the UI, output device and spatial mixer.

## 4. Transmit microphone audio

The platform audio backend must obtain permission and capture PCM. Feed f32 PCM chunks to `VoiceCapturePipeline::process_and_send_gated` from a bounded worker, not directly from a real-time audio callback. Keep a `VoiceTransmitGate` updated from voice-disable, microphone mute and push-to-talk input; when it is closed, PCM is not encoded and the sequence counter does not advance. Provide the selected activation UUID, activation distance and current timestamp.

When the transmit gate transitions from open to closed or capture stops:

1. Send `capture.end_payload(activation_id, distance)` over the Minecraft control channel if it returns a payload.
2. Send `runtime.session().player_state_payload(voice_disabled, microphone_muted)` as appropriate.
3. Stop the device capture stream immediately on mute, disconnect, interruption or permission revocation.

`VoiceTransmitGate` implements voice-disable, mute and push-to-talk gating. `VoiceCapturePipeline` performs resampling, 20 ms framing, Opus encoding, sequence assignment and encrypted UDP transmission. It does not open the microphone device.

## iOS host work still required

- Voxel and Horizon iOS packet-event and socket adapters for their exact embedded SDK revisions.
- iOS microphone permission flow and physical-device capture backend.
- iOS audio-session coordination, output route handling, spatial mixer and world/entity position resolution.
- Touch PTT, mute/deafen UI, per-player volume and route-change handling.
- Automatic reconnect/resynchronization and real Paper-server interoperability test.

Do not treat passing Rust tests as proof of end-to-end Plasmo Voice compatibility. The acceptance test remains a real Paper server running the target Plasmo Voice 2.2.x plugin, with a reference client speaking and listening in both directions.

## iOS playback resampler ownership

When using the iOS bridge, create one VoicePlaybackResampler for each active
remote source after its SourceInfo is available. The resampler is stateful: retain
it until SourceAudioEnd, source removal, negotiated sample-rate change, or iOS
output-route change. Do not share a resampler across sources. On route changes,
recreate the converter using the new VoiceAudio::output_format() and clear the
playback ring so samples encoded for the old route do not leak into the new one.


## Capture activation lifecycle and VAD

The capture pipeline starts Plasmo sequence numbering at 1. When PTT is released
or `VoiceCapturePipeline::voice_end_pending()` reports that voice activation has
ended a phrase, the host must call `finish_activation(activation_id, distance)`
and queue the returned PlayerAudioEnd body on the normal Minecraft TCP control
channel. This method resets the sequence counter to 1 for the next activation.
Generate a fresh activation ID for each activation. Do not reuse a previous ID.

When PTT is enabled, apply settings with `VoiceSettings::configure_transmit_gate`
and keep the gate closed until the PTT controller reports a valid press. When PTT
is disabled, `apply_capture_preferences` enables the configured VAD threshold
and hold duration. Voice activation never replaces the transmit gate: mute,
global voice disable and app/world lifecycle must still close it immediately.
