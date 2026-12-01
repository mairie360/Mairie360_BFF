#!/usr/bin/env bash

COMPOSE_FILE="docker-compose-performance.yml"
SERVICE_NAME="k6-perf-test"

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
# Tokens of every caller of load-test.js (k6 cannot sign Ed25519): the Admin (1), the user 2 of
# init-test.sql and the agents of init-perf.sql. Keep the ranges in step with AGENTS in load-test.js and perf/project.js.
# In a private directory (mode 700): the file stays readable by the k6 container user through its bind
# mount, never by the other users of the host (MAIR-680).
JWT_TOKENS_DIR="$(mktemp -d)" || exit 1
# Removed on any exit from here on (the full trap below also removes the CPU-set file).
trap 'rm -rf "$JWT_TOKENS_DIR"' EXIT
JWT_TOKENS_FILE="$JWT_TOKENS_DIR/tokens.json"
export JWT_TOKENS_FILE
echo "==> Signing the k6 callers' tokens..."
sign_jwt_file "$JWT_TOKENS_FILE" user 14400 1 2 $(seq 500001 510000) || exit 1
# Project module (perf/project.js): its agents as `User` and its Responsables as `Responsable` (the BFF trusts
# the role claim), merged into the same file.
PROJECT_TOKENS_FILE="$JWT_TOKENS_DIR/project.json"
MANAGER_TOKENS_FILE="$JWT_TOKENS_DIR/managers.json"
sign_jwt_file "$PROJECT_TOKENS_FILE" User 14400 $(seq 100001 102000) || exit 1
sign_jwt_file "$MANAGER_TOKENS_FILE" Responsable 14400 $(seq 103001 103100) || exit 1
# Calendar module (perf/calendar.js): its agents, and the Responsable of init-test.sql (user 5).
CALENDAR_TOKENS_FILE="$JWT_TOKENS_DIR/calendar.json"
RESPONSABLE_TOKENS_FILE="$JWT_TOKENS_DIR/responsable.json"
sign_jwt_file "$CALENDAR_TOKENS_FILE" user 14400 $(seq 300001 302000) || exit 1
sign_jwt_file "$RESPONSABLE_TOKENS_FILE" responsable 14400 5 || exit 1
# Messaging module (perf/message.js): its agents, the listeners of the WebSocket scenario among them.
MESSAGE_TOKENS_FILE="$JWT_TOKENS_DIR/message.json"
sign_jwt_file "$MESSAGE_TOKENS_FILE" user 14400 $(seq 400001 402000) || exit 1
# E-learning module (perf/elearning.js): its learners.
ELEARNING_TOKENS_FILE="$JWT_TOKENS_DIR/elearning.json"
sign_jwt_file "$ELEARNING_TOKENS_FILE" user 14400 $(seq 200001 202000) || exit 1
node -e 'const fs = require("node:fs"); const [all, ...more] = process.argv.slice(1);
fs.writeFileSync(all, `${JSON.stringify(Object.assign({}, ...[all, ...more].map((file) => JSON.parse(fs.readFileSync(file)))))}\n`);' \
    "$JWT_TOKENS_FILE" "$PROJECT_TOKENS_FILE" "$MANAGER_TOKENS_FILE" "$CALENDAR_TOKENS_FILE" "$RESPONSABLE_TOKENS_FILE" "$MESSAGE_TOKENS_FILE" "$ELEARNING_TOKENS_FILE" || exit 1
chmod 644 "$JWT_TOKENS_FILE" # read by the k6 container user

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

# The load test runs module by module (scripts/test-modules.mjs, K6_MODULE of load-test.js): one run over the whole
# BFF held the scenarios and the callers of seven modules at once and outgrew the CI runner. TEST_MODULES /
# TEST_BASE_REF choose the modules (scripts/select-modules.sh). One stack serves them all: every `crud` iteration
# removes what it created, and booting the volume seed once per module would cost more than the tests.
# shellcheck source=scripts/select-modules.sh
TEST_KIND=k6 source ./scripts/select-modules.sh
trap 'rm -rf "$JWT_TOKENS_DIR" "$SPEC_DIR"' EXIT
if [ -z "${MODULES// /}" ]; then
  echo "==> No module to test: nothing a load test observes changed since the base."
  exit 0
