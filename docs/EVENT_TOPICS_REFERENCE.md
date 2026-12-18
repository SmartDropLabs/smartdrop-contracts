# SmartDrop Event Topics Reference (#805)

## Factory
- `pool_crt` — Pool created (`pool_id`, `pool_address`, `asset_address`)
- `crt_paus` — Pool creation paused / unpaused (`paused`, `ledger_seq`)
- `list_gap` — Missing pool ID encountered during `list_pools` (`missing_pool_id`, `cursor`)

## Farming Pool
- `staked` / `unstaked` — User stake balance changes
- `cred_wdr` — Accrued credits withdrawn (`user`, `amount`)
- `emrg_wdr` — Emergency withdrawal (`principal_withdrawn`, `banked_credits`)

## Vesting Wallet
- `vest_ini` — Vesting schedule initialized
- `vest_rel` — Vested tokens released
