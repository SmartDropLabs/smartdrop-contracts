# SmartDrop on Stellar (Soroban)

On-chain logic for SmartDrop targets **[Soroban](https://soroban.stellar.org/)** smart contracts written in **Rust** on the **Stellar** network.

## Intended design

- A **factory** contract deploys or registers isolated **farming pool** instances per campaign.
- Pools accept **Stellar assets** (classic or token contracts) for **locks**; participants accrue **airdrop credits** over time from locked amount × duration × configurable rates.
- Use the **Stellar Asset Contract (SAC)** or Soroban token interfaces for trustline-style or contract-held balances, per your issuance model.

## Tooling

- [Soroban CLI](https://developers.stellar.org/docs/tools/developer-tools) (`stellar` / `soroban`)
- Rust + `soroban-sdk` for contract code
- Deploy to **Futurenet** or **Testnet**, then set `NEXT_PUBLIC_FACTORY_CONTRACT_ID` and `NEXT_PUBLIC_SOROBAN_RPC_URL` in the Next.js app

Contract sources live in [`contracts/`](./contracts/), organized as a Cargo
workspace.

## Run one contract's tests

From the `soroban/` workspace directory, pass the contract's Cargo package
name to `cargo test -p`:

```bash
cargo test -p vesting-wallet
```

Other package names include `factory` and `farming-pool`. To run all workspace
contract tests, use `cargo test --workspace`.

## Standalone vesting-wallet deployment

The `vesting-wallet` contract is deployed independently from the factory. Its
`initialize` entry point cannot identify the account that deployed the wallet,
so the first valid initializer permanently controls the resulting schedule.
Deployment tooling must batch deployment and initialization in one atomic
Stellar transaction. Do not expose an uninitialized wallet between those
operations or submit them as separate transactions.

## Batch pool creation (`create_pools_batch`)

`Factory::create_pools_batch` provides strict **all-or-nothing** semantics (#815):
- Empty (`EmptyBatch`) and oversized (`BatchTooLarge`, `> MAX_BATCH_SIZE`) inputs fail before any deployment occurs.
- Every entry in `pools` runs full validation and deployment inside a single Soroban invocation, so any invalid entry or deployment failure rolls back all earlier pools created in the same call with zero partial state persisted.

## Factory read semantics

- `create_pool` treats a non-positive `min_stake_amount` as the default
  `1_000_000` smallest asset units; positive values are retained after bounds
  validation.
- `pool_count` returns `0` after `initialize` and before the first pool is
  created. It returns `NotInitialized` for an uninitialized factory, so a zero
  count is not ambiguous.
- `pool_wasm_hash` is the implementation hash for future pool deployments.
  `upgrade_pool` changes only the selected pool's stored snapshot; read the
  upgraded value from `get_pool(pool_id).wasm_hash` or the `pool_upg` event.
