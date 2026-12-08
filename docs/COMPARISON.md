<!-- SPDX-FileCopyrightText: 2026 Noyalib -->
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Ecosystem comparison

How `noyalib` lines up against the other Rust YAML libraries it
is likely to be evaluated alongside. Versions, dates, dependency
graphs and feature flags were read from crates.io on
**2026-12-08**. Each competitor cell comes from that metadata, or
from the crate's documentation where noted. A `?` means the cell
was not verified; it does not mean "no". Corrections welcome via PR.

For per-crate migration guides (function tables, behavioural
notes, drop-in shim notes), see
[`MIGRATION.md`](MIGRATION.md) and the per-crate guides
linked from there.

## Release and dependency facts

| Crate | Latest (date) | Parser | C or `unsafe-libyaml` in graph | Status |
| :--- | :--- | :--- | :---: | :--- |
| `noyalib` | 0.0.65 (2026-12-07) | own, YAML 1.2 | No | Active; `#![forbid(unsafe_code)]` |
| `serde-saphyr` | 3.0.0 (2026-12-06) | `granit-parser` | No | Active; MSRV 1.89 |
| `saphyr` | 0.4.1 (2026-11-25) | `saphyr-parser` | No | Active; no Serde layer |
| `yaml-rust2` | 0.13.2 (2026-11-21) | own | No | Active; no Serde layer |
| `serde_yaml_ng` | 0.10.0 (2024-05-26) | `unsafe-libyaml` | Yes | No release since 2024-05 |
| `serde_norway` | 0.9.42 (2024-12-21) | `unsafe-libyaml-norway` | Yes | No release since 2024-12 |
| `serde_yml` | 0.0.13 (2026-05-27) | forwards to `noyalib` | No | Deprecated shim; see [RUSTSEC-2025-0068](https://rustsec.org/advisories/RUSTSEC-2025-0068.html) |

`unsafe-libyaml` is the Rust translation of C libyaml that the
`serde_yaml` lineage depends on; RUSTSEC-2024-0449 marks it
unmaintained.

## Capability matrix

| | noyalib | serde-saphyr 3.0 | saphyr 0.4 | yaml-rust2 0.13 |
| :--- | :---: | :---: | :---: | :---: |
| **Serde (de)serialisation** | Yes | Yes | No | No |
| **YAML Test Suite in CI** | 406/406 strict | ? | ? | ? |
| **Streaming typed deserialise** | Yes | Yes (no DOM, per its 1.x README) | No | No |
| **`Value` DOM** | Yes | ? | Yes | Yes |
| **Lossless CST editing** | Yes (`cst::Document`) | ? | ? | ? |
| **`#![no_std]` + `alloc`** | Yes | ? | ? | ? |
| **`miette` diagnostics** | Yes | Yes (`miette` feature) | ? | ? |
| **`garde` / `validator`** | Yes | Yes (features) | ? | ? |
| **`figment` provider** | Yes | Yes (`figment`, `figment2`) | ? | ? |
| **`!include`** | Yes (`include`) | Yes (`include`, `include_fs`) | ? | ? |
| **JSON Schema validation** | Yes (`jsonschema`) | ? | ? | ? |
| **Resource budgets** | 12 (see below) | ? | ? | ? |
| **Path queries** | `query("..name")` (own syntax) | ? | ? | ? |
| **Language server** | `noyalib-lsp` | ? | ? | ? |
| **MCP server** | `noyalib-mcp` | ? | ? | ? |
| **WASM package** | `noyalib-wasm` | ? | ? | ? |

## Reading the table

- **The Serde-level gap is narrow.** serde-saphyr 3.0 ships
  `miette`, `garde`, `validator`, `figment` and `include`
  features, so those integrations no longer set noyalib apart
  on their own. What is still noyalib-only, as far as this page
  has verified, is the lossless CST editor with its
  unchanged-on-failure guarantee, the alloc-only build, and the
  LSP, MCP and WASM products built on the same parser. The `?`
  cells may change that picture.
- **Conformance.** noyalib runs the official YAML Test Suite in
  CI, and all 406 active cases pass under strict comparison
  (`shared-yaml-test-suite.yml`). `saphyr` and `yaml-rust2` both
  describe themselves as fully YAML 1.2 compliant. This page
  does not compare suite results it has not reproduced.
- **libyaml lineage.** `serde_yaml_ng` and `serde_norway`
  depend on `unsafe-libyaml` or a fork of it. `serde_yml` 0.0.13
  is now a deprecated shim whose only YAML dependency is
  `noyalib`. Its users migrate by following
  [`MIGRATION-FROM-SERDE-YML.md`](MIGRATION-FROM-SERDE-YML.md).
- **Resource budgets.** `max_depth`, `max_alias_expansions`,
  `max_document_length`, `max_sequence_length`,
  `max_mapping_keys`, `max_events`, `max_nodes`,
  `max_total_scalar_bytes`, `max_documents`, `max_merge_keys`,
  the cumulative alias-byte budget and the alias/anchor ratio
  guard. All three loaders share one meter (`parser/meter.rs`).
  See [`POLICIES.md`](POLICIES.md#3-security--audits) for
  defaults and override knobs.
- **Performance** is not compared here. `crates/noyalib-compare`
  holds the head-to-head Criterion benchmarks, and
  [`BENCHMARKS.md`](BENCHMARKS.md) records their dated results.

## How to verify a row yourself

```bash
# Latest version, date and normal dependencies of a crate:
curl -s -A "yaml-compare" https://crates.io/api/v1/crates/<crate>
curl -s -A "yaml-compare" \
  https://crates.io/api/v1/crates/<crate>/<version>/dependencies

# Exported surface and transitive graph:
cargo doc --no-deps -p <crate> --open
cargo tree -p <crate> --target all
```

If you spot a stale or wrong cell, file a correction at
<https://github.com/sebastienrousseau/noyalib/issues>.
