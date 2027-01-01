//! Build-time provenance marker for TAD Voice binaries.
//!
//! This marker is an attribution and traceability signal, not a cryptographic
//! anti-tamper system. Keep third-party copyright/license notices intact.

pub const PROJECT: &str = "TAD Voice";
pub const ORGANIZATION: &str = "TAD (The Axioma Dev)";
pub const DEVELOPERS: [&str; 2] = ["Beb3ix", "Devyko"];
pub const UPSTREAM: &str = "Earshot v2.2.0; Plasmo Voice protocol";

/// Link-retained provenance record, discoverable in native binaries.
#[used]
#[unsafe(no_mangle)]
pub static TAD_VOICE_PROVENANCE: &[u8] =
    b"TADVOICE|project=TAD Voice|organization=TAD (The Axioma Dev)|developers=Beb3ix,Devyko|upstream=Earshot-v2.2.0|protocol=Plasmo-Voice|target=iOS|provenance=v1\0";

pub fn record() -> &'static str {
    std::str::from_utf8(&TAD_VOICE_PROVENANCE[..TAD_VOICE_PROVENANCE.len() - 1])
        .expect("TAD Voice provenance record must remain UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provenance_record_identifies_project_developers_and_upstream() {
        let value = record();
        assert!(value.contains("project=TAD Voice"));
        assert!(value.contains("organization=TAD (The Axioma Dev)"));
        assert!(value.contains("developers=Beb3ix,Devyko"));
        assert!(value.contains("upstream=Earshot-v2.2.0"));
        assert!(value.contains("protocol=Plasmo-Voice"));
        assert!(value.contains("target=iOS"));
    }

    #[test]
    fn provenance_record_is_nul_terminated() {
        assert_eq!(TAD_VOICE_PROVENANCE.last(), Some(&0));
    }
}