fi
# The k6 service needs a contract file for the compose file to be read at all (the CPU pinning below lists its
# services); each run mounts its module's.
export K6_SPEC_FILE="$SPEC_DIR/${MODULES%% *}.json"

# Same CPUs as the CI runner (MAIR-474): ubuntu-latest gives 4 vCPU to the API, Postgres, Redis
# and k6 together. Every service of the stack is pinned to the first min(PERF_CPUS, nproc) CPUs
# (PERF_CPUS defaults to 4), so a local run measures what CI will; on the runner it changes nothing.
PERF_CPUS="${PERF_CPUS:-4}"
CPUS=$(nproc)
[ "$CPUS" -gt "$PERF_CPUS" ] && CPUS="$PERF_CPUS"
CPUSET_FILE="$(mktemp --suffix=.yml)"
trap 'rm -f "$CPUSET_FILE"; rm -rf "$JWT_TOKENS_DIR" "$SPEC_DIR"' EXIT
{
    echo "services:"
    for service in $(docker compose -f "$COMPOSE_FILE" config --services); do
        printf '  %s:\n    cpuset: "0-%d"\n' "$service" "$((CPUS - 1))"
    done
} > "$CPUSET_FILE"
echo "==> Stack pinned to $CPUS CPUs (PERF_CPUS=$PERF_CPUS)"

echo "==> [1/4] Starting the stack..."
# Fresh volumes on every run (MAIR-474): a volume left by a previous run would hand the stack its
# rows (rows the scan deleted, a previous seed) instead of the seed under test.
docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" down -v --remove-orphans > /dev/null 2>&1
# Everything but k6 (the BFF pulls its dependencies up): a failed dependency (seeder, migration, upstream
# readiness) fails here (MAIR-474).
if ! docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" up -d bff-mairie360; then
    echo "==> The stack did not start: a dependency failed. Logs:"
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" logs --tail 80
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" down -v
    exit 1
fi
# `up -d` returns once the BFF container started, and `run --no-deps` below ignores the `service_healthy` condition of
# k6: wait here, bounded, so the first module does not hit a server that is still starting.
BFF_HEALTH=""
for _ in $(seq 1 90); do
    BFF_HEALTH="$(docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" ps --format '{{.Health}}' bff-mairie360 2>/dev/null)"
    [ "$BFF_HEALTH" = "healthy" ] && break
    sleep 2
done
if [ "$BFF_HEALTH" != "healthy" ]; then
    echo "==> The BFF did not become healthy in 180 s. Logs:"
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" logs --tail 80 bff-mairie360
    docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" down -v
    exit 1
fi

EXIT_CODE=0
FAILED=""
for module in $MODULES; do
  echo "==> [2/4] k6 on the $module module..."
  export K6_SPEC_FILE="$SPEC_DIR/$module.json"
  docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" run --rm --no-deps -e "K6_MODULE=$module" "$SERVICE_NAME"
  MODULE_CODE=$?
  echo "==> Module $module: exit code $MODULE_CODE"
  if [ "$MODULE_CODE" -ne 0 ]; then
    EXIT_CODE=$MODULE_CODE
    FAILED="$FAILED $module"
  fi
done
[ -n "$FAILED" ] && echo "==> Modules whose load test failed:$FAILED"

echo "==> [4/4] Removing the containers..."
docker compose -f "$COMPOSE_FILE" -f "$CPUSET_FILE" down -v

echo "----------------------------------------"
echo "Final exit code: $EXIT_CODE"
echo "----------------------------------------"

exit $EXIT_CODE
