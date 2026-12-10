# Fake match feed (Python). Multi-arch: linux/amd64 and linux/arm64.
# Build context: repository root.

# 1. Generate the Protobuf bindings with the same protoc version as development.
FROM python:3.12.16-slim-trixie AS proto
ARG PROTOC_VERSION=36.2
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends curl unzip ca-certificates \
    && rm -rf /var/lib/apt/lists/*
RUN case "$TARGETARCH" in amd64) arch=x86_64 ;; arm64) arch=aarch_64 ;; *) echo "unsupported $TARGETARCH"; exit 1 ;; esac \
    && curl -fsSL -o /tmp/protoc.zip \
       "https://github.com/protocolbuffers/protobuf/releases/download/v${PROTOC_VERSION}/protoc-${PROTOC_VERSION}-linux-${arch}.zip" \
    && unzip -q /tmp/protoc.zip -d /opt/protoc
COPY proto /proto
RUN mkdir -p /out && /opt/protoc/bin/protoc -I /proto --python_out=/out --pyi_out=/out /proto/oddsim/v1/*.proto

# 2. Export pinned third-party requirements from the workspace lock file.
FROM python:3.12.16-slim-trixie AS requirements
COPY --from=ghcr.io/astral-sh/uv:0.13.13 /uv /bin/uv
WORKDIR /w
COPY pyproject.toml uv.lock ./
COPY services/feed-simulator/pyproject.toml services/feed-simulator/
COPY libs/python/odds-proto/pyproject.toml libs/python/odds-proto/
COPY libs/python/infra-tools/pyproject.toml libs/python/infra-tools/
COPY quant/pyproject.toml quant/
COPY tools/living-docs/pyproject.toml tools/living-docs/
RUN uv export --frozen --package feed-simulator --no-dev --no-emit-workspace --no-hashes -o /requirements.txt

# 3. Runtime.
FROM python:3.12.16-slim-trixie
ENV PIP_NO_CACHE_DIR=1 PIP_DISABLE_PIP_VERSION_CHECK=1 PYTHONUNBUFFERED=1
COPY --from=requirements /requirements.txt /tmp/requirements.txt
RUN pip install -r /tmp/requirements.txt
WORKDIR /app
COPY libs/python/odds-proto libs/python/odds-proto
COPY --from=proto /out/oddsim/v1 libs/python/odds-proto/src/oddsim/v1
COPY libs/python/infra-tools libs/python/infra-tools
COPY services/feed-simulator services/feed-simulator
RUN pip install --no-deps ./libs/python/odds-proto ./libs/python/infra-tools ./services/feed-simulator \
    && useradd --uid 10001 --no-create-home sim
USER sim
ENTRYPOINT ["odds-sim"]
