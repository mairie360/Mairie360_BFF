#!/usr/bin/env bash
# Sourced by scripts/select-modules.sh (security_test.sh, performance_test.sh) and scripts/test-modules.sh (the module
# list of the promotion's ZAP and k6 matrix, MAIR-1406): the one place that says which modules a run tests. It only
# reads (git, `node scripts/test-modules.mjs list|changed`, node builtins only: no node_modules), writes no file and
# prints its diagnostics on stderr.
#
#   TEST_KIND      `zap` or `k6`: each test has files of its own.
#   TEST_MODULES   comma or space separated list of modules, or `all`. Empty: the modules changed since TEST_BASE_REF.
#   TEST_BASE_REF  commit the changes are counted from. Empty: the last release tag reachable from HEAD.
#
# Every module is tested when the base is unknown (no tag yet, a shallow clone that cannot be deepened) or when a
# shared file changed (the app, the registry, the image, the seeds, the stacks themselves).
#
# select_test_modules sets ALL_MODULES and MODULES (space separated, possibly empty: nothing a test observes changed)
# and returns 1 on an unknown test kind or module.
select_test_modules() {
  case "${TEST_KIND:-}" in
    zap | k6) ;;
    *) echo "TEST_KIND must be zap or k6, not '${TEST_KIND:-}'" >&2; return 1 ;;
  esac
  # Captured before `tr`: in a pipeline a failing `node` would be hidden, leaving an empty list that skips the gates.
  local listed
  listed="$(node scripts/test-modules.mjs list)" || return 1
  ALL_MODULES="$(printf '%s' "$listed" | tr '\n' ' ')"
  ALL_MODULES="${ALL_MODULES% }"
  if [ -z "$ALL_MODULES" ]; then
    echo "scripts/test-modules.mjs listed no module" >&2
    return 1
  fi
  local requested
  # `xargs` fails on an unmatched quote after printing what came before it: refuse the list instead of half of it.
  requested="$(printf '%s' "${TEST_MODULES:-}" | tr ',' ' ' | xargs)" || return 1
  if [ "$requested" = "all" ]; then
    MODULES="$ALL_MODULES"
  elif [ -n "$requested" ]; then
    MODULES="$requested"
  else
    local base_ref="${TEST_BASE_REF:-}" changed
    if [ -z "$base_ref" ]; then
      # The promotion checks one commit out: fetch the tags and the history a diff needs, when the remote allows it.
      git fetch --quiet --tags --unshallow origin 2>/dev/null || git fetch --quiet --tags origin 2>/dev/null || true
      # `HEAD^`: a commit that carries a release tag itself (a re-promoted release) is compared with the release
      # before it, never with itself, which would select nothing and skip the gates.
      base_ref="$(git describe --tags --abbrev=0 HEAD^ 2>/dev/null || true)"
    fi
    # Captured first: in a pipeline a failing `node` (unknown ref) would be hidden by `tr`, and no module would be tested.
    if [ -n "$base_ref" ] && changed="$(node scripts/test-modules.mjs changed "$base_ref" "$TEST_KIND" 2>/dev/null)"; then
      MODULES="$(printf '%s' "$changed" | tr '\n' ' ' | xargs)"
      echo "==> Modules changed since $base_ref: ${MODULES:-none}" >&2
    else
      echo "==> No base to compare with: every module is tested." >&2
      MODULES="$ALL_MODULES"
    fi
  fi
  local module
  for module in $MODULES; do
    case " $ALL_MODULES " in
      *" $module "*) ;;
      *) echo "Unknown module '$module': $ALL_MODULES" >&2; return 1 ;;
    esac
  done
  echo "==> Modules to test ($TEST_KIND): ${MODULES:-none}" >&2
}
