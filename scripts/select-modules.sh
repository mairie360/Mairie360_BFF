#!/usr/bin/env bash
# Sourced by security_test.sh and performance_test.sh: both stacks test the BFF module by module
# (scripts/test-modules.mjs), and only the modules a change calls for.
#
#   TEST_KIND      `zap` or `k6`, set by the calling script: each test has files of its own.
#   TEST_MODULES   comma or space separated list of modules, or `all`. Empty: the modules changed since TEST_BASE_REF.
#                  The promotion runs one job per module (MAIR-1406): it sets one module, listed by
#                  scripts/test-modules.sh, and that run cuts its own contract and brings up its own stack.
#   TEST_BASE_REF  commit the changes are counted from. Empty: the last release tag reachable from HEAD.
#
# The choice itself is select_test_modules (scripts/module-selection.sh), shared with scripts/test-modules.sh so that
# the promotion lists exactly the modules a run would test. Sets MODULES (space separated, possibly empty: nothing a
# test observes changed) and SPEC_DIR (the contract cut per module, removed by the caller's EXIT trap).

# shellcheck source=scripts/module-selection.sh
source ./scripts/module-selection.sh || exit 1
select_test_modules || exit 1

SPEC_DIR="$(mktemp -d)" || exit 1
node scripts/test-modules.mjs split "$SPEC_DIR" || { rm -rf "$SPEC_DIR"; exit 1; }
chmod -R a+rX "$SPEC_DIR" # read by the test container users
for module in $MODULES; do
  [ -f "$SPEC_DIR/$module.json" ] || { echo "No contract cut for module '$module'"; rm -rf "$SPEC_DIR"; exit 1; }
done
echo "==> Modules to test: ${MODULES:-none}"
