//! Build-time provenance marker for TAD Voice binaries.
//!
//! This marker is deliberately linked into consumers of the SDK. It is an
//! attribution and traceability signal, not a cryptographic anti-tamper system.
//! Keep third-party copyright/license notices in THIRD_PARTY_NOTICES.md.

/// Stable project identity embedded in binaries that link this SDK.
pub const PROJECT: &str = "TAD Voice";
/// Project organization.
pub const ORGANIZATION: &str = "TAD (The Axioma Dev)";
/// Project developers. This is project attribution, not third-party attribution.
pub const DEVELOPERS: [&str; 2] = ["Beb3ix", "Devyko"];
/// Original upstream project adapted for the Plasmo Voice client port.
pub const UPSTREAM: &str = "Earshot v2.2.0; Plasmo Voice protocol";

/// Link-retained provenance record. The exported symbol is intentionally
/// discoverable in native binaries for ownership verification and auditing.
#[used]
#[unsafe(no_mangle)]
pub static TAD_VOICE_PROVENANCE: &[u8] =
    b"TADVOICE|project=TAD Voice|organization=TAD (The Axioma Dev)|developers=Beb3ix,Devyko|upstream=Earshot-v2.2.0|protocol=Plasmo-Voice|target=iOS|provenance=v1\\0";

/// Return the embedded provenance record in a stable, host-readable form.
pub fn record() -> &'static str {
    // The byte record above is NUL-terminated and ASCII by construction.
    std::str::from_utf8(&TAD_VOICE_PROVENANCE[..TAD_VOICE_PROVENANCE.len() - 1])
        .expect("TAD Voice provenance record must remain UTF-8")
}
