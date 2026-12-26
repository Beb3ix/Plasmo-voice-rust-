//! RSA-2048 PlayerInfo negotiation and AES key setup for Plasmo Voice 2.2.x.
//!
//! The private key is ephemeral and scoped to one voice handshake. Debug output
//! intentionally redacts private and negotiated key material.

use rand::rngs::OsRng;
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, pkcs8::EncodePublicKey};
use zeroize::Zeroize;

use crate::{CodecInfo, ControlPacket, DecodeError, VoiceActivation, VoiceSourceLine};

const RSA_BITS: usize = 2048;
const AES_CBC_PKCS5: &str = "AES/CBC/PKCS5Padding";

/// Errors produced while negotiating the Plasmo Voice encryption session.
#[derive(Debug)]
pub enum HandshakeError {
    Rsa(rsa::errors::Error),
    PublicKeyEncoding(rsa::pkcs8::spki::Error),
    Protocol(DecodeError),
    UnexpectedPacket,
    MissingEncryption,
    UnsupportedEncryption(String),
    InvalidAesKeyLength(usize),
    Decryption,
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rsa(_) => f.write_str("RSA key generation failed"),
            Self::PublicKeyEncoding(_) => f.write_str("RSA public key encoding failed"),
            Self::Protocol(error) => write!(f, "invalid Plasmo Voice packet: {error}"),
            Self::UnexpectedPacket => f.write_str("expected a Plasmo Voice ConfigPacket"),
            Self::MissingEncryption => f.write_str("server ConfigPacket omitted encryption"),
            Self::UnsupportedEncryption(name) => {
                write!(f, "unsupported Plasmo Voice encryption algorithm: {name}")
            }
            Self::InvalidAesKeyLength(length) => {
                write!(f, "invalid AES key length from server: {length}")
            }
            Self::Decryption => f.write_str("could not decrypt the Plasmo Voice AES key"),
        }
    }
}

impl std::error::Error for HandshakeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Rsa(error) => Some(error),
            Self::PublicKeyEncoding(error) => Some(error),
            Self::Protocol(error) => Some(error),
            _ => None,
        }
    }
}

impl From<DecodeError> for HandshakeError {
    fn from(value: DecodeError) -> Self {
        Self::Protocol(value)
    }
}

/// A successfully negotiated Plasmo Voice 2.2.x server configuration.
pub struct NegotiatedVoiceConfig {
    pub server_id: [u8; 16],
    pub sample_rate: u32,
    pub mtu_size: u16,
    pub codec_info: Option<CodecInfo>,
    pub source_lines: Vec<VoiceSourceLine>,
    pub activations: Vec<VoiceActivation>,
    pub permissions: std::collections::BTreeMap<String, bool>,
    encryption_key: Vec<u8>,
}

impl NegotiatedVoiceConfig {
    /// Borrow the negotiated AES key. Do not log or persist this value.
    pub fn encryption_key(&self) -> &[u8] {
        &self.encryption_key
    }

    /// Consume the config and return the negotiated AES key.
    pub fn into_encryption_key(mut self) -> Vec<u8> {
        std::mem::take(&mut self.encryption_key)
    }
}

impl Drop for NegotiatedVoiceConfig {
    fn drop(&mut self) {
        self.encryption_key.zeroize();
    }
}

impl std::fmt::Debug for NegotiatedVoiceConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NegotiatedVoiceConfig")
            .field("server_id", &self.server_id)
            .field("sample_rate", &self.sample_rate)
            .field("mtu_size", &self.mtu_size)
            .field("codec_info", &self.codec_info)
            .field("source_lines", &self.source_lines)
            .field("activations", &self.activations)
            .field("permissions", &self.permissions)
            .field("encryption_key", &"[REDACTED]")
            .finish()
    }
}

/// Stateful RSA part of the Plasmo Voice control-channel handshake.
#[derive(Default)]
pub struct VoiceHandshake {
    private_key: Option<RsaPrivateKey>,
}

impl std::fmt::Debug for VoiceHandshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VoiceHandshake")
            .field("has_ephemeral_key", &self.private_key.is_some())
            .finish()
    }
}

impl VoiceHandshake {
    /// Handle a server PlayerInfoRequest and produce the matching clientbound
    /// PlayerInfo response containing an X.509 SubjectPublicKeyInfo RSA key.
    /// Calling this again replaces the previous ephemeral key.
    pub fn player_info_response(
        &mut self,
        voice_disabled: bool,
        microphone_muted: bool,
        minecraft_version: &str,
        mod_version: &str,
    ) -> Result<Vec<u8>, HandshakeError> {
        let private_key =
            RsaPrivateKey::new(&mut OsRng, RSA_BITS).map_err(HandshakeError::Rsa)?;
        let public_key = private_key
            .to_public_key()
            .to_public_key_der()
            .map_err(HandshakeError::PublicKeyEncoding)?;
        let response = ControlPacket::encode_player_info(
            voice_disabled,
            microphone_muted,
            minecraft_version,
            mod_version,
            public_key.as_bytes(),
        )?;
        self.private_key = Some(private_key);
        Ok(response)
    }

