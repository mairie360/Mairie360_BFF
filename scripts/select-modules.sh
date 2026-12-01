#!/usr/bin/env bash
# Sourced by security_test.sh and performance_test.sh: both stacks test the BFF module by module
# (scripts/test-modules.mjs), and only the modules a change calls for.
#
#   TEST_KIND      `zap` or `k6`, set by the calling script: each test has files of its own.
#   TEST_MODULES   comma list of modules, or `all`. Empty: the modules changed since TEST_BASE_REF.
#   TEST_BASE_REF  commit the changes are counted from. Empty: the last release tag reachable from HEAD.
#
# Every module is tested when the base is unknown (no tag yet, a shallow clone that cannot be deepened) or when a
# shared file changed (the app, the registry, the image, the seeds, the stacks themselves). Sets MODULES (space
# separated, possibly empty: nothing a test observes changed) and SPEC_DIR (the contract cut per module).

SPEC_DIR="$(mktemp -d)" || exit 1
node scripts/test-modules.mjs split "$SPEC_DIR" || exit 1
chmod -R a+rX "$SPEC_DIR" # read by the test container users

ALL_MODULES="$(node scripts/test-modules.mjs list | tr '\n' ' ')"
if [ "${TEST_MODULES:-}" = "all" ]; then
  MODULES="$ALL_MODULES"
elif [ -n "${TEST_MODULES:-}" ]; then
  MODULES="$(printf '%s' "$TEST_MODULES" | tr ',' ' ')"
else
  BASE_REF="${TEST_BASE_REF:-}"
  if [ -z "$BASE_REF" ]; then
    # The promotion checks one commit out: fetch the tags and the history a diff needs, when the remote allows it.
    git fetch --quiet --tags --unshallow origin 2>/dev/null || git fetch --quiet --tags origin 2>/dev/null || true
    BASE_REF="$(git describe --tags --abbrev=0 HEAD 2>/dev/null || true)"
  fi
  # Captured first: in a pipeline a failing `node` (unknown ref) would be hidden by `tr`, and no module would be tested.
  if [ -n "$BASE_REF" ] && CHANGED="$(node scripts/test-modules.mjs changed "$BASE_REF" "${TEST_KIND:?TEST_KIND is zap or k6}" 2>/dev/null)"; then
    MODULES="$(printf '%s' "$CHANGED" | tr '\n' ' ')"
    echo "==> Modules changed since $BASE_REF: ${MODULES:-none}"
  else
    echo "==> No base to compare with: every module is tested."
    MODULES="$ALL_MODULES"
  fi
fi
for module in $MODULES; do
  [ -f "$SPEC_DIR/$module.json" ] || { echo "Unknown module '$module': $ALL_MODULES"; exit 1; }
done
echo "==> Modules to test: ${MODULES:-none}"
