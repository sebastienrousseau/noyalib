#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Noyalib
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Self-tests for the gate scripts. The gates are load-bearing (a bug
# weakens every release silently), so each is exercised against
# known-good and known-bad fixtures. Adapted from the pattern in
# Takazudo/zudo-front-builder's scripts/__tests__.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)" || exit
pass=0; fail=0
ok()  { pass=$((pass+1)); }
bad() { fail=$((fail+1)); echo "  [FAIL] $1" >&2; }

# These tests mutate tracked files and put them back. Restoring with
# `git checkout -- <file>` restores the *committed* content, which
# silently discards uncommitted work in that file — it threw away a
# freshly regenerated docs/ECOSYSTEM.md that had taken half an hour to
# measure. Save and restore the bytes that were actually there.
SNAP="$(mktemp -d)"
trap 'rm -rf "$SNAP"' EXIT
save()    { for f in "$@"; do mkdir -p "$SNAP/$(dirname "$f")"; cp "$f" "$SNAP/$f"; done; }
restore() { for f in "$@"; do cp "$SNAP/$f" "$f"; done; }

# ── verify-release-versions ────────────────────────────────────────
# Derive the tree's own version so this fixture survives every bump
# (it went stale at the v0.0.31 bump when hardcoded).
CUR="v$(grep -m1 '^version = ' crates/noyalib/Cargo.toml | cut -d'"' -f2)"
save CHANGELOG.md CITATION.cff docs/ECOSYSTEM.md
# A branch carries its version from creation; the dated CHANGELOG
# heading and the cross-repo ECOSYSTEM.md rating table are the two
# release-time steps. Mid-cycle the gate may fail only on those two,
# so verify the positive path by stubbing both and restoring.
perl -0pi -e "s/^## \[Unreleased\]\n/## [Unreleased]\n\n## [$CUR] - 2099-01-01\n/m" CHANGELOG.md
perl -pi -e "s/tree \d+\.\d+\.\d+/tree ${CUR#v}/" docs/ECOSYSTEM.md
if ./scripts/verify-release-versions.sh "$CUR" >/dev/null 2>&1; then ok; else bad "gate rejects the tree's own version ($CUR) even with a heading"; fi
restore CHANGELOG.md docs/ECOSYSTEM.md
# A version nothing agrees on: must fail.
if ./scripts/verify-release-versions.sh v9.9.9 >/dev/null 2>&1; then bad "gate accepted v9.9.9"; else ok; fi
# Stale CITATION.cff must fail.
perl -0pi -e "s/^## \[Unreleased\]\n/## [Unreleased]\n\n## [$CUR] - 2099-01-01\n/m" CHANGELOG.md
perl -pi -e "s/tree \d+\.\d+\.\d+/tree ${CUR#v}/" docs/ECOSYSTEM.md
perl -pi -e 's/^version: .*/version: 0.0.1/' CITATION.cff
if ./scripts/verify-release-versions.sh "$CUR" >/dev/null 2>&1; then bad "gate missed a stale CITATION.cff"; else ok; fi
restore CITATION.cff CHANGELOG.md docs/ECOSYSTEM.md

# ── ECOSYSTEM.md rating-table freshness ────────────────────────────
# The weekly scorecard workflow gates the *live* score against a floor
# and never compares it to the *committed* table, which is how the table
# sat at 0.0.33 for thirty-one releases with CI green throughout.
if ./scripts/verify-release-versions.sh "$CUR" >/dev/null 2>&1; then :; fi
perl -0pi -e "s/^## \\[Unreleased\\]\\n/## [Unreleased]\\n\\n## [$CUR] - 2099-01-01\\n/m" CHANGELOG.md
perl -pi -e 's/tree \d+\.\d+\.\d+/tree 0.0.1/' docs/ECOSYSTEM.md
if ./scripts/verify-release-versions.sh "$CUR" >/dev/null 2>&1; then bad "gate missed a stale ECOSYSTEM.md rating table"; else ok; fi
restore docs/ECOSYSTEM.md CHANGELOG.md

# A core release is prepared before the satellites can pin its unpublished
# version. Their main-branch measurements must not make a fresh core row stale.
save CHANGELOG.md docs/ECOSYSTEM.md
perl -0pi -e "s/^## \\[Unreleased\\]\\n/## [Unreleased]\\n\\n## [$CUR] - 2099-01-01\\n/m" CHANGELOG.md
python3 - "${CUR#v}" <<'PY'
import pathlib, re, sys
p = pathlib.Path('docs/ECOSYSTEM.md')
s = p.read_text()
s = re.sub(r'tree \d+\.\d+\.\d+', 'tree 0.0.1', s)
s = re.sub(r'(\| `noyalib` \| crates_io_current \| tree )\d+\.\d+\.\d+',
           lambda m: m[1] + sys.argv[1], s)
p.write_text(s)
PY
if ./scripts/verify-release-versions.sh "$CUR" >/dev/null 2>&1; then ok; else bad "fresh core scorecard row rejected because satellites are older"; fi
# Removing the core row cannot turn a stale table into a passing audit.
python3 - "${CUR#v}" <<'PY'
import pathlib, re, sys
p = pathlib.Path('docs/ECOSYSTEM.md')
s = re.sub(r'tree \d+\.\d+\.\d+', 'tree ' + sys.argv[1], p.read_text())
p.write_text(''.join(line for line in s.splitlines(keepends=True)
                     if not line.startswith('| `noyalib` | crates_io_current |')))
PY
if ./scripts/verify-release-versions.sh "$CUR" >/dev/null 2>&1; then bad "gate accepted a scorecard missing the core row"; else ok; fi
restore docs/ECOSYSTEM.md CHANGELOG.md

# ── check-docs-links ───────────────────────────────────────────────
if ./scripts/check-docs-links.sh >/dev/null 2>&1; then ok; else bad "link gate rejects the clean tree"; fi
echo '[broken](does-not-exist.md)' > docs/__selftest_broken.md
if ./scripts/check-docs-links.sh >/dev/null 2>&1; then bad "link gate missed a broken link"; else ok; fi
rm -f docs/__selftest_broken.md

# ── ci-duration-monitor declared-budget floor ──────────────────────
# The floor arithmetic: max(median, EXPECTED_MIN_BASELINE). Probe the
# awk expression the script uses rather than the network path.
floor=$(awk -v m="500" -v e="725" 'BEGIN {printf "%.1f", (m > e) ? m : e}')
if [ "$floor" = "725.0" ]; then ok; else bad "declared-budget floor arithmetic ($floor)"; fi
floor=$(awk -v m="900" -v e="725" 'BEGIN {printf "%.1f", (m > e) ? m : e}')
if [ "$floor" = "900.0" ]; then ok; else bad "rolling median must win once above the floor ($floor)"; fi

# ── check-documented-commands ──────────────────────────────────────
# The gate reads `git ls-files`, so a fixture must be known to git to be
# seen at all. `git add -N` records intent-to-add without staging
# content; `git reset` on the path undoes it.
cmdfix() { printf '%b' "$1" > docs/__selftest_cmd.md; git add -N docs/__selftest_cmd.md; }
cmdclean() { git reset -q -- docs/__selftest_cmd.md 2>/dev/null; command rm -f docs/__selftest_cmd.md; }
if ./scripts/check-documented-commands.sh >/dev/null 2>&1; then ok; else bad "command gate rejects the clean tree"; fi
# A retired cargo subcommand in a fenced block.
# shellcheck disable=SC2016 # Backticks are literal Markdown fixture text.
cmdfix '# t\n\n```sh\ncargo notarealsubcommand --flag\n```\n'
if ./scripts/check-documented-commands.sh >/dev/null 2>&1; then bad "command gate missed an unknown cargo subcommand"; else ok; fi
# ...and in an inline code span, which is where the real defect lived:
# `cargo xtask pgo-build` sat in a README *paragraph*, so a gate that
# reads only fenced blocks passes while the command cannot run.
# shellcheck disable=SC2016 # Backticks are literal Markdown fixture text.
cmdfix '# t\n\nRun `cargo notarealsubcommand build` to do the thing.\n'
if ./scripts/check-documented-commands.sh >/dev/null 2>&1; then bad "command gate missed an inline-span command"; else ok; fi
# A missing make target and a missing script.
# shellcheck disable=SC2016 # Backticks are literal Markdown fixture text.
cmdfix '# t\n\n```sh\nmake __no_such_target__\n```\n'
if ./scripts/check-documented-commands.sh >/dev/null 2>&1; then bad "command gate missed a missing make target"; else ok; fi
# shellcheck disable=SC2016 # Backticks are literal Markdown fixture text.
cmdfix '# t\n\n```sh\n./scripts/__no_such_script__.sh\n```\n'
if ./scripts/check-documented-commands.sh >/dev/null 2>&1; then bad "command gate missed a missing script"; else ok; fi
# Prose in a comment must NOT be read as a command.
# shellcheck disable=SC2016 # Backticks are literal Markdown fixture text.
cmdfix '# t\n\n```sh\n# cargo will fetch the index first\ncargo build\n```\n'
if ./scripts/check-documented-commands.sh >/dev/null 2>&1; then ok; else bad "command gate read a shell comment as an instruction"; fi
cmdclean

# ── feature-powerset hosted-target contract ───────────────────────
# Integration tests, examples and benches use the documented default
# surface. The isolated library-only sweep lives in ci.yml; omitting
# this baseline makes the weekly all-target sweep compile hosted tests
# as if they were alloc-only consumers and fail before testing a single
# optional feature.
hosted_target_step=$(sed -n \
    '/name: Check hosted targets with each optional feature/,/exclude-features/p' \
    .github/workflows/feature-powerset.yml)
if grep -q -- '--each-feature --features default --all-targets' <<<"$hosted_target_step"; then
    ok
else
    bad "hosted target sweep must retain the default feature baseline"
fi

# ── release artifact cache contract ───────────────────────────────
# `cargo package` creates and removes transient directories below
# target/package while verifying the unpacked crate. Letting rust-cache
# traverse that target tree during post-job cleanup produces ENOENT error
# annotations even when every release step succeeded. The artifact job only
# needs registry and installed-tool caching. Since v0.0.55 it restores
# no cache at all (a restored cache could feed what ships), which meets
# the contract too.
artifact_job=$(sed -n '/^  artifacts:/,/^  reproducible:/p' \
    .github/workflows/release.yml)
artifact_cache=$(grep -A3 'Swatinem/rust-cache@' <<<"$artifact_job" || true)
if [ -z "$artifact_cache" ] || grep -q -- 'cache-targets: false' <<<"$artifact_cache"; then
    ok
else
    bad "release artifact job must not cache its transient target tree"
fi

# ── complexity-baseline ────────────────────────────────────────────
# The gate reads clippy JSON; --from-json feeds it a fixture so the
# contract is tested without a cargo run. Exit codes: 0 agree,
# 1 regression (new or grown), 2 improvement not yet recorded.
CX="$SNAP/cx"; mkdir -p "$CX"
cx_msg() { # lint file fn value ceiling
    printf '{"reason":"compiler-message","message":{"code":{"code":"clippy::%s"},"message":"over (%s/%s)","spans":[{"file_name":"%s","text":[{"text":"fn %s() {"}]}]}}\n' \
        "$1" "$4" "$5" "$2" "$3"
}
{ cx_msg too_many_lines src/a.rs foo 70 60; cx_msg cognitive_complexity src/b.rs bar 20 15; } > "$CX/base.json"
{ cat "$CX/base.json"; cx_msg too_many_lines src/c.rs baz 61 60; } > "$CX/new.json"
{ cx_msg too_many_lines src/a.rs foo 80 60; cx_msg cognitive_complexity src/b.rs bar 20 15; } > "$CX/grew.json"
cx_msg too_many_lines src/a.rs foo 70 60 > "$CX/better.json"
# cx <expected rc> <json> [--update] <description>
cx() {
    local want="$1" json="$2" desc="${*: -1}" got=0
    shift 2
    if [ "${1:-}" = --update ]; then set -- --update; else set --; fi
    ./scripts/complexity-baseline.sh --baseline "$CX/baseline.tsv" --from-json "$json" "$@" >/dev/null 2>&1 || got=$?
    if [ "$got" = "$want" ]; then ok; else bad "complexity: $desc (rc $got, want $want)"; fi
}
cx_entries() { grep -vc '^#' "$CX/baseline.tsv"; }
cx 0 "$CX/base.json" --update "first --update must record the tree"
if [ "$(cx_entries)" = 3 ]; then ok; else bad "complexity: baseline should hold a header and two entries"; fi
cx 0 "$CX/base.json" "unchanged tree must pass"
cx 1 "$CX/new.json" "a new offender must fail with 1"
cx 1 "$CX/grew.json" "a grown offender must fail with 1"
cx 1 "$CX/grew.json" --update "--update must refuse a regression"
cx 2 "$CX/better.json" "an unrecorded improvement must fail with 2"
cx 0 "$CX/better.json" --update "--update must record an improvement"
if [ "$(cx_entries)" = 2 ]; then ok; else bad "complexity: baseline should shrink to a header and one entry"; fi

# ── every gate script is exercised above ───────────────────────────
# Without this, a new `scripts/check-*.sh` joins the release path with
# no self-test and nobody notices — which is how three of the five got
# here. A gate too expensive to self-test says so, in this list, with
# the reason; silence is not an option.
EXEMPT_READ="exercised by its own CI job against the real tree; each run builds cargo projects and takes minutes"
declare -a EXEMPT=("check-readme-examples.sh" "check-install-guides.sh" "check-crates-io-ownership.sh")
for g in scripts/check-*.sh; do
    name="$(basename "$g")"
    if grep -q "scripts/${name}" scripts/tests/run.sh; then
        continue
    fi
    skip=0
    for e in "${EXEMPT[@]}"; do [ "$name" = "$e" ] && skip=1; done
    if [ "$skip" = 1 ]; then
        ok
    else
        bad "$name has no self-test and is not listed as exempt ($EXEMPT_READ)"
    fi
done

# The release-signer gate must accept a listed key and reject an unlisted
# (revoked) key or another principal (ADR-0021).
if gate_out="$(./scripts/test-tag-signature-gate.sh 2>&1)"; then ok; else
    printf '%s\n' "$gate_out" >&2; bad "tag-signature gate self-test"; fi

# Historical evidence must describe real tests at the requested source SHA.
if python3 scripts/tests/test_historical_test_status.py; then ok; else bad "historical test status publisher"; fi
if python3 scripts/tests/test_ecosystem_coverage.py; then ok; else bad "ecosystem coverage measurement"; fi
if python3 scripts/tests/test_lockfile_audit.py; then ok; else bad "all tracked lockfile audit scopes"; fi
if python3 scripts/tests/test_release_lock_versions.py; then ok; else bad "nested lockfile release versions"; fi

echo "gate self-tests: $pass passed, $fail failed"
[ "$fail" = 0 ]
