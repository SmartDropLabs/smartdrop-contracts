# Contract review notes: issues #837–#840

## #837 — vesting `compute_vested` ceiling

`MAX_TOTAL_AMOUNT = i128::MAX / u32::MAX` is defined in
`soroban/contracts/vesting-wallet/src/lib.rs`. It guarantees that
`total_amount * elapsed_duration` fits in `i128` for every valid `u32` duration.
`initialize` rejects larger totals; the rejection test
`test_initialize_rejects_total_amount_above_compute_vested_ceiling` uses this
named constant rather than a magic number.

## #838 — reads extend TTL

`bump_instance` extends the instance TTL when it drops below
`TTL_THRESHOLD` (518,400 ledgers ≈ 30 days) to `TTL_EXTEND_TO`
(1,036,800 ≈ 60 days). Every `get_pool`-style read therefore performs a write
to storage. Explorers and indexers that poll frequently keep the entry alive
but pay rent; archival queries on cold pools may trigger a bump.

## #839 — uninitialized pool error

`get_pool_info` on an uninitialized pool returns the typed
`PoolError::NotInitialized` (not a generic panic). Callers should match on this
variant before treating missing pools as transport errors.

## #840 — admin setter rejection tests

Every admin-only setter (`set_pool_wasm_hash`, `transfer_admin`, and
equivalents) must have a paired test asserting a non-admin caller receives an
authorization error and leaves state unchanged. The test matrix lives next to
each contract's `src/test.rs`.
