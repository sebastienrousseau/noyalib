# Architecture Decision Records

This directory holds the architectural decisions that shape
noyalib — the choices that would be expensive to reverse and
that contributors should understand before proposing structural
changes.

## Format

Every ADR uses [Michael Nygard's format](https://github.com/joelparkerhenderson/architecture-decision-record/tree/main/locales/en/templates/decision-record-template-by-michael-nygard)
— see [`TEMPLATE.md`](./TEMPLATE.md). Sections are:

- **Status:** proposed / accepted / superseded / deprecated
- **Context:** what forces are at play
- **Decision:** what we're doing
- **Consequences:** what becomes easier and harder

ADRs are **immutable** once accepted — if a decision changes, the
old ADR moves to "superseded" and a new ADR is added with a
reference back. Nothing is silently rewritten.

## Index

| # | Title | Status |
|---|---|---|
| [0001](./0001-cst-rowan-shape.md) | CST shape: parallel green tree, not unified | accepted |
| [0002](./0002-yaml-1.2-default.md) | YAML 1.2 strict semantics by default; 1.1 opt-in | accepted |
| [0003](./0003-zero-unsafe-policy.md) | `#![forbid(unsafe_code)]` workspace-wide | accepted |
| [0004](./0004-lossless-u64-integers.md) | Opt in to lossless `u64` integers | proposed |
| [0005](./0005-workspace-split.md) | Split workspace into 4 satellite repositories with strict-lockstep versioning | accepted |
| [0006](./0006-plain-scalar-strings-opt-in.md) | Opt in to literal text for a `String`/`char` target reading a plain scalar | superseded by 0016 |
| [0007](./0007-prefer-single-quotes-option.md) | Add `prefer_single_quotes` as an opt-in serializer config flag | accepted |
| [0008](./0008-compiled-schema.md) | `CompiledSchema`: compile a JSON Schema once, validate many | accepted |
| [0009](./0009-set-path-parent-creation.md) | `Document::set_path`: parent-creating writes in the CST editor | accepted |
| [0010](./0010-typed-collection-set-value.md) | `set_value` accepts collections, emitted in the target node's style | accepted |
| [0011](./0011-flow-inserts-and-anchor-policy.md) | Flow-collection inserts, flow renames, and one anchored-node policy | accepted |
| [0012](./0012-quoted-path-segments.md) | Bracket-quoted key segments in the query-path grammar | accepted |
| [0013](./0013-located-duplicate-key-errors.md) | Located duplicate-key and key-collision errors as sibling variants | accepted |
| [0014](./0014-shared-msrv-floor.md) | Share one MSRV floor, 1.89.0, with the maintainer's other crates | proposed |
| [0015](./0015-typed-scalar-growth.md) | Grow a scalar into a typed collection through an explicit CST operation | accepted |
| [0016](./0016-plain-scalar-source-spelling.md) | Preserve plain scalar spelling on typed AST fallback | accepted |
| [0017](./0017-alloc-capable-tooling.md) | Make allocation-based tooling available without std | accepted |
| [0018](./0018-portable-float-math.md) | Keep portable float math independent of runtime dependencies | accepted |
| [0019](./0019-typed-mapping-duplicate-identity.md) | Settle typed mapping duplicate-key identity | proposed |
| [0020](./0020-enforce-complete-name-bounds.md) | Enforce complete tag and anchor name bounds | proposed |
| [0021](./0021-release-signers.md) | Name every release signer and keep them hardware-backed | accepted |
| [0022](./0022-open-core-boundary.md) | Keep every shipped crate open; sell support and evidence, not features | accepted |

## When to add an ADR

Add one when you're about to make a decision that:

- Is hard to reverse (changes the data model, public API surface,
  dependency floor, or core invariants like the unsafe policy)
- Will surprise a future contributor reading the code
- Has plausible alternatives that someone might propose later

Don't add ADRs for routine implementation choices — those go in
commit messages and code comments. The bar is "would I want a
new contributor to read this before proposing the opposite?"

## When *not* to add an ADR

- The decision is captured by the type system or a test
- The decision is implicit in well-known Rust idiom
- The decision is genuinely reversible without consequence
