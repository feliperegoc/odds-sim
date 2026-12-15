# odds-sim — single entry point for every workflow.
# Run `make help` to list targets.

SHELL := /bin/bash
.DEFAULT_GOAL := help

# rustup from Homebrew is keg-only; make sure cargo is reachable.
# GNU Make 3.81 (macOS default) looks up commands with its original PATH,
# so cargo is also resolved to an absolute path.
export PATH := /opt/homebrew/opt/rustup/bin:$(HOME)/.cargo/bin:$(PATH)
CARGO ?= $(firstword $(wildcard /opt/homebrew/opt/rustup/bin/cargo $(HOME)/.cargo/bin/cargo) cargo)

COMPOSE ?= docker compose
SCENARIO ?=
# Compose profiles started by `make up` (empty for core only, e.g. in CI).
PROFILES ?= obs
PROFILE_FLAGS := $(foreach p,$(PROFILES),--profile $(p))
UP_TIMEOUT ?= 120
BUF_BASE_REF ?= main
MATCHES ?= 10
SPEED ?= 10
SEED ?= 42
MINUTES ?=
SEASONS ?= 30
HISTORY_SEED ?= 2024

.PHONY: help doctor setup lint fmt test test-py test-rs test-ts test-all \
        proto proto-lint proto-breaking up down ps migrate-up migrate-down risk-up \
        test-infra test-slow test-parity typecheck docs docs-check check-images history bench-latency engine-up api-up openapi e2e bench load report sim train

