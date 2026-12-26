# Staking Systems Architecture & Factory Registry Guide

## 1. Overview of Staking Systems

The SmartDrop `FarmingPool` smart contract provides two staking models tailored to different campaign requirements:

1. **Lock/Unlock Position System (`Position`)**: Time-locked staking where deposits are committed for a minimum duration (`min_lock_period`).
2. **Boost / Stake System (`UserStake`)**: Continuous, non-locked staking with optional user-allocated multiplier boosts (`BoostConfig`).

Both systems can coexist within the same deployed pool instance, and users may participate in either or both concurrently.

### Two Distinct State Predicates

A user's staking state is determined by exactly two independent predicates, each defining membership in its own system:

- **Predicate A: `is_locked_staker(user)`** — user has a non-empty `Position` in persistent storage at `DataKey::UserPosition(user)`. When true, the user participates in the **lock/unlock system**. Deposits are time-locked and subject to `min_lock_period` constraints. Credits accrue via `checkpoint_position`.
- **Predicate B: `is_flexible_staker(user)`** — user has a non-empty `UserStake` in persistent storage at `DataKey::UserStake(user)`. When true, the user participates in the **boost/stake system**. Deposits are flexible with no lock period. Credits accrue via `get_stake_credits` and multiply by the boost allocation and global multiplier.

A user can satisfy both predicates simultaneously (participating in both systems), exactly one (locked-only or flexible-only), or neither (no active stake). The contract refers to union of these predicates as `is_user_staked(user) = is_locked_staker(user) ∨ is_flexible_staker(user)`, which controls access to functions like `get_all_positions` iteration and emergency exit eligibility.

---

## 2. Comparison & Feature Matrix

| Feature | Time-Locked System (`Position`) | Boost / Stake System (`UserStake`) |
| :--- | :--- | :--- |
| **Primary State Struct** | `Position` | `UserStake` |
| **Storage Key** | `DataKey::UserPosition(Address)` | `DataKey::UserStake(Address)` |
| **Deposit Function** | `lock_assets(user, amount)` | `stake(from, amount)` |
| **Withdraw Function** | `unlock_assets(user, amount)` | `unstake(from)` |
| **Time Lock** | Enforces `min_lock_period` ledgers | None (flexible withdrawal at any time) |
| **Partial Withdrawal** | Supported (amount <= locked amount) | Full unstake of current balance |
| **Boost Multipliers** | Fixed standard accrual | Configurable boost via `set_boost(allocation_pct)` |
| **Credit Rate Snapshot** | Checkpointed in `checkpoint_ledger` | Checkpointed in `start_ledger` |
| **Credit Calculation** | `calculate_credits(user)` / `get_position_credits(user)` | `get_stake_credits(user)` (`get_credits(user)` for combined total) |
| **Emitted Events** | `(pool, locked)`, `(pool, unlocked)` | None (governed via token/boost events) |

---

## 2a. `min_stake` applies to the resulting position (SDK note)

**Integrators:** `min_stake_amount` is validated against the caller's *resulting total* (`existing + amount`), **not** against the top-up delta alone. Do not require `amount >= min_stake` on every deposit call.

- A top-up **smaller** than `min_stake` succeeds when the resulting total still meets the minimum — e.g. existing `100` + top-up `450` with `min_stake = 500` → total `550`, accepted.
- A top-up is rejected with `BelowMinimumStake` when the resulting total is still below `min_stake` — e.g. after `set_min_stake_amount` raised the floor above an existing position.

The same rule applies to `lock_assets` top-ups of an existing `Position`.

## 2b. Lock vs. Stake Credit Paths

