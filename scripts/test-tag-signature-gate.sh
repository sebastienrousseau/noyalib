#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Noyalib
# SPDX-License-Identifier: MIT OR Apache-2.0
#
# Self-test for the release-signer gate in shared-tag-signature.yml.
#
# Extracts the workflow's own "Signature verifies against the pinned
# release key" step with yq and runs it, unchanged, against tags signed
# by throwaway keys in a local bare repository. A copy of the logic
# would prove nothing about the workflow; running the real step does.
#
# Cases (ADR-0021):
#   1. listed key, release principal        -> accepted
#   2. unlisted key (a revoked signer)      -> rejected
#   3. listed key, different principal      -> rejected
#   4. the pinned default list, throwaway   -> rejected
#   5. every pinned default line parses     -> fingerprints printed
#
# Requires: bash, git, ssh-keygen, mikefarah yq v4.
# Usage: scripts/test-tag-signature-gate.sh [path/to/shared-tag-signature.yml]

set -euo pipefail

WORKFLOW="${1:-.github/workflows/shared-tag-signature.yml}"
STEP_NAME="Signature verifies against the pinned release key"
EMAIL="sebastienrousseau@users.noreply.github.com"
TAG="v0.0.0-gate-selftest"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
# Never reach a hardware agent: the throwaway keys are plain files.
export SSH_AUTH_SOCK=

STEP="$TMP/step.sh"
STEP_NAME="$STEP_NAME" yq -e \
  '.jobs.verify.steps[] | select(.name == strenv(STEP_NAME)) | .run' \
  "$WORKFLOW" > "$STEP"
DEFAULT_SIGNERS="$(yq -e \
  '.on.workflow_call.inputs.allowed-signers.default' "$WORKFLOW")"

for name in listed unlisted; do
  ssh-keygen -q -t ed25519 -N '' -C "$name" -f "$TMP/$name"
done
pub() { cut -d' ' -f1,2 "$TMP/$1.pub"; }

# Sign TAG with key $1 as tagger $2 into a fresh bare "origin".
make_origin() {
  local key="$1" tagger="$2" src="$TMP/src" origin="$TMP/origin.git"
  rm -rf "$src" "$origin"
  git init --quiet "$src"
  git -C "$src" -c user.name=selftest -c user.email="$tagger" \
    -c commit.gpgsign=false commit --quiet --allow-empty -m selftest
  git -C "$src" -c user.name=selftest -c user.email="$tagger" \
    -c gpg.format=ssh -c user.signingkey="$TMP/$key" \
    tag -s "$TAG" -m selftest
  git clone --quiet --bare "$src" "$origin"
}

# Run the extracted step; return its exit status.
run_step() {
  local signers="$1" runner="$TMP/runner"
  rm -rf "$runner" && mkdir -p "$runner"
  ALLOWED_SIGNERS="$signers" TAGGER_EMAIL="$EMAIL" \
    RUNNER_TEMP="$runner" GITHUB_SERVER_URL="file://$TMP" \
    GITHUB_REPOSITORY=origin GITHUB_REF_NAME="$TAG" \
    bash "$STEP" > "$TMP/out" 2>&1
}

FAIL=0
expect() {
  local want="$1" label="$2" got=0
  shift 2
  run_step "$@" || got=$?
  if { [ "$want" = pass ] && [ "$got" -eq 0 ]; } ||
     { [ "$want" = fail ] && [ "$got" -ne 0 ]; }; then
    echo "ok    $label"
  else
    echo "FAIL  $label (wanted $want, exit $got)"
    sed 's/^/      /' "$TMP/out"
    FAIL=1
  fi
}

LISTED="$EMAIL namespaces=\"git\" $(pub listed)"

make_origin listed "$EMAIL"
expect pass "listed key, release principal" "$LISTED"

make_origin unlisted "$EMAIL"
expect fail "unlisted (revoked) key" "$LISTED"
expect fail "pinned default list rejects a throwaway key" "$DEFAULT_SIGNERS"

make_origin listed "someone-else@example.com"
expect fail "listed key, different principal" \
  "someone-else@example.com namespaces=\"git\" $(pub listed)"

# Every pinned line must be a well-formed key for the release principal.
n=0
while IFS= read -r line; do
  [ -n "$line" ] || continue
  n=$((n + 1))
  case "$line" in
    "$EMAIL namespaces=\"git\" "*) ;;
    *) echo "FAIL  pinned line $n: unexpected principal or options"; FAIL=1 ;;
  esac
  key="${line#"$EMAIL namespaces=\"git\" "}"
  if fp="$(ssh-keygen -lf - <<<"$key" 2>/dev/null)"; then
    echo "ok    pinned line $n: $fp"
  else
    echo "FAIL  pinned line $n: not a parseable public key"
    FAIL=1
  fi
done <<<"$DEFAULT_SIGNERS"

exit "$FAIL"
