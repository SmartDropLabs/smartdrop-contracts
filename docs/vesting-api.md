# VestingWallet — public API and event schemas

Reference for the `vesting-wallet` Soroban contract
(`soroban/contracts/vesting-wallet`): the entry points a client can call, the
values they return, and the events an indexer can rely on.

This complements [`docs/events.md`](events.md), the repo-wide event registry.
Where the two disagree, the contract source is authoritative — the
`released` payload correction below is the current state.

Vesting is measured in **ledger sequence numbers**, not wall-clock time.
`start_ledger`, `cliff_ledger` and `end_ledger` are all sequences, and the
schedule is linear **from `start_ledger`** (not from the cliff) to
`end_ledger`, with nothing releasable before the cliff:

```
vested(now) = 0                                        now < cliff_ledger
            = total * (now - start) / (end - start)    cliff <= now < end
            = total                                    now >= end
```

## Read entry points

| Entry point | Returns | Notes |
| :--- | :--- | :--- |
| `get_vesting_overview()` | `VestingOverview` | **One call for the whole schedule plus live progress.** Preferred for dashboards. |
| `get_vesting_schedule()` | `VestingSchedule` | Configured parameters only. Superseded by `get_vesting_overview` for anything that also shows progress. |
| `vested_amount()` | `i128` | Total vested as of the current ledger. |
| `released_amount()` | `i128` | Cumulative amount already transferred to the beneficiary. |
| `releasable()` | `i128` | Vested minus released — what a release would transfer right now. |
| `vesting_dates()` | `(u32, u32, u32)` | `(start_ledger, cliff_ledger, end_ledger)` in one read. |
| `revocable()` / `revoked()` | `bool` | Whether `admin` may revoke, and whether it already has. |
| `cliff_end_notified()` | `bool` | Whether the one-time `vest/cliff_end` event has fired (#615). |
| `beneficiary()` / `token()` / `admin()` | `Address` | Current addresses. `beneficiary` reflects `transfer_beneficiary`. |
| `release_count()` / `get_release_count()` | `u32` | Number of successful release operations. |

All read entry points return `NotInitialized` on a wallet that was never
initialized, and each extends the instance TTL.

### `VestingOverview`

Returned by `get_vesting_overview()`. Declared in `src/types.rs`.

| Field | Type | Description |
| :--- | :--- | :--- |
| `beneficiary` | `Address` | Current beneficiary. |
| `token` | `Address` | Token being vested. |
| `total_amount` | `i128` | Total placed in the schedule. |
| `start_ledger` | `u32` | Ledger at which linear vesting begins. |
| `cliff_ledger` | `u32` | Ledger before which nothing is releasable. |
| `end_ledger` | `u32` | Ledger at which the full amount is vested. |
| `revocable` | `bool` | Whether `admin` may still revoke. |
| `revoked` | `bool` | Whether the schedule has been revoked. |
| `vested_amount` | `i128` | Total vested now; frozen at the revocation ledger once revoked. |
| `released_amount` | `i128` | Cumulative amount already transferred. |
| `releasable_amount` | `i128` | Vested but unclaimed — what `release_all` transfers now. Never negative. |

`releasable_amount` is a saturating subtraction: after `emergency_withdraw`
freezes `vested_amount` at zero while `released_amount` is non-zero, it reports
`0` rather than a negative amount.

### `VestingSchedule`

Returned by `get_vesting_schedule()`. Its fields are a subset of
`VestingOverview` (`beneficiary`, `token`, `total_amount`, `start_ledger`,
`cliff_ledger`, `end_ledger`, `revocable`) and its layout is unchanged, so
clients already decoding it keep working. New consumers should prefer
`get_vesting_overview`.

## Write entry points

| Entry point | Authorization | Notes |
| :--- | :--- | :--- |
| `initialize(...)` | `admin` | Once per wallet. Pulls `total_amount` from `admin`. Rejects schedules over the [limits](#schedule-limits). |
| `release()` | `beneficiary` | Transfers the **entire** vested-but-unclaimed balance in one transfer. |
| `release_all()` | `beneficiary` | Convenience alias for `release()`. |
| `revoke()` | `admin` | Only when `revocable` and not already revoked. |
| `emergency_withdraw()` | `admin` | Break-glass: drains the raw balance and marks the schedule revoked. |
| `transfer_beneficiary(...)` | `admin` and current `beneficiary` | Both must authorize the change; rejects the zero address. |
| `update_vesting_schedule(...)` | `admin` | Changes ledger dates only; cannot reduce vested rights or change the beneficiary, token, amount, or revocability. |
| `accelerate_vesting(new_end_time)` | `admin` | Moves the end earlier while keeping it after the cliff; the argument is a ledger sequence, not a Unix timestamp. |
| `transfer_admin(...)` | `admin` | Current admin only. |

### Schedule limits

`initialize` (and `import_vesting`, which calls it) bounds the schedule so a mistake cannot
lock funds for an unreasonable time. `update_vesting_schedule` applies the same duration and
arithmetic limits to date changes. The schedule's beneficiary, token, amount, and revocability
cannot be changed through that entry point; updates also cannot reduce the amount already vested
or make the vested-but-unreleased amount exceed the wallet balance.

| Limit | Value | Error |
| :--- | :--- | :--- |
| Duration (`end_ledger - start_ledger`) | at most **6,307,200 ledgers** (365 days at about 5 s per ledger) | `InvalidSchedule` |
| `total_amount` | at most `i128::MAX / u32::MAX`, the ceiling the vesting formula can handle without overflow | `TotalAmountTooLarge` |

- The duration is measured from `start_ledger` to `end_ledger`, so a late cliff does not extend
  it: a cliff at the limit with the end one ledger later is still rejected.
- A schedule of exactly 6,307,200 ledgers is accepted; one ledger more is not.
- If both limits are broken, `TotalAmountTooLarge` is reported.
- A rejected `initialize` changes nothing: the wallet stays uninitialised and no tokens move,
  so it can be initialised again with a valid schedule.
- `accelerate_vesting` accepts only an end ledger earlier than the current end and later than the
  cliff. An end ledger at or before the current ledger makes the remaining amount immediately vested.
- Before this limit a schedule could run for up to `u32::MAX` ledgers (over 600 years). Any
  schedule longer than 365 days must now be split or shortened.
- The other ordering rules are unchanged: `start_ledger` in the future, `cliff_ledger >=
  start_ledger`, `end_ledger > cliff_ledger`, and a positive `total_amount`.

### `release_all`

Claims everything currently vested in a single call, so a beneficiary never has
to call `release` repeatedly to drain a balance.

It takes **no arguments**: the beneficiary is read from storage and is the
account whose authorization is required. That is deliberate — a
`release_all(beneficiary)` signature would either ignore the argument or let a
third party force a release at a moment the beneficiary did not choose, which is
exactly what `release`'s authorization requirement exists to prevent.

`release_all` delegates to `release`, so the arithmetic, the authorization and
the emitted event are identical to a normal release; it is a self-documenting
entry point, not a second code path. It returns the amount transferred (`0` when
nothing has vested) and counts towards `release_count`.

## Events

Topics are written in emission order. Payload tables list fields in tuple
order.

### `init`

Emitted by `initialize`.

* **Topics:** `(Symbol, Symbol)` → `(symbol_short!("vest"), symbol_short!("init"))`

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `beneficiary` | `Address` | Beneficiary the schedule was created for. |
| `token` | `Address` | Token being vested. |
| `total_amount` | `i128` | Total pulled from `admin`. |
| `start_ledger` | `u32` | Ledger at which vesting begins. |
| `end_ledger` | `u32` | Ledger at which the full amount is vested. |

### `released`

Emitted by `release` — and therefore by `release_all` — whenever a nonzero
amount is transferred to the beneficiary. A call that has nothing to release
emits nothing, so an indexer never records a release that did not happen.

* **Topics:** `(Symbol, Symbol)` → `(symbol_short!("vest"), symbol_short!("released"))`

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `beneficiary` | `Address` | Address that received the tokens. |
| `releasable` | `i128` | Per-release amount transferred by **this** call. |
| `released_total` | `i128` | Cumulative total released **after** this call (per-release amounts summed so far). |

**Cumulative vs per-release amount.** The payload carries two amounts with
different semantics: `releasable` is the per-release amount — what this single
call transferred — while `released_total` is the cumulative total, the running
sum of every release through this call. For a 1000-token schedule, a first
release of 500 emits `(beneficiary, 500, 500)` and a later release of 250
emits `(beneficiary, 250, 750)`. Use `releasable` for per-call amounts and
`released_total` for progress; do not sum `releasable` yourself.

> The third field (`released_total`) is part of the published payload.
> `docs/events.md` previously listed only two fields; the tuple has always had
> three, so an indexer built from that table would mis-parse it. Track progress
> from `released_total` and the previous event's value rather than summing the
> per-call amounts yourself.

### `cliff_end`

Emitted once when a schedule with a real cliff reaches its cliff ledger. The
check runs in `release`, `withdraw_early`, and `revoke`; the stored flag makes
it idempotent. Schedules with `cliff_ledger == start_ledger` emit nothing.

* **Topics:** `(Symbol, Symbol)` → `(symbol_short!("vest"), symbol_short!("cliff_end"))`

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `beneficiary` | `Address` | The schedule's beneficiary. |
| `timestamp` | `u64` | Ledger timestamp when the cliff was detected. |

### `revoked`

Emitted by `revoke` (admin-only, requires `revocable = true` and not already
revoked).

* **Topics:** `(Symbol, Symbol)` → `(symbol_short!("vest"), symbol_short!("revoked"))`

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `admin` | `Address` | Admin that executed the revocation. |
| `vested` | `i128` | Vested and still claimable at the revocation ledger. |
| `unvested` | `i128` | Unvested remainder returned to the original funder. |

The unvested remainder goes to the **funder** (the address that funded the
schedule at `initialize`), not the current admin, so an admin transfer does not
redirect unvested tokens.

### `adm_xfr`

Emitted by `transfer_admin`.

* **Topics:** `(Symbol, Symbol)` → `(symbol_short!("vest"), symbol_short!("adm_xfr"))`

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_admin` | `Address` | The outgoing administrator. |
| `new_admin` | `Address` | The incoming administrator. |

### `ben_xfr`

Emitted when the administrator transfers beneficiary rights.

* **Topics:** `(Symbol, Symbol)` -> `(symbol_short!("vest"), symbol_short!("ben_xfr"))`

| Field | Rust Type | Description |
| :--- | :--- | :--- |
| `old_beneficiary` | `Address` | Beneficiary before the transfer. |
| `new_beneficiary` | `Address` | Beneficiary after the transfer. |

### `sched_upd` and `vest_acc`

Emitted after a successful vesting-date update or acceleration, respectively. Both carry the
resulting `VestingSchedule` as the payload. The corresponding change is also recorded in schedule
history as `updated` or `accel`.

## TypeScript example

Reading the schedule and submitting a `release` call with
[`@stellar/stellar-sdk`](https://www.npmjs.com/package/@stellar/stellar-sdk):

```ts
import { Contract, rpc, TransactionBuilder, BASE_FEE, Networks } from "@stellar/stellar-sdk";

const server = new rpc.Server("https://soroban-testnet.stellar.org");
const contract = new Contract(VESTING_WALLET_CONTRACT_ID);

// Read-only: get_vesting_overview() via simulation, no signature required.
const overviewTx = new TransactionBuilder(await server.getAccount(callerPublicKey), {
  fee: BASE_FEE,
  networkPassphrase: Networks.TESTNET,
})
  .addOperation(contract.call("get_vesting_overview"))
  .setTimeout(30)
  .build();

const simulated = await server.simulateTransaction(overviewTx);
// simulated.result?.retval decodes to VestingOverview (see the table above).

// Write: release() still requires the beneficiary's signature.
const releaseTx = new TransactionBuilder(await server.getAccount(beneficiaryPublicKey), {
  fee: BASE_FEE,
  networkPassphrase: Networks.TESTNET,
})
  .addOperation(contract.call("release"))
  .setTimeout(30)
  .build();

const prepared = await server.prepareTransaction(releaseTx);
prepared.sign(beneficiaryKeypair);
const sent = await server.sendTransaction(prepared);
```

Replace `VESTING_WALLET_CONTRACT_ID` with the deployed contract address from
`.contract-ids.json` (or the factory's `get_pool`/schedule lookup), and decode
`simulated.result.retval` with `scValToNative` for a plain JS object matching
the `VestingOverview` fields above.

## Errors

`VestingError`: `AlreadyInitialized` (1), `NotInitialized` (2), `NotRevocable` (3),
`AlreadyRevoked` (4, returned by `revoke()` when called a second time on a
schedule that is already revoked), `Unauthorized` (5), `TotalAmountTooLarge` (6),
`ArithmeticOverflow` (7), `InvalidInput` (8), `InsufficientBalance` (9),
`TreasuryNotConfigured` (10), `InvalidAmount` (11), `InvalidSchedule` (12, a
schedule longer than 365 days; see [Schedule limits](#schedule-limits)).

`released_amount` always reflects only tokens actually transferred by
`release()`/`release_all()`/`migrate_schedule` — it is never adjusted by
`revoke()` or `emergency_withdraw()`. `vested_amount` and `releasable`, by
contrast, freeze at the vested amount captured at revoke time (or 0 after
`emergency_withdraw`), per `test_vested_amount_frozen_after_revoke`.

## Deployment caveat

This contract is standalone and `initialize` is **not** bound to the deploying
account, so an uninitialized wallet can be front-run and permanently occupied by
another caller. Deploy and initialize in one atomic transaction and never expose
an uninitialized wallet between transactions.

## Revoke Accounting (Partial Releases)

When `revoke()` executes after one or more partial releases:

- **`vested_amount` (frozen):** Captured and frozen at the revocation ledger (or `0` after `emergency_withdraw`).
- **`released_amount` (unchanged):** Remains equal to the cumulative amount already transferred to the beneficiary prior to revocation.
- **`releasable_amount` (remaining claimable vested tokens):** Computed with saturating subtraction clamped at zero:
  - `releasable_amount = max(0, vested_amount - released_amount)`
- **Unvested / revoked balance:** Any tokens above `vested_amount` are no longer claimable by the beneficiary after revocation; previously released tokens (`released_amount`) are never clawed back.
