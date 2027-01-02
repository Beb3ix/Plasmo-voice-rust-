#!/usr/bin/env bash
set -euo pipefail

out="${1:-build/TAD-VOICE-PROVENANCE.txt}"
mkdir -p "$(dirname "$out")"
tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT

{
  echo "TAD Voice source provenance"
  echo "project=TAD Voice"
  echo "organization=TAD (The Axioma Dev)"
  echo "developers=Beb3ix,Devyko"
  echo "upstream=Earshot v2.2.0; Plasmo Voice 2.2.x protocol compatibility"
  echo "target=iOS"
  echo "commit=$(git rev-parse HEAD)"
  echo "tree=$(git rev-parse 'HEAD^{tree}')"
  echo "commit_subject=$(git show -s --format=%s HEAD)"
  echo "commit_author=$(git show -s --format='%an <%ae>' HEAD)"
  echo "commit_date=$(git show -s --format=%aI HEAD)"
  echo
  echo "[tracked-file-sha256]"
  git ls-files | LC_ALL=C sort | while IFS= read -r file; do
    if [[ -f "$file" ]]; then shasum -a 256 "$file"; fi
  done
} > "$tmp"

mv "$tmp" "$out"
trap - EXIT

if [[ -n "${TAD_PROVENANCE_SIGNING_KEY:-}" ]]; then
  ssh-keygen -Y sign -f "$TAD_PROVENANCE_SIGNING_KEY" -n tad-voice-provenance "$out"
  echo "Signed provenance: $out.sig"
else
  echo "Unsigned provenance manifest: $out"
  echo "To sign it, set TAD_PROVENANCE_SIGNING_KEY to an offline SSH signing key."
fi
