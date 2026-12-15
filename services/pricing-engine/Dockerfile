# Pricing engine (Rust). Built natively per platform: linux/amd64 and linux/arm64.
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
RUN cargo build --release --locked -p pricing-engine \
    && cp "$(find target -type f -name pricing-engine -perm -u+x | grep /release/ | head -n1)" /pricing-engine

FROM debian:trixie-20261123-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --no-create-home engine
COPY --from=build /pricing-engine /usr/local/bin/pricing-engine
USER engine
EXPOSE 9100
HEALTHCHECK --interval=3s --timeout=2s --retries=20 \
  CMD bash -c 'exec 3<>/dev/tcp/127.0.0.1/9100'
ENTRYPOINT ["/usr/local/bin/pricing-engine"]
