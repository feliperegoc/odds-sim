# Distribution API (Rust). Built natively per platform: linux/amd64 and linux/arm64.
# Build context: repository root (needs Cargo.toml, crates/, proto/).
FROM rust:1.100.1-trixie AS build
RUN apt-get update \
    && apt-get install -y --no-install-recommends protobuf-compiler libprotobuf-dev cmake \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
# rust-toolchain.toml is left out on purpose: the image's toolchain is pinned by its tag.
COPY Cargo.toml Cargo.lock rustfmt.toml ./
COPY proto proto
COPY crates crates
COPY services/pricing-engine services/pricing-engine
COPY services/distribution-api services/distribution-api
COPY services/risk-settlement services/risk-settlement
RUN cargo build --release --locked -p distribution-api \
    && cp "$(find target -type f -name distribution-api -perm -u+x | grep /release/ | head -n1)" /distribution-api

FROM debian:trixie-20261123-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --no-create-home api
COPY --from=build /distribution-api /usr/local/bin/distribution-api
USER api
EXPOSE 9200
# Healthy only once the book was loaded from Valkey ("ready": true).
HEALTHCHECK --interval=2s --timeout=2s --retries=30 \
  CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/9200 && printf "GET /health HTTP/1.0\r\n\r\n" >&3 && grep -q "\"ready\":true" <&3'
ENTRYPOINT ["/usr/local/bin/distribution-api"]
