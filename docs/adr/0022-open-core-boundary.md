<!-- SPDX-FileCopyrightText: 2026 Noyalib -->
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# 0022. Keep every shipped crate open; sell support and evidence, not features

- **Status:** accepted (2026-12-09)
- **Date:** 2026-12-08
- **Authors:** Noyalib contributors

## Context

The noyalib family is six crates under `MIT OR Apache-2.0`: the
library, `noya-cli`, `noyalib-lsp`, `noyalib-mcp`, `noyalib-wasm` and
the `noyalib-serde-yaml` compatibility shim. No business model is
recorded. `docs/PLAN.md` listed it as a maintainer decision, and the P2
items (A3 JSONPath, A4 atomic patching, LSP-C schema completion, O1
tracing) each add public surface, so where a paid boundary could sit
needs settling before they ship.

Three facts constrain the choice:

- **Users adopt a YAML library on trust.** It parses untrusted input
  inside their processes. The crate is `#![forbid(unsafe_code)]`,
  sends no telemetry, and runs offline. A model that gates parsing,
  phones home, or relicenses released code breaks the reason people
  switch from `serde_yaml`.
- **The work that costs most is assurance.** Signed lockstep
  releases, ADR-0021's signer policy, the three-loader parity oracle,
  fuzzing, cargo-vet and reproducible gates take more time than
  features. Regulated buyers need that evidence. The EU Cyber
  Resilience Act requires it of manufacturers who ship open-source
  components in commercial products, from 2027.
- **The project has one maintainer.** Anything that needs a hosted
  service, an account system or a sales team cannot be run today.

## Decision

**Open, permanently.** Every crate in the family, and every feature
those crates ship, stays `MIT OR Apache-2.0`, including the P2 items
when they land. Released code is never relicensed. No crate gets a
licence check, telemetry, or a feature that only works with a paid key.

**What may be sold** is service around the open code. In order of
cost to start:

1. **Commercial support.** Response-time commitments for security
   reports and regressions, backports to a pinned version, and help
   migrating from `serde_yaml`, `serde_yml` or `serde_norway`. This
   needs no code.
2. **Compliance evidence.** Each release already produces signed tags,
   an SBOM and Sigstore provenance. A paid evidence bundle adds the
   parts a buyer's auditor asks for: OpenVEX statements, a vulnerability-
   handling commitment, and CRA-oriented documentation per supported
   version. The public releases keep their own SBOM and signatures.
3. **Policy and schema packs.** Curated `Policy` implementations and
   schemas for specific formats (Kubernetes, GitHub Actions, Compose)
   in separate crates or repositories, built on the public `Policy`
   trait and schema-validation API. The engine they run on stays in
   the open crates.

**Build nothing paid in advance.** None of these exist until a
named customer asks for one. The open crates take no hooks,
interfaces or feature flags that exist only for a future paid layer.
The extension points a paid pack would use, the `Policy` trait and the
schema API, already exist for open users.

## Consequences

- **Positive:** The trust that drives adoption is never traded. The
  assurance work the project already does becomes the product, so
  revenue rewards security and release integrity. Starting needs no
  code, no infrastructure and no licence change.
- **Negative:** Support and evidence sell slowly and scale with the
  maintainer's time. This is not a model that funds a team without
  hiring. A competitor can resell support for the same open code.
- **Neutral:** P2 features are judged on adoption, not on whether they
  could be paid. The decision rules out some revenue paths now: a
  hosted service, dual licensing and gated features.

## Alternatives considered

### Gate advanced features (open core in the narrow sense)

Ship A4 patching, LSP-C completion or O1 tracing only in a paid
edition. Rejected: the same crates would behave differently by
licence, the free crates would need licence checks, and the features
most worth gating are the ones agents and editors need to adopt the
library at all.

### Dual licensing (AGPL or similar plus a commercial licence)

Rejected: the Rust and Serde ecosystem expects permissive licences, a
copyleft YAML parser would be excluded from most dependency trees, and
relicensing released versions is not possible anyway.

### A hosted service

A managed MCP endpoint or a hosted validation API. Rejected for now:
it needs accounts, metering and operations that one maintainer cannot
run, and it would make a local-first, keyless tool depend on a server.
It can be reconsidered as a separate product with its own ADR.

### Sponsorship only

Keep GitHub Sponsors or similar as the only income. Not rejected, but
not a model: it stays alongside the above.

## References

- `docs/PLAN.md`, "Decisions for the maintainer"
- ADR-0003 (`forbid(unsafe_code)`), ADR-0021 (release signers)
- Regulation (EU) 2024/2847, the Cyber Resilience Act
