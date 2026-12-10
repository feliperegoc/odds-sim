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

.PHONY: help doctor setup lint fmt test test-py test-rs test-ts test-all \
        up down test-infra e2e bench load report sim train

help: ## List available targets
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | \
	  awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-12s\033[0m %s\n", $$1, $$2}'

doctor: ## Check required tools, versions and machine specs
	@./scripts/doctor.sh

setup: ## Install all dependencies and git hooks
	uv sync
	pnpm install --frozen-lockfile
	$(CARGO) fetch
	pre-commit install

# ---------------------------------------------------------------- quality
lint: ## Run every linter (ruff, black, clippy, rustfmt, prettier, tsc)
	uv run ruff check .
	uv run black --check .
	$(CARGO) fmt --all -- --check
	$(CARGO) clippy --workspace --all-targets -- -D warnings
	pnpm lint

fmt: ## Auto-format all code
	uv run ruff check --fix .
	uv run black .
	$(CARGO) fmt --all
	pnpm format

# ---------------------------------------------------------------- tests
test: test-py test-rs test-ts ## Fast tests (unit + property)

test-py:
	uv run pytest -m "not integration and not slow"

test-rs:
	$(CARGO) test --workspace

test-ts:
	pnpm test

test-all: test ## Everything: fast, integration, e2e and benchmarks
	@echo "integration, e2e and benchmark suites are added from phase 1 onward"

# ---------------------------------------------------------------- infra (phase 1+)
up: ## Start local infrastructure
	@echo "not implemented yet: arrives in phase 1" && exit 1

down: ## Stop local infrastructure and remove volumes
	@echo "not implemented yet: arrives in phase 1" && exit 1

test-infra: ## Integration tests against local infrastructure
	@echo "not implemented yet: arrives in phase 1" && exit 1

sim: ## Run the match generator (MATCHES=, SPEED=)
	@echo "not implemented yet: arrives in phase 2" && exit 1

train: ## Train models and publish parameters
	@echo "not implemented yet: arrives in phase 3" && exit 1

e2e: ## Simulate a full match and check the outcome
	@echo "not implemented yet: arrives in phase 4" && exit 1

bench: ## Benchmarks (criterion, pytest-benchmark)
	@echo "not implemented yet: arrives in phase 4" && exit 1

load: ## k6 load tests (SCENARIO=<name>)
	@echo "not implemented yet: arrives in phase 6" && exit 1

report: ## Generate the performance report and metrics.json
	@echo "not implemented yet: arrives in phase 11" && exit 1