help: ## List available targets
	@grep -E '^[a-zA-Z0-9_-]+:.*?## ' $(MAKEFILE_LIST) | \
	  awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-15s\033[0m %s\n", $$1, $$2}'

doctor: ## Check required tools, versions and machine specs
	@./scripts/doctor.sh

setup: ## Install all dependencies and git hooks
	buf generate
	uv sync
	pnpm install --frozen-lockfile
	$(CARGO) fetch
	pre-commit install

# ---------------------------------------------------------------- quality
lint: proto-lint docs-check ## Run every linter (buf, ruff, black, mypy, clippy, rustfmt, prettier, tsc)
	uv run ruff check .
	uv run black --check .
	uv run mypy
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings
	pnpm lint

fmt: ## Auto-format all code
	uv run ruff check --fix .
	uv run black .
	$(CARGO) fmt --all
	pnpm format

# ---------------------------------------------------------------- tests
test: test-py test-rs test-ts test-parity ## Fast tests (unit, property, parity)

test-py:
	uv run pytest -m "not integration and not slow and not parity"

test-parity: ## Rust pricing core against the Python reference on 10,000 states
	uv run pytest quant/tests/test_parity.py -m parity -s -q

test-slow: ## Slow tests (statistical checks over 10,000 matches)
	uv run pytest -m "slow and not integration"

test-rs:
	$(CARGO) test --workspace

test-ts:
	pnpm test

test-all: test test-slow test-infra ## Everything: fast, slow, integration, e2e, benchmarks

# ---------------------------------------------------------------- contracts
proto: ## Generate code from proto/ (buf generate)
	buf generate

proto-lint: ## buf lint + format check
	cd proto && buf lint && buf format --diff --exit-code

proto-breaking: ## buf breaking against BUF_BASE_REF (default main)
	@if git cat-file -e $(BUF_BASE_REF):proto/buf.yaml 2>/dev/null; then \
	  buf breaking proto --against '.git#ref=$(BUF_BASE_REF),subdir=proto' && \
	  echo "buf breaking: no breaking changes against $(BUF_BASE_REF)"; \
	else \
	  echo "buf breaking: $(BUF_BASE_REF) has no proto/ yet, nothing to compare"; \
	fi

# ---------------------------------------------------------------- infra
.env:
	cp .env.example .env
	@echo "created .env from .env.example"

# Core first: the optional profiles (e.g. quant's MLflow) need its databases and buckets.
up: .env ## Start infrastructure, create topics, databases, buckets and run migrations
	$(COMPOSE) up -d --wait --wait-timeout $(UP_TIMEOUT)
	./scripts/create-topics.sh
	./scripts/create-databases.sh
	uv run odds-create-buckets
	$(MAKE) migrate-up
	$(if $(strip $(PROFILES)),$(COMPOSE) $(PROFILE_FLAGS) up -d --wait --wait-timeout $(UP_TIMEOUT))

down: ## Stop infrastructure and remove volumes
	$(COMPOSE) --profile obs --profile quant --profile tools down --volumes --remove-orphans

ps: ## Show service status
	$(COMPOSE) $(PROFILE_FLAGS) ps

migrate-up: ## Apply all Postgres migrations
	$(COMPOSE) run --rm migrate up

migrate-down: ## Revert all Postgres migrations
	$(COMPOSE) run --rm migrate down -all

test-infra: ## Integration tests against the running infrastructure (make up first)
	uv run pytest -m integration tests/infra

check-images: ## Verify every compose image ships linux/amd64 and linux/arm64
	./scripts/check-image-platforms.sh

sim: ## Run the match generator (MATCHES=, SPEED=, SEED=, MINUTES=)
	uv run odds-sim --matches $(MATCHES) --speed $(SPEED) --seed $(SEED) $(if $(MINUTES),--minutes $(MINUTES))

docs: ## Render the living README, animated SVG and simulator from docs/architecture
	uv run living-docs render

docs-check: ## Fail if the rendered docs are out of date
	uv run living-docs check

typecheck: ## mypy --strict on Python sources
	uv run mypy

history: ## Simulate match history into the data lake (SEASONS=, SEED=)
	uv run odds-history --seasons $(SEASONS) --seed $(HISTORY_SEED)

train: ## Train, compare and register models in MLflow, publish the champion's parameters
	$(COMPOSE) --profile quant up -d --wait mlflow
	uv run odds-train

e2e: ## Full match with a forced goal: suspend -> reprice -> reopen (SEED=, SPEED=, GOAL_MINUTE=)
	$(COMPOSE) --profile obs --profile engine up -d --wait otel-lgtm pricing-engine
	$(COMPOSE) --profile sim run --rm --build --entrypoint python feed-simulator /e2e/match.py \
		--engine http://pricing-engine:9100 --seed $(or $(E2E_SEED),7) --speed $(or $(E2E_SPEED),60) \
		--goal-minute $(or $(GOAL_MINUTE),30)

bench: ## Criterion benchmarks of the pricing core
	$(CARGO) bench -p pricing-core --bench price_match

bench-latency: ## Critical-path latency inside compose (MATCHES=, SPEED=, SEED=, MINUTES=)
	MATCHES=$(MATCHES) SPEED=$(SPEED) SEED=$(SEED) MINUTES=$(MINUTES) ./scripts/bench/latency.sh

engine-up: ## Build and start the pricing engine (profile engine)
	$(COMPOSE) --profile engine up -d --build --wait pricing-engine

openapi: ## Regenerate docs/api/openapi.json from the distribution API code
	UPDATE_OPENAPI=1 $(CARGO) test -q -p distribution-api openapi_document_is_up_to_date

api-up: ## Build and start the distribution API, its Envoy gateway and the engine (profiles engine, api)
	$(COMPOSE) --profile engine --profile api up -d --build --wait pricing-engine distribution-api gateway

risk-up: ## Build and start risk and settlement with the engine (profiles engine, risk)
	$(COMPOSE) --profile engine --profile risk up -d --build --wait pricing-engine risk-settlement

load: ## k6 load tests: SCENARIO=ws-1000|ws-ramp, TARGET=gateway|api, FORMAT=mixed|json|binary
	SCENARIO=$(or $(SCENARIO),ws-1000) TARGET=$(TARGET) FORMAT=$(FORMAT) ./scripts/load/run.sh

report: ## Generate the performance report and metrics.json
	@echo "not implemented yet: arrives in phase 11" && exit 1
