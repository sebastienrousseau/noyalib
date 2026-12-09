<!-- SPDX-FileCopyrightText: 2026 Noyalib -->
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Ecosystem implementation plan

Updated **2026-12-08**, at core v0.0.65. This replaces the 2026-11-13
assurance work order, whose text remains in Git history. The
[assessment](ROADMAP-TO-10.md) gives the current scores. The
[contract ledger](ECOSYSTEM-CONTRACTS.md) maps supported behaviour to its
tests, and the [implementation record](IMPLEMENTATION-STATUS.md) keeps the
November campaign evidence.

## Where things stand

- **Releases.** The six-crate family shipped v0.0.62, v0.0.63 and v0.0.64
  to crates.io in lockstep. v0.0.61 was never published, and MCP skipped
  v0.0.60, as accepted on 2026-11-13. Core v0.0.65 reached crates.io on
  2026-12-08. The five satellites have prepared v0.0.65 branches awaiting
  signed commits.
- **The previous plan's P0** (S1, R0, MCP1, D1, LSP1, SHIM2) was
  implemented and recorded in the
  [implementation record](IMPLEMENTATION-STATUS.md#implementation-and-acceptance).
  Its remaining criteria were "carry the evidence through CI at the release
  ref"; the published v0.0.62 to v0.0.64 family did that. Independent
  review (G1) is still open.
- **What the work has been.** Of the 27 commits since 2026-11-14, 15 are
  `ci` or `chore` and none adds a feature. `docs/` is 39 MB, mostly dated
  evidence archives. The assurance process had become the product. This
  plan keeps the evidence discipline and points it at what users need.

## What changed from the previous plan

| Item | Decision | Why |
|---|---|---|
| Evidence rules: reproducer first, observed red then green, no lowered floors | **Kept** | They are why the parser is trustworthy |
| S2, R1, R2 (security review, receipts, rollback rehearsal); C1, C3; CLI2; WASM1 | **Kept** | Still open and still matter |
| Q2 sustained fuzzing | **Modified**: CI produces the receipt as a run artifact; no hand-written JSON in `docs/` | Receipts went stale in Git faster than they were read |
| P1, P2 performance | **Modified**: an instruction-count gate (P-gate) replaces timing gates; absolute MB/s published with corpus hashes | The 2026-11-10 baseline measured 24 to 35% run-to-run noise |
| C2 architecture review | **Modified** into A1, a concrete split of `cst/document.rs` | 7,413 lines in one file; the repository ceiling is 500 |
| G1 independent review | **Modified**: a funded third-party audit counts | A co-maintainer may never appear; 10/10 should not depend on luck |
| G2 re-scoring | **Modified**: five categories, scored per release | 66 cells were never re-rated after v0.0.60 |
| New `docs/ecosystem-*.json` evidence files | **Cut** | Move archives to release assets or CI artifacts |
| 11-category by 6-repository matrix | **Cut** | See G2 |
| S-key, S-VEX, D-refresh, D-evidence, A2, A3, A4, LSP-C, V-mut, O1 | **Added** | Below |

## Constraints

The live values are edition 2024, `rust-version = "1.89.0"`.

- Six crates move by exactly +0.0.1, with identical versions and exact core
  pins, under [ADR-0005](adr/0005-workspace-split.md).
- Preserve signed commits and tags. Never move a published tag.
- Preserve Rust 1.89.0, public APIs, feature semantics and the core's
  documented alloc-only/no_std behaviour. API, feature, MSRV or
  access-policy changes are maintainer decisions recorded in an ADR.
- Keep unconditional `forbid(unsafe_code)`, three-loader parity, bounded
  resources and the unchanged-on-failed-edit guarantee.
- Every behaviour fix carries its reproducer and observed red/green
  evidence in the same signed commit. Characterise before refactoring, and
  keep structural and behavioural changes in separate commits.
- No performance claim without a same-PR measurement. A delta inside
  measured noise is not a result.
- Keep CI green in the session that changed it. Do not lower floors, add
  blanket exemptions or inflate trivial assertions to move a score.

Effort: **S** about one focused day, **M** one to three, **L** three to five.
These are estimates, not release dates.

## P0: trust root and accurate claims

| ID | Change | Done when | Effort; status |
|---|---|---|---|
| S-key | [ADR-0021](adr/0021-release-signers.md): name every release signer, its storage and the add/remove procedure; new keys hardware-backed. `scripts/test-tag-signature-gate.sh` runs the workflow's own verification step against throwaway keys. | **Done.** ADR-0021 accepted; the two `ssh-ed25519` file keys are retired and the Secure Enclave key is the only signer. Open: enrol a second hardware key so losing the M1 does not block releases | S |
| D-refresh | Bring PLAN, ROADMAP-TO-10, COMPARISON and the migration guides to v0.0.65; remove exclusivity claims this repository cannot reproduce. | Every competitor cell sourced and dated, or marked unverified; docs gates pass | S; this change |
| D-evidence | Move `docs/evidence/*.tar.gz` and the dated `docs/ecosystem-*.json` receipts out of the tree: attach them to a GitHub release and link them. | `docs/` under 5 MB; every link resolves; `ecosystem-candidate.yml` and the scorecard scripts read the new locations | M; open |
| S-VEX | When an advisory matches a crate in any lockfile and is shown not to affect noyalib, publish an OpenVEX statement with the release instead of adding an ignore to `deny.toml` or `.cargo/audit.toml`. Today both ignore lists are empty, so there is nothing to state. A vulnerability-handling timeline in `SECURITY.md` aligned with the EU Cyber Resilience Act is a maintainer decision: it is a public commitment, and the open-source steward dates still need confirming against the primary text. | The first such advisory ships with a `.vex.json` that validates against the OpenVEX schema; the `SECURITY.md` wording is accepted by the maintainer | S; waiting on its trigger and a decision |

## P1: architecture and performance

| ID | Change | Done when | Effort |
|---|---|---|---|
| A1 | **Done.** 19 files under `cst/document/`, each ≤ 500 lines, with the same public API. The 8 over-ceiling functions are split into helpers, and the complexity baseline falls from 80 to 72. Mutation runs before and after: 0 surviving mutants in either. | Every resulting file within 500 lines; `scripts/complexity-baseline.sh` improves; `cargo public-api` diff empty; CST suites unchanged | M |
| A2 | One differential parity oracle: typed streaming, `Loader` and `NoSpanLoader` over the YAML Test Suite and the retained fuzz inputs. Typed results and `Value` trees must agree, or fail with the same error kind. | Runs in CI over the full corpus with an empty divergence baseline; reverting a parity fix makes it fail. **Done** in this change (`tests/conformance/loader_parity.rs`): its first run found that map keys of any non-string type failed on the AST path, fixed here; reverting that fix yields 37 divergences. Adding a property generator is still open. | M; corpus part done |
| P-gate | Instruction-count benchmarks (`iai-callgrind`, Linux CI) on four fixtures: simple, nested, large list, Kubernetes multi-document. 3% budget, decided per PR. Publish absolute MB/s with corpus SHA-256, CPU, toolchain and variance, next to libyaml and libfyaml measured on the same host. | An injected 5% regression fails CI and an unchanged rerun passes; `BENCHMARKS.md` names its date and commit | M |
| P-borrow | Lazy child materialisation for `BorrowedValue`, as in On-Demand JSON. Only if P-gate shows headroom. | At least 15% measured gain on the large-list fixture; no public API change | M |

## P2: differentiators

| ID | Change | Done when | Effort |
|---|---|---|---|
| A3 | RFC 9535 JSONPath behind a `jsonpath` feature, alloc-only. `Value::query` stays as a deprecated alias for one release. | Passes the JSONPath Compliance Test Suite; property tests agree between `select` and `query` | M |
| A4 | RFC 6902 JSON Patch applied atomically to `cst::Document`, reporting changed byte ranges and optional schema validation. Exposed as MCP `yaml_patch` (dry run by default, returns a unified diff), `noya patch` and a WASM export. | RFC 6902 appendix examples pass; a property shows bytes outside the reported ranges never change; a failed patch leaves the document byte-identical under fuzzing; MCP Inspector transcript | L |
| LSP-C | Schema-driven completion and document symbols in `noyalib-lsp`, from the existing `jsonschema` integration with SchemaStore-style file association. Incremental reparse only if measured edit-to-diagnostic p95 exceeds 50 ms on a 5,000-line file. | Framed subprocess test completes keys in a Kubernetes Deployment; the capability table matches the `initialize` response | L |
| V-mut | Weekly `cargo-mutants` over `parser/` (including `budget.rs` and `meter.rs`) and the CST edit path. | Baseline score recorded; each surviving mutant killed by a new test or justified in writing; tests that kill nothing are removed | M |
| O1 | A `tracing` feature emitting one span per document (`noyalib::parse`: bytes, events, peak depth, alias expansions) and an always-available `ParseStats` from `Loader::load_with_stats`, built from counters the meter already keeps. OpenTelemetry export only in the MCP server. | Size gate shows zero bytes with the feature off; a test asserts the span fields with it on | M |

## Kept from the previous plan

| ID | Change | Done when |
|---|---|---|
| C1 | Complete parser, typed/Value, borrowed, no-span, streaming and CST contract ledgers; A2 supplies the parity half | Counterexamples fail on the prior source and pass after the fix |
| C3 | Feature/target/toolchain ledger for every supported composition | Isolated consumers on 1.89.0 and stable; bare-metal checks; negative tests for accidental std/libm edges |
| CLI2 | Atomic replacement under interruption and failed writes | Original bytes and metadata preserved under injected failures |
| WASM1 | Exported API, value, error and lifetime contracts under Node and a headless browser | Generated TypeScript compiles; failed mutations preserve source |
| Q2 | Scheduled sustained fuzzing, receipts as CI artifacts | Each target has a full-duration receipt on its recorded source, or an open finding |
| S2 | Security review of trust boundaries, budgets, workflow permissions and release identity | Reviewed threat-model delta; findings have reproducers and closing scans |
| R1, R2 | Consumer verification receipts per channel; offline install and rollback rehearsal | Receipts bound to signed tag and digest; sandbox recovery transcript |
| G1 | Independent review: a named reviewer, or a funded third-party audit (for example through OSTIF or OpenSSF Alpha-Omega) | A real review report covering parser, CST edits and release integrity |
| G2 | Re-score the five categories at each release | [ROADMAP-TO-10.md](ROADMAP-TO-10.md) dated at the release commit |

## Risks and trade-offs

| Item | Risk | Mitigation |
|---|---|---|
| A1 | Merge churn on the busiest file | Structural commits only; empty public-API diff |
| A3 | Behaviour drift for existing `query` users | Deprecate for one release; translation tests |
| S-key | Locking releases out during key migration | Enrol the hardware key before removing a file key; rehearse a tag on a scratch repository |
| P-gate | `iai-callgrind` needs Valgrind, so Linux only | Gate on Linux CI; macOS numbers stay informational |
| D-evidence | Losing provenance of old receipts | Release assets carry hashes; Git history keeps the files |
| Competition | serde-saphyr 3.0 now ships miette, garde, validator, figment and include | Compete on the CST, agent-safe edits (A4) and the LSP/MCP/WASM family, not on Serde integrations |

## Not in scope

- `unsafe` SIMD. The throughput gap to C++ parsers does not justify
  breaking ADR-0003.
- YAML 1.1 schema work beyond the existing compatibility mode.
- OpenTelemetry in the core library.
- New crates, language bindings or optional integrations; the existing
  set is frozen until a user asks.
- Unifying the three loaders. They exist for performance; A2 makes parity
  cheap instead.
- New hand-written evidence JSON in `docs/`.

## Decisions for the maintainer

- **Business model.** Proposed in
  [ADR-0022](adr/0022-open-core-boundary.md): every shipped crate and
  feature stays `MIT OR Apache-2.0` for good. Support, compliance
  evidence and policy or schema packs may be sold, each only once a
  customer asks for it. The open crates gain no hooks for a paid layer.
  The maintainer accepts or amends the ADR.
- **Product scope of P2.** A3, A4, LSP-C and O1 add public API or
  features, so each needs an accepted ADR before implementation. The
  2026-11-10 assessment treated query tools and new MCP capabilities as
  optional proposals; this plan proposes them, it does not decide them.
- **G1 route.** Decided: a funded third-party audit satisfies
  independent review, with OSTIF as the first application and
  OpenSSF Alpha-Omega as the second. The audit covers the parser and
  loaders, CST edits, and release integrity (ADR-0021). G1 closes when
  the report is public and its findings are fixed or tracked.
- **serde-saphyr 3.0 in `crates/noyalib-compare`.** Decided: bump.
  The comparison docs cite 3.0, so benchmarking against 2.x would
  understate the competitor. The new crates are audited or exempted
  in `supply-chain/` in the same change.

## Verification commands and evidence policy

Run commands from the repository owning the change, using its current
workflow configuration. These are the starting commands, not a substitute
for caller-specific feature sets, regression inputs or boundary checks.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --workspace --all-features --locked
cargo audit
cargo deny check
cargo vet
reuse lint
codespell
scripts/check-docs-links.sh
scripts/verify-release-versions.sh
```

Run Markdown lint with the repository's `.markdownlint.yaml` and the same
file exclusions as its docs workflow. Run MSRV, no_std, coverage and fuzz
builds in separate target directories; no shared cache may establish a
false pass.

Every acceptance receipt records UTC time, source commit, version,
toolchain, features, target, command and result. From this plan on, a
receipt is a CI artifact or a release asset linked from the PR that closes
the task, not a new file under `docs/`.
