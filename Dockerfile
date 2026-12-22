# Production image of bff-mairie360 (Rust, actix-web). Images are pinned by digest (Renovate bumps tag and digest
# together). The binary is linked against musl so the runtime is a plain Alpine with curl, which the healthchecks of
# the compose stacks run (`curl -f http://localhost:4000/health`).
FROM rust:1.100-alpine3.23@sha256:3157e5819a3f58357087727fe303b55d8a135258d965fc99ad6060f33dd870c3 AS builder

# curl: the build script of utoipa-swagger-ui downloads the Swagger UI assets.
RUN apk add --no-cache musl-dev git curl

WORKDIR /usr/src/app

# --- Dependency cache: rebuilt only when Cargo.toml or Cargo.lock change. `--locked` builds the reviewed lock file.
# MAIR-1490: when `Cargo.lock` changes, this layer is built again, but from the `target/` of the
# previous build, kept in the BuildKit cache mount `/cargo-target-cache` (restored by mairie360/CICD
# `docker-release` on the CI runner): only the crates whose version changed are compiled again. The
# mount is not part of the layer, so `target/` is copied in from it, built in place (same path, so
# cargo's fingerprints still match) and copied back. The layer still holds the whole `target/`, as
# before: a code change alone reuses it without touching the mount. An empty mount (a builder that
# never built this image) builds every dependency, as before. Above 4 GiB (stale versions add up
# from one bump to the next) the mount is emptied, so the cache saved by the CI stays small.
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
RUN --mount=type=cache,id=bff-mairie360-target,target=/cargo-target-cache,sharing=locked \
    mkdir src && echo "fn main() {}" > src/main.rs && touch src/lib.rs \
    && mkdir -p target && cp -a /cargo-target-cache/. target/ \
    && cargo build --release --locked --bin bff-mairie360 \
    && rm -rf src \
    && find /cargo-target-cache -mindepth 1 -delete \
    && if [ "$(du -sm target | cut -f1)" -le 4096 ]; then cp -a target/. /cargo-target-cache/; fi

COPY src src
COPY contracts contracts
# Make sure cargo rebuilds the crate instead of keeping the placeholder built above.
RUN touch src/main.rs src/lib.rs && cargo build --release --locked --bin bff-mairie360

# --- Runtime: non-root, read-only binary.
FROM alpine:3.25@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e
# `apk upgrade` pulls the security fixes the pinned base image does not carry yet (busybox, OpenSSL), so the
# image passes the Trivy gate of release-dev without waiting for Alpine to republish the tag.
# The layer is cached by the text of the command: when the Trivy gate reports a fix that Alpine has published
# since the layer was built (busybox r10 stayed in the cache while r13 was out, MAIR-1399), change this command
# (e.g. `--available`) to rebuild it.
RUN apk upgrade --no-cache --available && apk add --no-cache curl && adduser -D -H -u 10001 bff
COPY --from=builder /usr/src/app/target/release/bff-mairie360 /usr/local/bin/bff-mairie360
USER 10001:10001
EXPOSE 4000
# actix-web handles SIGTERM itself as PID 1: it stops accepting, drains for at most 10 s (SHUTDOWN_TIMEOUT_SECS)
# and exits.
CMD ["/usr/local/bin/bff-mairie360"]
