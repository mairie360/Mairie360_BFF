# Production image of bff-mairie360 (Rust, actix-web). Images are pinned by digest (Renovate bumps tag and digest
# together). The binary is linked against musl so the runtime is a plain Alpine with curl, which the healthchecks of
# the compose stacks run (`curl -f http://localhost:4000/health`).
FROM rust:1.100-alpine3.23@sha256:d8509021177bfdf8037cbcbfbbf18e7e99e4f0664e5a1ac66833c35fee7ac74a AS builder

# curl: the build script of utoipa-swagger-ui downloads the Swagger UI assets.
RUN apk add --no-cache musl-dev git curl

WORKDIR /usr/src/app

# --- Dependency cache: rebuilt only when Cargo.toml or Cargo.lock change. `--locked` builds the reviewed lock file.
COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
RUN mkdir src && echo "fn main() {}" > src/main.rs && touch src/lib.rs \
    && cargo build --release --locked --bin bff-mairie360 \
    && rm -rf src

COPY src src
COPY contracts contracts
# Make sure cargo rebuilds the crate instead of keeping the placeholder built above.
RUN touch src/main.rs src/lib.rs && cargo build --release --locked --bin bff-mairie360

# --- Runtime: non-root, read-only binary.
FROM alpine:3.25@sha256:69447917796609cfd4bc55d0e4989e311549510ca3c5ee4eb768e25dce5f78bc
# `apk upgrade` pulls the security fixes the pinned base image does not carry yet (busybox, OpenSSL), so the
# image passes the Trivy gate of release-dev without waiting for Alpine to republish the tag.
RUN apk upgrade --no-cache && apk add --no-cache curl && adduser -D -H -u 10001 bff
COPY --from=builder /usr/src/app/target/release/bff-mairie360 /usr/local/bin/bff-mairie360
USER 10001:10001
EXPOSE 4000
# actix-web handles SIGTERM itself as PID 1: it stops accepting, drains for at most 10 s (SHUTDOWN_TIMEOUT_SECS)
# and exits.
CMD ["/usr/local/bin/bff-mairie360"]
