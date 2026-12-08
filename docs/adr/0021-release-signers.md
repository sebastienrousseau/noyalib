<!-- SPDX-FileCopyrightText: 2026 Noyalib -->
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# 0021. Name every release signer and keep them hardware-backed

- **Status:** accepted (2026-12-08, when the two file keys were retired)
- **Date:** 2026-12-08
- **Authors:** Noyalib contributors

## Context

Every release of the six-crate family starts from a signed annotated
tag. `shared-tag-signature.yml` checks that tag twice: GitHub must
report it verified for the release identity, and `git verify-tag` must
accept it against a pinned OpenSSH `allowed_signers` list. A tag runs
the workflow file of the commit it points at, and the five satellites
pin the shared workflows by commit SHA. The pinned list is therefore
the release trust root for every crate in the family.

Until v0.0.64 the list held one key. PR #555 widened it to three, so
that v0.0.65 could be tagged from another machine. No document said
which keys may sign, where their private halves live, or how one is
added or removed. The only guidance was a comment in the workflow.

Not every key is equally strong. A private key held in a file can be
copied by anything that reads the disk or runs as the user. A key
generated inside a Secure Enclave, a TPM or a FIDO authenticator cannot
be exported. It signs only while that device is present, and usually
only after user presence is checked.

## Decision

**The signer set.** The `allowed-signers` default in
`.github/workflows/shared-tag-signature.yml` is the complete set of
release signers. This table must list the same keys:

| Key | Fingerprint | Algorithm | Private key storage | Added |
|---|---|---|---|---|
| `rousseau-mbp-m1 secretive` | `SHA256:E8VFg7zUrf3pMgAPafOXFtBpelCHBVPgSSWlShv+XRs` | ecdsa-sha2-nistp256 | Secure Enclave via Secretive | v0.0.65 (#555) |

Each line uses the principal `sebastienrousseau@users.noreply.github.com`
with `namespaces="git"`. A tag signed by a listed key under any other
principal is rejected.

**Hardware only.** A key added from now on must be non-exportable:
Secure Enclave (Secretive), a TPM-backed agent, or a FIDO `sk-ssh-ed25519`
key. A machine that needs to sign releases enrols its own hardware key
through the steps below.

**Retired keys.** These two signed earlier releases and are no longer
accepted on any commit from the retirement onwards. Both are
`ssh-ed25519`, an algorithm neither the Secure Enclave nor a FIDO token
produces, so both are file keys:

| Key | Fingerprint | Signed | Retired |
|---|---|---|---|
| `rousseau-mb-neo` | `SHA256:f6FG+guRNtT3R36oQFS4oWCx1d10nm+BoaIL3Tkh1r4` | v0.0.30 to v0.0.64 | after v0.0.65 |
| `rousseau-geekom-cachyos` | `SHA256:6ikFVl77+EMgfPWWJIlHX5RFh3JMONgPABu/dT6nir8` | none | after v0.0.65 |

Retirement is not compromise. The keys stay registered on the GitHub
account so the commits they signed keep showing as verified.

**Adding a key.** One pull request against core:

1. Append the `allowed_signers` line to the workflow default and a row
   to this table.
2. Run `scripts/test-tag-signature-gate.sh`. It prints each pinned
   fingerprint, which must match the table.
3. Register the key as a signing key on the GitHub account. The first
   check requires GitHub to report the tag as verified.
4. Merge, then bump the shared-workflow pin in all five satellites.
   Only tags on the merge commit or later accept the new key.

**Removing a key** (retirement or compromise). The same path in reverse:
remove the line and the row, then bump all five satellite pins. On
compromise, also delete the key from the GitHub account, and do it
before the pins are bumped.

Removal is not retroactive. An existing tag keeps verifying against the
list pinned at its own commit. A compromised key therefore stays able to
sign a tag on any commit whose workflow still lists it. A re-run release
on such a commit would accept it. Compromise response must check for
tags pushed since the key was exposed, and delete them.

**Enforcement.** `scripts/test-tag-signature-gate.sh` extracts the
workflow's own verification step and runs it against throwaway keys.
It checks that a listed key is accepted, and that an unlisted key, the
pinned list with a stranger's key and a listed key under another
principal are all rejected. It also checks that every pinned line parses.
`scripts/tests/run.sh` runs it on every CI run (Gate-scripts contract).

## Consequences

- **Positive:** The release trust root is written down and reviewable.
  Revocation has a defined procedure, and CI checks the gate logic it
  depends on. Requiring hardware-backed keys means a disk copy is no
  longer enough to forge a release.
- **Negative:** Every change to the signer set costs six pull requests:
  core, then a pin bump in each satellite. A hardware key ties
  releasing to the physical machine. With one key in the set, losing
  the M1 blocks releases until a new key lands through review. A second
  hardware key, such as a FIDO token kept offline, removes that single
  point of failure.
- **Neutral:** The table repeats data held in the workflow. The
  self-test prints fingerprints so the two can be compared in review.
  It does not fail when they drift.

## Alternatives considered

### Keep the comment in the workflow as the only record

This is what existed before #555. Rejected because the comment gave the
rotation order but not the storage rule, the compromise response, or
the fact that removal is not retroactive.

### A single release key

This is how releases worked up to v0.0.64. Rejected because it makes
one machine a single point of failure. v0.0.65 had to be re-tagged
because the key it was tagged with was not listed.

### Sigstore keyless signing (gitsign)

This would bind tags to an OIDC identity and a transparency log instead
of a long-lived key. Rejected for now: it adds the Fulcio and Rekor
services to the release path, and needs a different verification step
in all six repositories. Reconsider if the hardware-key rule proves
too costly.

## References

- [`shared-tag-signature.yml`](../../.github/workflows/shared-tag-signature.yml)
- [`scripts/test-tag-signature-gate.sh`](../../scripts/test-tag-signature-gate.sh)
- [ADR-0005: workspace split and lockstep releases](./0005-workspace-split.md)
- [OpenSSH `ssh-keygen(1)`, ALLOWED SIGNERS](https://man.openbsd.org/ssh-keygen#ALLOWED_SIGNERS)
- [Secretive](https://github.com/maxgoedjen/secretive)
