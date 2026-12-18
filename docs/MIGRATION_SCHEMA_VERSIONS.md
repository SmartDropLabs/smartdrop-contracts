# Farming Pool `migrate()` Schema Versions (#774)

- **Schema v1:** Initial instance + per-user stake/credit maps.
- **Schema v2:** Added multi-system staking accounting, banked credits, and pause bitmasks.
- `migrate()` is idempotent and monotonic: calling `migrate()` when `current_version >= target_version` is a no-op / rejected cleanly without mutating live balances.
