# Deterministic Pool Address Derivation (#758)

The factory derives each farming pool contract address deterministically from:

1. Deployer address: the factory contract address (`env.current_contract_address()`).
2. Salt: `SHA-256(asset_address_xdr || pool_id_be_bytes)`.

This guarantees identical `(factory, asset, pool_id)` inputs always map to the same contract ID on Stellar/Soroban.