| Aspect | Lock Credit Path (`Position`) | Stake Credit Path (`UserStake`) |
| :--- | :--- | :--- |
| **Entry Points** | `lock_assets`, `unlock_assets` | `stake`, `unstake`, `set_boost` |
| **Ledger Delta Basis** | `current_ledger - checkpoint_ledger` | `current_ledger - start_ledger` (since last checkpoint) |
| **Banked Credits Field** | `total_credits` | `credits_banked` |
| **Multiplier Handling** | Fixed standard accrual (no boost multiplier) | Snapshot of global `multiplier` and `credit_rate` at checkpoint |
| **Checkpoint Refresh** | On lock/unlock position mutations | On `stake`, `unstake`, `set_boost`, or admin `migrate_multiplier(user)` |
| **Read / Query APIs** | `calculate_credits(user)`, `get_position_credits(user)` | `get_stake_credits(user)` |
| **Combined Total** | `get_credits(user)` aggregates both credit paths | `get_credits(user)` aggregates both credit paths |
| **Pause / Migration Behavior** | Time-locked by `min_lock_period`; not targeted by `migrate_multiplier` | `migrate_multiplier(user)` is allowed while paused (no-op if already synced) |

---

## 3. Accrual Formulas

### 3.1 Time-Locked Position Accrual (`Position`)

Accrued credits for locked positions grow linearly with the elapsed ledgers and pool credit rate:

$$\text{Credits} = \text{total\_credits} + (\text{amount} \times \text{credit\_rate} \times \Delta\text{ledgers})$$

Where $\Delta\text{ledgers} = \text{current\_ledger} - \text{checkpoint\_ledger}$.

### 3.2 Boosted Stake Accrual (`UserStake`)

Accrued credits incorporate the user's boost allocation percentage and global multiplier:

$$\text{effective\_stake} = (\text{amount} - \text{boosted\_amount}) + (\text{boosted\_amount} \times \text{multiplier})$$

$$\text{where } \text{boosted\_amount} = \frac{\text{amount} \times \text{allocation\_pct}}{100}$$

$$\text{Credits} = \text{credits\_banked} + (\text{effective\_stake} \times \text{credit\_rate} \times \Delta\text{ledgers})$$

Where $\Delta\text{ledgers} = \text{current\_ledger} - \text{start\_ledger}$.

### 3.3 Multiplier snapshots and `migrate_multiplier`

A `UserStake` stores a snapshot of the global multiplier and credit rate (`multiplier`, `credit_rate`). The snapshot is refreshed by a *checkpoint*, which runs when that user calls `stake` or `unstake` or has their boost set. A user who does none of those keeps the old snapshot, and `get_boost_config` keeps reporting the old multiplier. Accrual also only knows about the **latest** multiplier change: if the multiplier changes twice between a user's checkpoints, the stretch between the two changes is credited at the stale snapshot instead of the multiplier that was live then.

