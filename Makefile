# ─────────────────────────────────────────────────────────────────────────────
#  ADEL — Makefile
# ─────────────────────────────────────────────────────────────────────────────

CARGO        := cargo
CARGO_FLAGS  :=
RELEASE_FLAGS:= --release
LOG_LEVEL    ?= info
RPC_PORT     ?= 8332
P2P_PORT     ?= 30333
DATA_DIR     ?= ./data/node

.PHONY: all build build-release test test-all fmt lint clean \
        run-node run-miner run-wallet rpc-info \
        check doc bench

# ── Build ────────────────────────────────────────────────────────────────────

## Build all crates in debug mode
build:
	$(CARGO) build --workspace $(CARGO_FLAGS)

## Build all crates in release mode
build-release:
	$(CARGO) build --workspace $(RELEASE_FLAGS)

## Build only the node binary
build-node:
	$(CARGO) build -p adel-node $(RELEASE_FLAGS)

## Build only the wallet binary
build-wallet:
	$(CARGO) build -p adel-wallet $(RELEASE_FLAGS)

# ── Test ─────────────────────────────────────────────────────────────────────

## Run unit tests for all crates
test:
	$(CARGO) test --workspace $(CARGO_FLAGS) -- --nocapture

## Run tests including slow/integration tests
test-all:
	$(CARGO) test --workspace $(CARGO_FLAGS) -- --include-ignored --nocapture

## Run tests for a specific crate (usage: make test-crate CRATE=adel-core)
test-crate:
	$(CARGO) test -p $(CRATE) -- --nocapture

# ── Code quality ─────────────────────────────────────────────────────────────

## Format all code with rustfmt
fmt:
	$(CARGO) fmt --all

## Check formatting without applying changes
fmt-check:
	$(CARGO) fmt --all -- --check

## Run clippy on the entire workspace
lint:
	$(CARGO) clippy --workspace --all-targets --all-features -- \
		-D warnings \
		-W clippy::pedantic \
		-A clippy::module_name_repetitions \
		-A clippy::must_use_candidate

## Type-check without building
check:
	$(CARGO) check --workspace --all-targets

# ── Documentation ────────────────────────────────────────────────────────────

## Generate and open documentation
doc:
	$(CARGO) doc --workspace --no-deps --open

# ── Benchmarks ───────────────────────────────────────────────────────────────

## Run all benchmarks
bench:
	$(CARGO) bench --workspace

# ── Run targets ──────────────────────────────────────────────────────────────

## Start a full node (mainnet)
run-node:
	RUST_LOG=$(LOG_LEVEL) \
	$(CARGO) run -p adel-node $(RELEASE_FLAGS) -- \
		run \
		--data-dir $(DATA_DIR) \
		--rpc-port $(RPC_PORT) \
		--p2p-port $(P2P_PORT)

## Start a full node on testnet
run-node-testnet:
	RUST_LOG=$(LOG_LEVEL) \
	$(CARGO) run -p adel-node $(RELEASE_FLAGS) -- \
		run \
		--data-dir ./data/testnet \
		--rpc-port 18332 \
		--p2p-port 30334 \
		--testnet

## Start the CPU miner (points to local node)
run-miner:
	RUST_LOG=$(LOG_LEVEL) \
	$(CARGO) run -p adel-node $(RELEASE_FLAGS) -- \
		mine \
		--rpc-url http://127.0.0.1:$(RPC_PORT) \
		--threads 0

## Interactive wallet CLI
run-wallet:
	RUST_LOG=$(LOG_LEVEL) \
	$(CARGO) run -p adel-node $(RELEASE_FLAGS) -- \
		wallet \
		--data-dir $(DATA_DIR)

## Query node info via RPC
rpc-info:
	curl -s -X POST http://127.0.0.1:$(RPC_PORT) \
		-H "Content-Type: application/json" \
		-d '{"jsonrpc":"2.0","method":"chain_getBestBlock","params":[],"id":1}' | \
		python3 -m json.tool

## Query mempool info via RPC
rpc-mempool:
	curl -s -X POST http://127.0.0.1:$(RPC_PORT) \
		-H "Content-Type: application/json" \
		-d '{"jsonrpc":"2.0","method":"mempool_getInfo","params":[],"id":1}' | \
		python3 -m json.tool

# ── Utilities ────────────────────────────────────────────────────────────────

## Generate a new genesis block configuration
genesis:
	$(CARGO) run -p adel-node $(RELEASE_FLAGS) -- genesis --output genesis.json

## Remove build artifacts
clean:
	$(CARGO) clean

## Remove build artifacts AND node data (WARNING: irreversible)
clean-all: clean
	rm -rf ./data

## Install binaries to ~/.cargo/bin
install:
	$(CARGO) install --path crates/node

## Check for outdated dependencies
update-check:
	$(CARGO) outdated

## Update all dependencies
update:
	$(CARGO) update

# ── Help ─────────────────────────────────────────────────────────────────────

help:
	@echo ""
	@echo "  ADEL — Available make targets"
	@echo "  ─────────────────────────────────"
	@grep -E '^## ' $(MAKEFILE_LIST) | sed 's/## /  /'
	@echo ""
