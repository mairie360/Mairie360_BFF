# Image of the local stacks: integration_test.sh, security_test.sh and performance_test.sh build it as
# bff-mairie360:local when IMAGE_REF is empty, and docker-compose.yml rebuilds it when src/ changes. Same build as the
# production `Dockerfile` (release profile: the k6 stack measures the real binary).
FROM rust:1.100-alpine3.23@sha256:d8509021177bfdf8037cbcbfbbf18e7e99e4f0664e5a1ac66833c35fee7ac74a AS builder

# curl: the build script of utoipa-swagger-ui downloads the Swagger UI assets.
RUN apk add --no-cache musl-dev git curl

WORKDIR /usr/src/app

COPY Cargo.toml Cargo.lock ./
COPY .cargo .cargo
RUN mkdir src && echo "fn main() {}" > src/main.rs && touch src/lib.rs \
    && cargo build --release --locked --bin bff-mairie360 \
    && rm -rf src

COPY src src
COPY contracts contracts
RUN touch src/main.rs src/lib.rs && cargo build --release --locked --bin bff-mairie360

FROM alpine:3.23@sha256:469c9ea410b9215eaee7976ba6c0639039b444be8e5d638f7abbada189971eb2
RUN apk add --no-cache curl && adduser -D -H -u 10001 bff
COPY --from=builder /usr/src/app/target/release/bff-mairie360 /usr/local/bin/bff-mairie360
USER 10001:10001
EXPOSE 4000
CMD ["/usr/local/bin/bff-mairie360"]
