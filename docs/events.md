# SmartDrop Contracts - Event Schema Registry

This document defines the event schemas actually emitted by the SmartDrop contracts (`Factory`, `FarmingPool`, and `VestingWallet`), as of the current `soroban/contracts` source. Off-chain indexers rely on these definitions; any modification to topics or payload shapes constitutes a client-breaking change.

Topic tuples below are written in emission order, exactly as passed to `env.events().publish((topic0, topic1), data)`. Payload tables list fields in tuple order (unnamed events publish a bare value, not a struct).

---

## 1. Factory Contract (`soroban/contracts/factory`)

### `pool_crtd`
Emitted by `create_pool` immediately after the new pool is deployed and initialized.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("factory"), symbol_short!("pool_crtd"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `pool_id` | `u32` | Monotonically assigned ID of the new pool. |
| `pool_address` | `Address` | The deployed contract address of the new pool. |
| `admin` | `Address` | The factory admin at creation time (fixed as the pool's admin). |
| `asset` | `Address` | The token asset address being staked in the pool. |
| `credit_rate` | `i128` | Per-ledger credit accrual rate, as passed to the pool's `initialize` (converted from `create_pool`'s caller-facing `daily_rate`). |
| `global_multiplier` | `u32` | Boost multiplier applied to allocated stake, as passed to `initialize`. |
| `min_lock_period` | `u32` | The minimum number of ledgers tokens must remain locked. |
| `daily_rate` | `u128` | The originally requested daily rate, preserved before ledger conversion. |
| `wasm_hash` | `BytesN<32>` | The WASM hash the pool was deployed from. |
| `min_stake_amount` | `i128` | Resolved minimum stake actually passed to the pool's `initialize` (caller input after the dust-threshold default is applied). |

### `adm_xfr`
Emitted by `transfer_admin` when the factory admin is rotated.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("factory"), symbol_short!("adm_xfr"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_admin` | `Address` | The outgoing administrator. |
| `new_admin` | `Address` | The incoming administrator. |

### `pool_upg`
Emitted by `upgrade_pool` after hot-swapping one registered pool's WASM.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("factory"), symbol_short!("pool_upg"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `pool_id` | `u32` | ID of the upgraded pool. |
| `pool_address` | `Address` | Contract address of the upgraded pool. |
| `new_wasm_hash` | `BytesN<32>` | The WASM hash the pool was upgraded to. |

### `wasm_set`
Emitted by `set_pool_wasm_hash` when the WASM hash used for *future* `create_pool` deployments changes.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("factory"), symbol_short!("wasm_set"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_hash` | `BytesN<32>` | The previous pool WASM hash. |
| `new_hash` | `BytesN<32>` | The newly configured pool WASM hash. |

### `ttl_ref`
Emitted by `refresh_pool_ttls` after extending pool-record TTLs, so off-chain monitoring can track when each pool range was last refreshed.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("factory"), symbol_short!("ttl_ref"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `start_id` | `u32` | First pool ID in the refreshed range (inclusive). |
| `end` | `u32` | One past the last pool ID in the refreshed range (exclusive). |

---

## 2. FarmingPool Contract (`soroban/contracts/farming-pool`)

Note: the legacy `stake`/`unstake` entry points do **not** emit events — only the `Position`-based `lock_assets`/`unlock_assets` path does.

### `locked`
Emitted by `lock_assets` when a user deposits assets into the pool.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("locked"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `user` | `Address` | The wallet address that locked assets. |
| `amount` | `i128` | The quantity of assets deposited in this call. |
| `total_position` | `i128` | The total quantity of assets locked in the user's position after this call. |

### `unlocked`
Emitted by `unlock_assets` when a user withdraws assets from the pool.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("unlocked"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `user` | `Address` | The wallet address that unlocked assets. |
| `amount` | `i128` | The quantity of assets withdrawn in this call. |
| `credits_earned` | `i128` | The credits accrued and checkpointed during this unlock call (i.e. the delta since the previous checkpoint). |
| `total_credits` | `i128` | The user's checkpointed total credit balance at the time of withdrawal. |

### `paused`
Emitted by `pause`.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("paused"))`
* **Payload:** `()` — no data.

### `unpaused`
Emitted by `unpause`.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("unpaused"))`
* **Payload:** `()` — no data.

### `emrg_exit`
Emitted by `emergency_withdraw` (user-authorized, requires the pool to be paused).

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("emrg_exit"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `admin` | `Address` | The pool admin address at the time of the emergency exit. |
| `user` | `Address` | The user whose funds were returned. |
| `total_returned` | `i128` | Combined amount returned across both the `Position` and `UserStake` records. |

### `adm_xfr`
Emitted by `transfer_admin` when the pool admin is rotated.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("adm_xfr"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_admin` | `Address` | The outgoing administrator. |
| `new_admin` | `Address` | The incoming administrator. |

### `upgraded`
Emitted by `upgrade` just before the contract's own WASM is updated.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("upgraded"))`
* **Payload:** `new_wasm_hash: BytesN<32>` — bare value, not a tuple.

### `rate_set`
Emitted by `set_credit_rate`.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("rate_set"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_rate` | `i128` | Credit rate before the update. |
| `new_rate` | `i128` | Credit rate after the update. |
| `ledger_sequence` | `u32` | The ledger sequence at the time of the update. |

Every call also appends a `CreditRateEvent` to on-chain persistent storage,
readable via `get_credit_rate_history`. That history is a storage-backed
query, not a pubsub event, so it has no topic of its own — `rate_set` above
is the only emitted event name for credit-rate changes.

### `lock_set`
Emitted by `set_min_lock_period`.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("pool"), symbol_short!("lock_set"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_period` | `u32` | Minimum lock period (in ledgers) before the update. |
| `new_period` | `u32` | Minimum lock period (in ledgers) after the update. |

### `applied` (boost)
Emitted by `set_boost` when a user sets their allocation percentage.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("boost"), symbol_short!("applied"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `user` | `Address` | The user who set their boost allocation. |
| `old_allocation_pct` | `u32` | The previous allocation percentage (0 if user had no boost). |
| `allocation_pct` | `u32` | The new allocation percentage (1-100) applied. |
| `multiplier` | `u32` | The global multiplier in effect at the time of the call. |

### `mult_set` (boost)
Emitted by `set_global_multiplier`.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("boost"), symbol_short!("mult_set"))`
* **Payload:** `multiplier: u32` — bare value, not a tuple. The newly configured global multiplier.

### `mult_mig` (boost)
Emitted by `migrate_multiplier` when an admin re-bases a staker onto the current global multiplier and credit rate (#688). Not emitted when the stake is already current.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("boost"), symbol_short!("mult_mig"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `user` | `Address` | The staker whose snapshot was migrated. |
| `old_multiplier` | `u32` | The multiplier the stake had been holding. |
| `new_multiplier` | `u32` | The global multiplier now in effect for the stake. |
| `credits_banked` | `i128` | The stake's banked credits after settling accrual under the old snapshot. |

---

## 3. VestingWallet Contract (`soroban/contracts/vesting-wallet`)

### `init`
Emitted by `initialize` when the vesting schedule is created.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("init"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `beneficiary` | `Address` | The beneficiary the schedule was created for. |
| `token` | `Address` | The token being vested. |
| `total_amount` | `i128` | Total amount pulled from `admin`. |
| `start_ledger` | `u32` | Ledger at which linear vesting begins. |
| `end_ledger` | `u32` | Ledger at which the full amount is vested. |

### `released`
Emitted by `release` (and by `release_all`) whenever a nonzero amount is transferred to the beneficiary. A call with nothing to release emits nothing.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("released"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `beneficiary` | `Address` | The address that received the released tokens. |
| `releasable` | `i128` | The amount transferred in this call. |
| `released_total` | `i128` | The cumulative released total **after** this call. |

### `cliff_end`
Emitted once when a schedule with a real cliff (`cliff_ledger > start_ledger`) first reaches its cliff ledger. Triggers from `release`, `release_all`, `withdraw_early`, or `revoke`; repeated calls emit no further event. Schedules without a cliff emit nothing.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("cliff_end"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `beneficiary` | `Address` | The schedule's beneficiary. |
| `timestamp` | `u64` | Ledger timestamp at the moment the cliff was detected. |

### `ben_xfr`
Emitted when the administrator transfers beneficiary rights.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("ben_xfr"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_beneficiary` | `Address` | Beneficiary before the transfer. |
| `new_beneficiary` | `Address` | Beneficiary after the transfer. |

### `sched_upd` and `vest_acc`
Emitted after a successful vesting-date update or acceleration, respectively. Both carry the
resulting `VestingSchedule` as the payload.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("sched_upd"))` or `(symbol_short!("vest"), symbol_short!("vest_acc"))`
* **Payload:** `VestingSchedule`

See [`vesting-api.md`](vesting-api.md) for the full VestingWallet entry-point reference.

### `revoked`
Emitted by `revoke` (admin-only, requires `revocable = true` and not already revoked).

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("revoked"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `admin` | `Address` | The admin address that executed the revocation. |
| `vested` | `i128` | The total amount vested (and still claimable by the beneficiary) as of the revocation ledger. |
| `unvested` | `i128` | The unvested remainder returned to admin immediately. |

### `adm_xfr`
Emitted by `transfer_admin` when the vesting wallet admin is rotated.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("adm_xfr"))`
* **Payload Structure (tuple order):**

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_admin` | `Address` | The outgoing administrator. |
| `new_admin` | `Address` | The incoming administrator. |
