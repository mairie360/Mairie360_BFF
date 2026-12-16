#!/usr/bin/env bash

# Runs the Postman collection committed under tests/postman/ with newman against the BFF on its
# isolated stack (docker-compose-integration.yml, MAIR-262): published upstream API images, seeded
# database, fake Resend. The exit code of the `newman` service is the exit code of this script, so
# the promote-staging job fails on the first failing request (`--bail`). No Postman account is needed.
#
# The BFF under test is the image named by IMAGE_REF. CI sets it to the published
# ghcr.io/mairie360/bff-mairie360:dev-<sha> image (the one promoted to staging and prod); when it is empty
# (local usage) the image is built from development.Dockerfile as bff-mairie360:local.

COMPOSE_FILE="docker-compose-integration.yml"
SERVICE_NAME="newman"
REPORT_DIR="newman-reports"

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
# The seeded accounts have no known password and the Postman sandbox cannot sign EdDSA: their JWTs
# are signed here and passed with --env-var (the Admin, user 1; the agent, user 2 and the mayor, user 3 of init-test.sql;
# a token claiming Core's kid but signed with another key, which the BFF must refuse).
JWT_ADMIN="$ADMIN_JWT"
JWT_AGENT="$(sign_jwt 2 user 3600)" || exit 1
JWT_MAIRE="$(sign_jwt 3 maire 3600)" || exit 1
JWT_FORGED="$(sign_jwt 1 admin 3600 "$(openssl genpkey -algorithm ed25519 2>/dev/null)")" || exit 1
# Role spellings of the project module: a custom role named like the administrator (never one), and a custom role.
JWT_ADMINISTRATEUR="$(sign_jwt 1 Administrateur 3600)" || exit 1
JWT_CUSTOM_ROLE="$(sign_jwt 1 Stagiaire 3600)" || exit 1
# The Responsable of the calendar journeys (user 5 of init-test.sql).
JWT_RESPONSABLE="$(sign_jwt 5 responsable 3600)" || exit 1
# The contact of the messaging journeys and the outsider of the WebSocket journey (user 6 of init-test.sql).
JWT_THIRD="$(sign_jwt 6 user 3600)" || exit 1
export JWT_ADMIN JWT_AGENT JWT_MAIRE JWT_FORGED JWT_ADMINISTRATEUR JWT_CUSTOM_ROLE JWT_RESPONSABLE JWT_THIRD

# The newman container (non-root) writes its junit report here; the CI job publishes it.
rm -rf "$REPORT_DIR" && mkdir -p "$REPORT_DIR" && chmod a+rwx "$REPORT_DIR"

echo "==> [1/4] Starting the stack and the newman collection..."
# Fresh volumes on every run: a volume left by a previous run would hand the stack its rows instead
# of the seed under test.
docker compose -f "$COMPOSE_FILE" down -v --remove-orphans > /dev/null 2>&1
# A failed dependency (seeder, migration, upstream readiness) leaves the test container created but
# never started, and `docker compose wait` then reports its exit code as 0: fail here instead.
if ! docker compose -f "$COMPOSE_FILE" up -d; then
  echo "==> The stack did not start: a dependency failed. Logs:"
  docker compose -f "$COMPOSE_FILE" logs --tail 80
  docker compose -f "$COMPOSE_FILE" down -v
  exit 1
fi

echo "==> [2/4] Waiting for the newman collection to finish..."
docker compose -f "$COMPOSE_FILE" wait "$SERVICE_NAME"
EXIT_CODE=$?

echo "==> [3/4] Report (logs)..."
docker compose -f "$COMPOSE_FILE" logs "$SERVICE_NAME"

# Passkey journey with a software authenticator (newman cannot sign a WebAuthn answer), only when newman passed.
# newman cannot open a WebSocket either: the journey over GET /ws (frames relayed from Message API, ACL, eviction).
if [ "$EXIT_CODE" -eq 0 ]; then
  echo "==> [3/4] WebSocket journey..."
  docker compose -f "$COMPOSE_FILE" --profile journey run --rm ws-journey
  EXIT_CODE=$?
fi

if [ "$EXIT_CODE" -eq 0 ]; then
  echo "==> [3/4] Passkey journey..."
  docker compose -f "$COMPOSE_FILE" --profile journey run --rm passkey-journey
  EXIT_CODE=$?
fi

echo "==> [4/4] Removing the containers..."
docker compose -f "$COMPOSE_FILE" --profile journey down -v --remove-orphans

echo "----------------------------------------"
echo "Final exit code: $EXIT_CODE"
echo "----------------------------------------"

exit $EXIT_CODE
