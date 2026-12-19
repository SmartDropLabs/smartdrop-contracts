# Factory `pool_wasm_hash` Freshness Check (#806)

Before calling `create_pool` or `create_pools_batch`, operators should verify that
the stored `pool_wasm_hash` matches the currently audited farming-pool WASM artifact
and that its contract-code ledger entry TTL has been extended on Soroban.
