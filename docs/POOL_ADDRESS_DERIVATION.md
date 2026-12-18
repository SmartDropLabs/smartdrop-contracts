# Deterministic Pool Address Derivation (#758, #814)

The factory derives each farming pool contract address deterministically from:

1. Deployer address: the factory contract address (`env.current_contract_address()`).
2. Salt: 32 bytes consisting of 28 zero bytes followed by the 4-byte big-endian `pool_id` (`pool_salt(pool_id) = [0u8; 28] || pool_id.to_be_bytes()`).

Because `deploy_v2` computes the contract ID from `(network_id, factory_address, salt)`, identical `(factory_address, pool_id)` inputs always map to the same Soroban contract ID regardless of staking asset or timestamp.

## SDK Test Vectors (#814)

Use these exact salt fixtures when testing client-side `deploy_v2` contract address derivation against a known `factory_address` and network passphrase:

| `pool_id` (`u32`) | Big-Endian Hex | 32-Byte `pool_salt` Hex |
| :--- | :--- | :--- |
| `0` | `00000000` | `0x0000000000000000000000000000000000000000000000000000000000000000` |
| `1` | `00000001` | `0x0000000000000000000000000000000000000000000000000000000000000001` |
| `258` (`0x0102`) | `00000102` | `0x0000000000000000000000000000000000000000000000000000000000000102` |

Client SDK assertions:
1. Encode `pool_salt(pool_id)` as 28 `0x00` bytes followed by big-endian `pool_id`.
2. Derive the contract ID via Soroban `HashIdPreimage::ContractId` with `ContractIdPreimage::FromAddress { address: factory_address, salt }` and the target network's `network_id`.
3. Assert the derived address equals `Factory::get_pool(pool_id).address` (verified in `test_deterministic_pool_address_fixture_for_sdk`).