`migrate_multiplier(user)` (admin only, [#688](https://github.com/SmartDropLabs/smartdrop-contracts/issues/688)) runs that same checkpoint without the user acting:

- Credits accrued so far are settled under the old snapshot and banked, then the stake adopts the current multiplier and credit rate. The user's total credits at the moment of the call do not change.
- It is idempotent: a stake that already matches the current multiplier and credit rate is left untouched and emits nothing, so a keeper can call it blindly.
- It needs an active `UserStake`; a user with only a time-locked `Position` gets `NoActiveStake`.
- It moves no funds, so it is allowed while the pool is paused. It is recorded in the admin action log as `mult_mig` and emits `(boost, mult_mig)` ([events](events.md)).
- It cannot repair credits already mis-attributed by earlier changes, so operators who want exact accrual should migrate affected users (for example large stakers) **before** the next multiplier change, one `migrate_multiplier` call per user.

### 3.4 Multiplier and credit-rate ceilings

Sanity ceilings on the multiplier / credit-rate path (see #89). Out-of-range values are rejected with a typed error before any state change.

| Constant | Value | Enforced by | Error |
| :--- | :--- | :--- | :--- |
| `MAX_GLOBAL_MULTIPLIER` | `1_000` | `initialize`, `set_global_multiplier` | `InvalidGlobalMultiplier` (`4`) when `multiplier == 0` or `> 1_000` |
| `MAX_CREDIT_RATE` | `100_000_000` | `initialize`, `set_credit_rate` | `InvalidCreditRate` (`3`) when `rate <= 0` or `> 100_000_000` |

---

## 4. Emergency Withdrawals & Pause Lifecycle

When unexpected market conditions, contract upgrades, or security events require pausing a pool (`pause()`), normal deposits and withdrawals (`lock_assets`, `unlock_assets`, `stake`, `unstake`) are halted to protect contract invariants.

### Granular pause matrix

`pause()` sets the full-pool, staking, and withdrawal pause flags. The granular
methods `pause_staking()` and `pause_withdrawals()` set only their respective
flags, so they can be used independently.

| Operation | Full pool pause | Staking-only pause | Withdrawals-only pause |
| :--- | :--- | :--- | :--- |
| `lock_assets`, `stake`, `set_boost` | Blocked | Blocked | Allowed |
| `unlock_assets`, `unstake`, `withdraw_credits` | Blocked | Allowed | Blocked |
| `emergency_withdraw` | Allowed | Requires full pool pause | Requires full pool pause |

`withdraw_credits` is a withdrawal operation: pausing staking alone does not
block it, while `pause_withdrawals()` and `pause()` do. `emergency_withdraw`
requires the full-pool flag set by `pause()`; either granular pause alone is
not sufficient.

### `withdraw_credits` error codes

`withdraw_credits(user)` requires an active flexible `UserStake`. A time-locked `Position` alone does not satisfy it.

| Error | Code | Condition |
| :--- | :--- | :--- |
| `NotInitialized` | `2` | The pool has not been initialized. |
| `Paused` | `10` | Withdrawals are paused (`pause()` or `pause_withdrawals()`). |
| `NoActiveStake` | `9` | The caller has no active `UserStake`. |

- **Trigger Conditions**: `emergency_withdraw(user)` can only be executed while the pool is paused (`pool_is_paused`).
- **User Self-Withdrawal**: Users can call `emergency_withdraw(user)` directly while the pool is paused, requiring caller authorization (`user.require_auth()`).
- **Atomic Exit**: All locked tokens in `Position` and staked tokens in `UserStake` are transferred back to the user in a single atomic transaction.
- **Accrual History Preservation**: Accrued credits are preserved in `BankedCredits` under `BankedCreditTotals { position_credits, stake_credits }`, allowing users and indexers to inspect credits earned prior to the emergency exit via `get_banked_credits_split(user)` and `get_banked_credits(user)`.
- **User Notification**: Every call emits an on-chain `(symbol_short!("pool"), symbol_short!("emrg_exit"))` event with payload `(admin, user, total_returned)`. Off-chain indexers monitor this event topic to alert affected users.
- **Audit Requirements & Privilege Controls**: Because emergency operations allow user capital exits during security pauses, all admin calls toggling pause state or executing emergency workflows MUST produce immutable event logs and be controlled via multi-signature accounts or time-locked governance contracts.

---

## 4a. Banked Credits Split Invariant

When a user participates in both the **lock/unlock system** (Predicate A: `is_locked_staker`) and the **boost/stake system** (Predicate B: `is_flexible_staker`), their accrued credits are **kept separate by origin** when emergency-exited or restored.

### The Split Invariant

**Invariant:** `BankedCreditTotals { position_credits, stake_credits }` preserves the accrual history by keeping credits earned from each system in a separate tally. Once banked (by `emergency_withdraw`, `restore_banked_credits`, or policy migration), this split is immutable.

**Rationale (#145):** A user who held both systems concurrently cannot later deduce which portion of a merged total came from which system. UI, analytics, and audit reports need this granularity to correctly charge back rewards, track staker participation, or analyze engagement by system. Merging the totals would permanently lose this information.

**Verification:** Test [`test_set_global_multiplier_preserves_banked_credits`](soroban/contracts/farming-pool/src/test.rs#L473) demonstrates the invariant:
- A user is set up with both a `Position` and a `UserStake` concurrently.
- `emergency_withdraw` is called, banking credits from both systems.
- Subsequent multiplier changes do not alter the banked split (they cannot, since the user is no longer staked).
- The union `position_credits + stake_credits` equals the total returned by `get_banked_credits(user)`.

**Contract Guarantees:**
- `get_banked_credits_split(user)` always returns `Some(banked)` where `banked.position_credits >= 0` and `banked.stake_credits >= 0`.
- `get_banked_credits(user)` returns the sum `position_credits + stake_credits` (or 0 if no banked entry exists).
- Calling `set_global_multiplier` or `set_credit_rate` while a user's stake is active affects future accrual; it does not retroactively alter banked totals.

---

## 4b. Why the Boost/Stake system has no minimum lock period

The flexible `UserStake` system deliberately does **not** enforce a lock period like the `Position` system does (`stake`/`unstake` vs `lock_assets`/`unlock_assets`). This is a documented design decision, not an oversight ([#169](https://github.com/SmartDropLabs/smartdrop-contracts/issues/169)):

- **Different product purpose**: the lock system commits deposits for a minimum duration; the boost/stake system exists for *continuous flexible staking* where a lock would defeat its purpose.
- **No leverage, no flash-staking reward**: a stake is not a loan — `unstake` returns only the exact staked principal. Credits accrue **linearly over elapsed ledgers** (`compute_stake_accrual`), with checkpoints on both `stake` and `unstake`, so an immediate stake→unstake round-trip banks ~0 credits. There is no fixed up-front reward to harvest.
- **Bounded exposure**: the maximum "harm" of free stake/unstake is per-transaction gas, which the caller pays. The contract never over-commits liabilities beyond staked amounts.
- **Guidance**: pools that need a commitment lock should rely on the `Position` system; pools that want flexible boosted staking use the stake system as-is. If a future product needs a locked *boosted* stake, add a separate opt-in `min_stake_lock_period` parameter rather than coupling the two model.

---

## 5. Factory Registry & Scan Gas Economics

The `Factory` contract manages pool deployments and provides query functions to locate pools by staking asset:

```
                     +------------------------------------+
                     |              Factory               |
                     |------------------------------------|
                     | create_pool(...)  -> pool_id       |
                     | create_pools_batch(...)            |
                     | stores PoolRecord per pool         |
                     | emits (factory, pool_crtd)         |
                     +-----------------+------------------+
                                       |
                                       |  deploys pool WASM
                                       |  and calls initialize()
                                       |  (one pool per create_pool)
                 +---------------------+---------------------+
                 |                     |                     |
                 v                     v                     v
          +--------------+      +--------------+      +--------------+
          |  FarmingPool |      |  FarmingPool |      |  FarmingPool |
          |  pool_id = 1 |      |  pool_id = 2 |      |  pool_id = N |
          +--------------+      +--------------+      +--------------+
                 ^                     ^                     ^
                 |                     |                     |
                 +---------------------+---------------------+
                                       |
                    queried back through the factory:
                    get_pool / list_pools
                    get_pools_by_asset / get_pools_by_asset_range
                    get_pools_by_admin
```

The factory creates pools; each `create_pool` call deploys one `FarmingPool`
from the configured pool WASM hash, initializes it, and records it in the
factory registry under a monotonically increasing `pool_id`.

- `get_pools_by_asset(asset, start_id, limit)`: Scans up to `MAX_POOL_SCAN_PER_CALL` (200) pool IDs per invocation.
- `get_pools_by_asset_range(asset, start_id, scan_limit, limit)`: Allows callers to specify a custom scan window `scan_limit` (capped at 200).

### Resource Bounds & Gas Model
- **Deterministic Resource Consumption**: Bounding the scan window per call prevents transactions from exceeding Soroban's CPU instruction (100M) and persistent storage read entry footprint budgets.
- **Pagination**: Callers can iterate by passing `next_start_id` as `start_id` until `next_start_id == total`.
- **Off-Chain Indexer Best Practice**: For high-volume production frontends querying across thousands of registered pools, frontends should subscribe to and index `(symbol_short!("factory"), symbol_short!("pool_crtd"))` events rather than scanning on-chain.

### Locked Position Enumeration Order (`get_all_positions`)

`get_all_positions(start, limit)` iterates `DataKey::LockedUsers` in **first-lock insertion order** (#816):
- A user's address is appended when their first locked `Position` is created.
- Topping up an existing locked position keeps its original slot unchanged.
- Unlocking / exiting a position removes that user while preserving the relative order of all remaining locked entries (no swap-remove reordering), so callers paging from `start = 0` get deterministic ordering across active lockers.
