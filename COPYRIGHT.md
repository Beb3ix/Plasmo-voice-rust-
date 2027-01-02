# TAD Voice — copyright and attribution

**Project:** TAD Voice — iOS  
**Organization:** TAD (The Axioma Dev)  
**Project developers:** Beb3ix and Devyko

The copyright notice in the repository root LICENSE applies to the TAD Voice
project code covered by that license. The license is MIT: it permits use,
modification, distribution and commercial use, provided the copyright and
permission notice is retained in copies or substantial portions of the Software.

The MIT grant is a license to use the covered code. It does not transfer authorship
to a downstream integrator and it does not make a fork an official TAD Voice
release. Do not describe a downstream fork as authored by Voxel or another party
unless that party independently authored the relevant changes. Do not imply an
official relationship or endorsement by TAD, Voxel, Plasmo Voice or Earshot.

## Third-party components

- Earshot is an independent upstream project by selfmonoraque5. Its applicable MIT
  notice is preserved in licenses/THIRD_PARTY_MIT.txt. Any Earshot-derived
  portions remain subject to that notice.
- The opus-rs implementation is separately under BSD-3-Clause. Its notice is
  preserved in licenses/COPYING-opus-rs.
- Plasmo Voice is an independent upstream project. This repository implements
  protocol compatibility; it is not an official Plasmo Voice client and does not
  claim ownership of Plasmo Voice's name, server plugin or upstream source.
- Other crates retain their respective upstream licenses as declared by their
  package metadata and license files.

No TAD attribution overrides an upstream copyright or license. No upstream
attribution makes an upstream author a TAD Voice developer or endorser.

## Downstream handoff

When providing this repository to a launcher team:

1. Identify the exact source commit SHA and link to the originating pull request.
2. Include this file, LICENSE, THIRD_PARTY_NOTICES.md and the complete licenses/
   directory.
3. Preserve TAD Voice developer attribution in the app's About/Credits view and
   in source/package notices when distributing a derivative.
4. Record downstream changes separately; do not rewrite the upstream project
   history or remove origin notices.
5. Ask the receiving team to acknowledge the source commit and the attribution
   requirements in writing before merging it into a proprietary launcher.

This file is a project attribution notice, not legal advice or a substitute for
a signed commercial license agreement.
