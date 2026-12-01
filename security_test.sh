#!/usr/bin/env bash

COMPOSE_FILE="docker-compose-security.yml"
SERVICE_NAME="security-scan"

# The CI exports IMAGE_REF (the image published by release-dev). Locally, build
# the BFF under test from development.Dockerfile and point the stack at it.
if [ -z "${IMAGE_REF:-}" ]; then
  echo "==> [0/4] Building bff-mairie360:local from development.Dockerfile..."
  docker build -f development.Dockerfile -t bff-mairie360:local \
    --secret id=npmrc,src=.npmrc \
    --secret id=node_auth_token,env=NODE_AUTH_TOKEN \
    . || exit 1
  export IMAGE_REF="bff-mairie360:local"
fi
echo "==> BFF under test: $IMAGE_REF"

# Fresh Ed25519 key pair for this run (MAIR-428, MAIR-680): Core signs the session JWTs with it, the
# BFF only gets the public key; ADMIN_JWT (sub=1, 4 hours) is signed like Core signs it. Nothing is
# committed.
# shellcheck source=stack_secrets.sh
source ./stack_secrets.sh || exit 1

# Shared CI test files (OpenAPI coverage gate: ZAP hook and k6 coverage module). CI checks
# mairie360/CICD out as cicd-repo/; locally it is cloned once at the cicd_version pinned in
# .github/workflows/cicd.yml (override with CICD_VERSION, e.g. a branch not released yet).
CICD_DIR="cicd-repo"
if [ ! -f "$CICD_DIR/tests/k6/coverage.js" ]; then
  CICD_VERSION="${CICD_VERSION:-$(sed -n 's/^[[:space:]]*cicd_version:[[:space:]]*\([^[:space:]#]*\).*/\1/p' .github/workflows/cicd.yml | head -n 1)}"
  echo "==> Fetching mairie360/CICD $CICD_VERSION into $CICD_DIR/..."
  rm -rf "$CICD_DIR"
  git clone --quiet --depth 1 --branch "$CICD_VERSION" https://github.com/mairie360/CICD "$CICD_DIR" || exit 1
fi

# The scan runs module by module (scripts/test-modules.mjs): one scan over the whole contract keeps every request of
# 161 operations in memory and outgrows the CI runner. Each module gets a fresh stack, so a scan never reads the rows
# another one deleted. TEST_MODULES / TEST_BASE_REF choose the modules (scripts/select-modules.sh).
# shellcheck source=scripts/select-modules.sh
TEST_KIND=zap source ./scripts/select-modules.sh
trap 'rm -rf "$SPEC_DIR"' EXIT
if [ -z "${MODULES// /}" ]; then
  echo "==> No module to scan: nothing a scan observes changed since the base."
  exit 0
fi

EXIT_CODE=0
FAILED=""
for module in $MODULES; do
  export ZAP_SPEC_FILE="$SPEC_DIR/$module.json"
  echo "==> [$module 1/4] Starting the stack and the ZAP scan..."
  # Fresh volumes on every scan (MAIR-474): a volume left by a previous one would hand the stack its
  # rows (rows the scan deleted, a previous seed) instead of the seed under test.
  docker compose -f "$COMPOSE_FILE" down -v --remove-orphans > /dev/null 2>&1
  # A failed dependency (seeder, migration, upstream readiness) leaves the test container created but
  # never started, and `docker compose wait` then reports its exit code as 0: fail here instead (MAIR-474).
  if ! docker compose -f "$COMPOSE_FILE" up -d; then
      echo "==> The stack did not start: a dependency failed. Logs:"
      docker compose -f "$COMPOSE_FILE" logs --tail 80
      docker compose -f "$COMPOSE_FILE" down -v
      exit 1
  fi

  echo "==> [$module 2/4] Waiting for the end of the security scan..."
  docker compose -f "$COMPOSE_FILE" wait "$SERVICE_NAME"
  MODULE_CODE=$?

  echo "==> [$module 3/4] Printing the report (logs)..."
  docker compose -f "$COMPOSE_FILE" logs "$SERVICE_NAME"

  echo "==> [$module 4/4] Removing the containers..."
  docker compose -f "$COMPOSE_FILE" down -v

  echo "==> Module $module: exit code $MODULE_CODE"
  if [ "$MODULE_CODE" -ne 0 ]; then
    EXIT_CODE=$MODULE_CODE
    FAILED="$FAILED $module"
  fi
done

[ -n "$FAILED" ] && echo "==> Modules whose scan failed:$FAILED"
echo "----------------------------------------"
echo "Final exit code: $EXIT_CODE"
echo "----------------------------------------"

exit $EXIT_CODE
