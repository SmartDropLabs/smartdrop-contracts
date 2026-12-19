.PHONY: build test update-snapshots deploy-testnet deploy-mainnet
.PHONY: build test fmt clippy deploy-testnet deploy-mainnet

build:
    cd soroban && cargo build --target wasm32v1-none --release

test:
    # Pre-build farming-pool WASM; factory tests embed it via farming_pool::WASM.
    cd soroban && cargo build -p farming-pool --target wasm32v1-none --release
    cd soroban && cargo test --workspace

update-snapshots:
    # Pre-build farming-pool WASM; factory tests embed it via farming_pool::WASM.
    cd soroban && cargo build -p farming-pool --target wasm32v1-none --release
    cd soroban && UPDATE_SNAPSHOTS=1 cargo test --workspace

fmt:
	cd soroban && cargo fmt --all

clippy:
	cd soroban && cargo clippy --workspace --all-targets

deploy-testnet:
    NETWORK=testnet ./scripts/deploy.sh

deploy-mainnet:
    NETWORK=mainnet ./scripts/deploy.sh