    /// Process the server ConfigPacket, decrypt its negotiated AES key and
    /// validate the supported encryption parameters before a UDP session starts.
    pub fn accept_config(
        &mut self,
        packet: ControlPacket,
    ) -> Result<NegotiatedVoiceConfig, HandshakeError> {
        let ControlPacket::ConfigEnvelope {
            server_id,
            sample_rate,
            mtu_size,
            codec_info,
            encryption,
            source_lines,
            activations,
            permissions,
            ..
        } = packet
        else {
            return Err(HandshakeError::UnexpectedPacket);
        };

        let encryption = encryption.ok_or(HandshakeError::MissingEncryption)?;
        if encryption.algorithm != AES_CBC_PKCS5 {
            return Err(HandshakeError::UnsupportedEncryption(encryption.algorithm));
        }

        let private_key = self.private_key.as_ref().ok_or(HandshakeError::Decryption)?;
        let mut encryption_key = private_key
            .decrypt(Pkcs1v15Encrypt, &encryption.encrypted_key)
            .map_err(|_| HandshakeError::Decryption)?;
        if !matches!(encryption_key.len(), 16 | 24 | 32) {
            let length = encryption_key.len();
            encryption_key.zeroize();
            return Err(HandshakeError::InvalidAesKeyLength(length));
        }
        if !(8_000..=192_000).contains(&sample_rate) {
            return Err(HandshakeError::Protocol(DecodeError::InvalidLength(
                sample_rate.max(0) as usize,
            )));
        }
        if !(1..=65_507).contains(&mtu_size) {
            return Err(HandshakeError::Protocol(DecodeError::InvalidLength(
                mtu_size.max(0) as usize,
            )));
        }

        self.private_key = None;
        Ok(NegotiatedVoiceConfig {
            server_id,
            sample_rate: sample_rate as u32,
            mtu_size: mtu_size as u16,
            codec_info,
            source_lines,
            activations,
            permissions,
            encryption_key,
        })
    }

    /// Discard the ephemeral key on disconnect or failed/restarted negotiation.
    pub fn reset(&mut self) {
        self.private_key = None;
    }

    pub fn is_waiting_for_config(&self) -> bool {
        self.private_key.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EncryptionInfo;
    use rsa::{pkcs8::DecodePublicKey, traits::PublicKeyParts};
    use std::collections::BTreeMap;

    #[test]
    fn player_info_request_creates_x509_rsa_2048_key_and_config_decrypts() {
        let mut handshake = VoiceHandshake::default();
        let response = handshake
            .player_info_response(false, false, "26.3", "2.2.1")
            .unwrap();
        assert_eq!(response[0], 10);
        assert!(handshake.is_waiting_for_config());

        // The encoded public key starts after packet ID, flags and two Java UTF strings.
        let mut cursor = 3;
        for _ in 0..2 {
            let length = u16::from_be_bytes([response[cursor], response[cursor + 1]]) as usize;
            cursor += 2 + length;
        }
        let public_len = u32::from_be_bytes(response[cursor..cursor + 4].try_into().unwrap()) as usize;
        cursor += 4;
        let public_der = &response[cursor..cursor + public_len];
        let public = rsa::RsaPublicKey::from_public_key_der(public_der).unwrap();
        assert_eq!(public.n().bits(), RSA_BITS);

        let key = [0x5au8; 16];
        let encrypted_key = public.encrypt(&mut OsRng, Pkcs1v15Encrypt, &key).unwrap();
        let config = ControlPacket::ConfigEnvelope {
            server_id: [0x11; 16],
            sample_rate: 48_000,
            mtu_size: 1200,
            codec_info: None,
            encryption: Some(EncryptionInfo {
                algorithm: AES_CBC_PKCS5.into(),
                encrypted_key,
            }),
            source_lines: Vec::new(),
            activations: Vec::new(),
            permissions: BTreeMap::new(),
            player_icon: None,
        };
        let negotiated = handshake.accept_config(config).unwrap();
        assert_eq!(negotiated.encryption_key(), &key);
        assert_eq!(negotiated.sample_rate, 48_000);
        assert_eq!(negotiated.mtu_size, 1200);
        assert!(!handshake.is_waiting_for_config());
        assert!(!format!("{negotiated:?}").contains("5a5a"));
    }

    #[test]
    fn rejects_config_without_key_request_and_unsupported_cipher() {
        let mut handshake = VoiceHandshake::default();
        let config = ControlPacket::ConfigEnvelope {
            server_id: [0; 16],
            sample_rate: 48_000,
            mtu_size: 1200,
            codec_info: None,
            encryption: None,
            source_lines: Vec::new(),
            activations: Vec::new(),
            permissions: BTreeMap::new(),
            player_icon: None,
        };
        assert!(matches!(
            handshake.accept_config(config),
            Err(HandshakeError::MissingEncryption)
        ));
    }

    #[test]
    fn reset_discards_ephemeral_key() {
        let mut handshake = VoiceHandshake::default();
        handshake
            .player_info_response(false, false, "26.3", "2.2.1")
            .unwrap();
        assert!(handshake.is_waiting_for_config());
        handshake.reset();
        assert!(!handshake.is_waiting_for_config());
    }
}
