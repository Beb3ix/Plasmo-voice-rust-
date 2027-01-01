# Ownership evidence and release provenance

TAD Voice uses several independent evidence layers. None is a technical lock that
makes source copying impossible; together they make origin and release integrity
easy to verify.

## Evidence in the repository

- Git history records the commit sequence, timestamps and source tree hashes.
- plasmo-voice-sdk::identity exposes project, organization, developer and
  upstream identifiers.
- The SDK contains a link-retained TAD_VOICE_PROVENANCE record for native-binary
  inspection. Hosts should also display plasmo_voice_sdk::identity::record()
  in their Voice/About diagnostics so the marker is not merely hidden in a binary.
- LICENSE, THIRD_PARTY_NOTICES.md, COPYRIGHT.md and licenses/ keep the project's
  and upstream components' notices explicit.
- CI checks the source, attribution metadata and retained license files.

## Generate a verifiable source manifest

From a clean checkout at the exact handoff commit:

```sh
scripts/make-provenance.sh
```

The script writes build/TAD-VOICE-PROVENANCE.txt with the commit SHA, Git tree SHA,
author/date and SHA-256 checksums of tracked files.

For a signed manifest, create or use an offline OpenSSH signing key and run:

```sh
TAD_PROVENANCE_SIGNING_KEY=/secure/path/tad-release-key \
  scripts/make-provenance.sh
```

This produces a detached .sig file. Keep the private key outside GitHub and
outside the iOS app. Share only the public key and publish its fingerprint through
a separate trusted channel. The receiving team can verify the signature with
OpenSSH's ssh-keygen -Y verify and a correctly configured allowed_signers file.

## Release procedure

1. Freeze a release commit and create an annotated, preferably signed Git tag.
2. Generate the provenance manifest from that exact commit.
3. Sign the manifest offline; never commit the signing key or embed it in the app.
4. Publish the source archive, manifest, detached signature and public-key
   fingerprint together.
5. Keep the tag, PR and release notes as the reference origin for the Voxel handoff.

## What this does and does not protect

The embedded identifier is an attribution signal, not DRM. A downstream developer
can remove a string from a rebuilt fork. The MIT license also allows reuse and
modification when its required notices are retained. Cryptographic signatures
prove that a particular archive came from a holder of the signing key and has not
changed since signing; they do not prevent someone from copying code or prove
legal ownership by themselves.

For a stronger restriction on commercial reuse, the copyright holders would need
to select a different license for TAD-authored code and separately document
permissions for third-party Earshot/opus-rs components. Do not change the current
MIT license without an explicit decision from the rights holders.
