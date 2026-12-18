#![cfg(test)]

use super::*;
use soroban_sdk::{
    symbol_short,
    testutils::{
        storage::{Instance as _, Persistent as _},
        Address as _, AuthorizedFunction, AuthorizedInvocation, Events as _, Ledger, MockAuth,
        MockAuthInvoke,
    },
    vec, Address, BytesN, Env, IntoVal, String, Symbol,
};

use farming_pool::FarmingPoolClient;

/// A test-only contract that answers SEP-41 `symbol` but has no `balance`
/// entry point. Used to prove `validate_asset` rejects half-implemented token
/// interfaces rather than treating any `symbol` responder as a stake asset
/// (#542).
#[contract]
pub struct SymbolOnlyToken;

#[contractimpl]
impl SymbolOnlyToken {
    pub fn symbol(env: Env) -> soroban_sdk::String {
        soroban_sdk::String::from_str(&env, "FAKE")
    }
}

// The contract crate is `#![no_std]`; these tests assert on `std` collection
// types, so the shim is declared here (same as farming-pool's tests).
extern crate std;

// ── Helpers ───────────────────────────────────────────────────────────────────

struct TestEnv {
    env: Env,
    client: FactoryClient<'static>,
    factory_addr: Address,
    admin: Address,
    wasm_hash: BytesN<32>,
}

/// Real farming-pool WASM, built by `make test` / CI before `cargo test` runs
/// (see the Makefile and .github/workflows/ci.yml). Lets `create_pool`'s
/// tests exercise the actual cross-contract `initialize` call rather than a
/// stub, per #80's acceptance criteria.
mod farming_pool_wasm {
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/farming_pool.wasm");
}

const ADD_I32_WASM: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, 0x01, 0x10, 0x03, 0x60, 0x02, 0x7e, 0x7e, 0x01,
    0x7e, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7e, 0x60, 0x00, 0x00, 0x02, 0x0d, 0x02, 0x01, 0x78, 0x01,
    0x31, 0x00, 0x00, 0x01, 0x76, 0x01, 0x67, 0x00, 0x00, 0x03, 0x04, 0x03, 0x00, 0x01, 0x02, 0x05,
    0x03, 0x01, 0x00, 0x10, 0x06, 0x19, 0x03, 0x7f, 0x01, 0x41, 0x80, 0x80, 0xc0, 0x00, 0x0b, 0x7f,
    0x00, 0x41, 0x80, 0x80, 0xc0, 0x00, 0x0b, 0x7f, 0x00, 0x41, 0x80, 0x80, 0xc0, 0x00, 0x0b, 0x07,
    0x2f, 0x05, 0x06, 0x6d, 0x65, 0x6d, 0x6f, 0x72, 0x79, 0x02, 0x00, 0x03, 0x61, 0x64, 0x64, 0x00,
    0x02, 0x01, 0x5f, 0x00, 0x04, 0x0a, 0x5f, 0x5f, 0x64, 0x61, 0x74, 0x61, 0x5f, 0x65, 0x6e, 0x64,
    0x03, 0x01, 0x0b, 0x5f, 0x5f, 0x68, 0x65, 0x61, 0x70, 0x5f, 0x62, 0x61, 0x73, 0x65, 0x03, 0x02,
    0x0a, 0xe3, 0x01, 0x03, 0xc5, 0x01, 0x02, 0x04, 0x7f, 0x01, 0x7e, 0x23, 0x00, 0x41, 0x20, 0x6b,
    0x22, 0x03, 0x24, 0x00, 0x02, 0x40, 0x20, 0x00, 0x42, 0xff, 0x01, 0x83, 0x42, 0x05, 0x52, 0x20,
    0x01, 0x42, 0xff, 0x01, 0x83, 0x42, 0x05, 0x52, 0x72, 0x45, 0x04, 0x40, 0x20, 0x00, 0x42, 0x20,
    0x88, 0xa7, 0x21, 0x04, 0x20, 0x01, 0x42, 0x20, 0x88, 0xa7, 0x21, 0x05, 0x20, 0x03, 0x42, 0x8e,
    0xd2, 0xa9, 0x13, 0x37, 0x03, 0x08, 0x42, 0x02, 0x21, 0x06, 0x41, 0x01, 0x21, 0x02, 0x03, 0x40,
    0x20, 0x02, 0x04, 0x40, 0x20, 0x02, 0x41, 0x01, 0x6b, 0x21, 0x02, 0x42, 0x8e, 0xd2, 0xa9, 0x13,
    0x21, 0x06, 0x0c, 0x01, 0x0b, 0x0b, 0x20, 0x03, 0x20, 0x06, 0x37, 0x03, 0x10, 0x20, 0x03, 0x41,
    0x10, 0x6a, 0x22, 0x02, 0x41, 0x01, 0x10, 0x03, 0x20, 0x03, 0x20, 0x01, 0x42, 0x80, 0x80, 0x80,
    0x80, 0x70, 0x83, 0x42, 0x05, 0x84, 0x37, 0x03, 0x18, 0x20, 0x03, 0x20, 0x00, 0x42, 0x80, 0x80,
    0x80, 0x80, 0x70, 0x83, 0x42, 0x05, 0x84, 0x37, 0x03, 0x10, 0x20, 0x02, 0x41, 0x02, 0x10, 0x03,
    0x10, 0x00, 0x1a, 0x20, 0x05, 0x41, 0x00, 0x48, 0x20, 0x04, 0x20, 0x05, 0x6a, 0x22, 0x02, 0x20,
    0x04, 0x48, 0x47, 0x0d, 0x01, 0x20, 0x03, 0x41, 0x20, 0x6a, 0x24, 0x00, 0x20, 0x02, 0xad, 0x42,
    0x20, 0x86, 0x42, 0x05, 0x84, 0x0f, 0x0b, 0x00, 0x0b, 0x00, 0x0b, 0x16, 0x00, 0x20, 0x00, 0xad,
    0x42, 0x20, 0x86, 0x42, 0x04, 0x84, 0x20, 0x01, 0xad, 0x42, 0x20, 0x86, 0x42, 0x04, 0x84, 0x10,
    0x01, 0x0b, 0x03, 0x00, 0x01, 0x0b, 0x00, 0x4b, 0x0e, 0x63, 0x6f, 0x6e, 0x74, 0x72, 0x61, 0x63,
    0x74, 0x73, 0x70, 0x65, 0x63, 0x76, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x03, 0x61, 0x64, 0x64, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x61, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x01, 0x62, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00, 0x00, 0x01, 0x00,
    0x00, 0x00, 0x05, 0x00, 0x1e, 0x11, 0x63, 0x6f, 0x6e, 0x74, 0x72, 0x61, 0x63, 0x74, 0x65, 0x6e,
    0x76, 0x6d, 0x65, 0x74, 0x61, 0x76, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x14, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x73, 0x0e, 0x63, 0x6f, 0x6e, 0x74, 0x72, 0x61, 0x63, 0x74, 0x6d, 0x65,
    0x74, 0x61, 0x76, 0x30, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x72, 0x73, 0x76, 0x65,
    0x72, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x06, 0x31, 0x2e, 0x37, 0x34, 0x2e, 0x30, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x72, 0x73, 0x73, 0x64, 0x6b, 0x76, 0x65, 0x72,
    0x00, 0x00, 0x00, 0x33, 0x32, 0x30, 0x2e, 0x30, 0x2e, 0x30, 0x2d, 0x72, 0x63, 0x32, 0x23, 0x37,
    0x63, 0x31, 0x35, 0x34, 0x62, 0x34, 0x66, 0x65, 0x36, 0x61, 0x33, 0x37, 0x64, 0x37, 0x63, 0x61,
    0x37, 0x31, 0x37, 0x37, 0x33, 0x34, 0x32, 0x64, 0x65, 0x64, 0x62, 0x36, 0x39, 0x66, 0x33, 0x31,
    0x30, 0x38, 0x30, 0x39, 0x35, 0x65, 0x66, 0x00,
];

fn upload_farming_pool_wasm(env: &Env) -> BytesN<32> {
    env.deployer().upload_contract_wasm(farming_pool_wasm::WASM)
}

fn upload_replacement_wasm(env: &Env) -> BytesN<32> {
    env.deployer().upload_contract_wasm(ADD_I32_WASM)
}

/// Registers a real SEP-41 token contract and returns its address.
///
/// `create_pool` validates that the staking asset answers the SEP-41
/// interface (#430), so tests must pass a deployed token rather than a bare
/// generated address.
fn test_asset(env: &Env) -> Address {
    env.register_stellar_asset_contract_v2(Address::generate(env))
        .address()
}

/// Builds an initialised factory using the real farming-pool WASM.
fn setup() -> TestEnv {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);

    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let client =
        unsafe { core::mem::transmute::<FactoryClient<'_>, FactoryClient<'static>>(client) };

    TestEnv {
        env,
        client,
        factory_addr,
        admin,
        wasm_hash,
    }
}

/// Builds a registered-but-uninitialised factory: no `initialize` call, so no
/// `Admin`/`WasmHash` instance entries exist. Mirrors farming-pool's
/// `setup_uninitialized` helper.
fn setup_uninitialized() -> (Env, FactoryClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();

    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);

    let client =
        unsafe { core::mem::transmute::<FactoryClient<'_>, FactoryClient<'static>>(client) };

    (env, client)
}

fn setup_with_pool_records(count: u32) -> TestEnv {
    let t = setup();

    t.env.as_contract(&t.factory_addr, || {
        for pool_id in 0..count {
            let record = PoolRecord {
                address: Address::generate(&t.env),
                // Synthetic record written straight to storage — never routed
                // through `create_pool`, so its asset need not be a real token.
                asset: Address::generate(&t.env),
                credit_rate: 100 + pool_id as i128,
                global_multiplier: 1 + pool_id,
                min_lock_period: 10 + pool_id,
                daily_rate: (100 + pool_id as u128) * 17280,
                wasm_hash: soroban_sdk::BytesN::from_array(&t.env, &[0; 32]),
                deprecated: false,
                version: 0,
            };
            t.env
                .storage()
                .persistent()
                .set(&DataKey::Pool(pool_id), &record);
        }
        t.env.storage().instance().set(&DataKey::PoolCount, &count);
    });

    t
}

// ── initialize ────────────────────────────────────────────────────────────────

fn advance_ledgers(env: &Env, by: u32) {
    let current = env.ledger().sequence();
    env.ledger().with_mut(|ledger| {
        ledger.sequence_number = current + by;
    });
}

fn expected_pool_address(env: &Env, factory_addr: &Address, pool_id: u32) -> Address {
    env.as_contract(factory_addr, || {
        env.deployer()
            .with_current_contract(pool_salt(env, pool_id))
            .deployed_address()
    })
}

fn pool_record_ttl(env: &Env, factory_addr: &Address, pool_id: u32) -> u32 {
    env.as_contract(factory_addr, || {
        env.storage().persistent().get_ttl(&DataKey::Pool(pool_id))
    })
}

fn factory_instance_ttl(env: &Env, factory_addr: &Address) -> u32 {
    env.as_contract(factory_addr, || env.storage().instance().get_ttl())
}

#[test]
fn test_initialize_sets_admin() {
    let t = setup();
    assert_eq!(t.client.admin(), t.admin);
}

#[test]
fn test_admin_getter_returns_stored_address() {
    let t = setup();
    assert_eq!(t.client.admin(), t.admin);
}

#[test]
fn test_double_initialize_returns_error() {
    let t = setup();
    assert_eq!(
        t.client.try_initialize(&t.admin, &t.wasm_hash),
        Err(Ok(FactoryError::AlreadyInitialized))
    );
}

#[test]
fn test_initialize_rejects_zero_address_admin() {
    let env = Env::default();
    env.mock_all_auths();
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    let zero_admin = Address::from_string(&soroban_sdk::String::from_str(
        &env,
        "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF",
    ));
    assert_eq!(
        client.try_initialize(&zero_admin, &wasm_hash),
        Err(Ok(FactoryError::InvalidAdmin))
    );
}

// ── NotInitialized guard ──────────────────────────────────────────────────────

#[test]
fn test_admin_uninitialized_returns_not_initialized() {
    let (_env, client) = setup_uninitialized();
    match client.try_admin() {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

#[test]
fn test_pool_wasm_hash_uninitialized_returns_not_initialized() {
    let (_env, client) = setup_uninitialized();
    match client.try_pool_wasm_hash() {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

#[test]
fn test_create_pool_uninitialized_returns_not_initialized() {
    let (env, client) = setup_uninitialized();
    let asset = test_asset(&env);
    match client.try_create_pool(&asset, &1_000u128, &2u32, &86_400u64, &0i128) {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

#[test]
fn test_pool_count_uninitialized_returns_not_initialized() {
    let (_env, client) = setup_uninitialized();
    match client.try_pool_count() {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

#[test]
fn test_get_pool_uninitialized_returns_not_initialized() {
    let (_env, client) = setup_uninitialized();
    // NotInitialized must win over PoolNotFound: the registry does not exist yet.
    match client.try_get_pool(&0u32) {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

#[test]
fn test_list_pools_uninitialized_returns_not_initialized() {
    let (_env, client) = setup_uninitialized();
    match client.try_list_pools(&0u32, &10u32) {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

#[test]
fn test_get_pools_by_asset_uninitialized_returns_not_initialized() {
    let (env, client) = setup_uninitialized();
    let asset = test_asset(&env);
    match client.try_get_pools_by_asset(&asset, &0u32, &10u32) {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

#[test]
fn test_transfer_admin_uninitialized_returns_not_initialized() {
    let (env, client) = setup_uninitialized();
    let new_admin = Address::generate(&env);
    match client.try_transfer_admin(&new_admin) {
        Err(Ok(FactoryError::NotInitialized)) => {}
        _ => panic!("expected FactoryError::NotInitialized"),
    }
}

/// The guard must not fire once `initialize` has seeded the state.
#[test]
fn test_guard_passes_after_initialize() {
    let t = setup();
    assert!(t.client.try_admin().is_ok());
    assert!(t.client.try_pool_wasm_hash().is_ok());
    assert!(t.client.try_pool_count().is_ok());
}

// ── pool_wasm_hash ────────────────────────────────────────────────────────────

#[test]
fn test_pool_wasm_hash_returns_stored_hash() {
    let t = setup();
    assert_eq!(t.client.pool_wasm_hash(), t.wasm_hash);
}

#[test]
fn test_initialize_rejects_zero_wasm_hash() {
    let (env, client) = setup_uninitialized();
    let admin = Address::generate(&env);
    let zero_hash = BytesN::from_array(&env, &[0u8; 32]);
    assert_eq!(
        client.try_initialize(&admin, &zero_hash),
        Err(Ok(FactoryError::InvalidWasmHash))
    );
}

#[test]
fn test_initialize_accepts_u256_max_wasm_hash() {
    let (env, client) = setup_uninitialized();
    let admin = Address::generate(&env);
    let max_hash = BytesN::from_array(&env, &[0xffu8; 32]);
    client.initialize(&admin, &max_hash);
    assert_eq!(client.pool_wasm_hash(), max_hash);
}

#[test]
fn test_set_pool_wasm_hash_rejects_zero_hash() {
    let t = setup();
    let zero_hash = BytesN::from_array(&t.env, &[0u8; 32]);
    assert_eq!(
        t.client.try_set_pool_wasm_hash(&zero_hash),
        Err(Ok(FactoryError::InvalidWasmHash))
    );
}

// #410 — the audit trail for a WASM-hash change is only useful if the event
// carries the *previous* hash as well as the new one: without the old hash an
// operator cannot tell which build was live before the change, so a rollback
// decision has nothing to verify against. This pins both hashes in the emitted
// event so a future edit to the payload cannot silently drop the old value.
#[test]
fn test_set_pool_wasm_hash_event_carries_old_and_new_hash() {
    let t = setup();
    let original_hash = t.wasm_hash.clone();
    let new_hash = upload_replacement_wasm(&t.env);

    t.client.set_pool_wasm_hash(&new_hash);

    assert_eq!(
        t.env.events().all(),
        vec![
            &t.env,
            (
                t.factory_addr.clone(),
                vec![
                    &t.env,
                    symbol_short!("factory").into_val(&t.env),
                    symbol_short!("wasm_set").into_val(&t.env),
                ],
                (original_hash, new_hash).into_val(&t.env),
            )
        ]
    );
}

#[test]
fn test_set_pool_wasm_hash_event_old_hash_matches_superseded_value() {
    let t = setup();
    let first_hash = upload_replacement_wasm(&t.env);
    let second_hash = BytesN::from_array(&t.env, &[7u8; 32]);

    t.client.set_pool_wasm_hash(&first_hash);
    t.client.set_pool_wasm_hash(&second_hash);

    // `events().all()` only reflects the most recent top-level call, so only
    // the second `set_pool_wasm_hash` invocation's event is present here. It
    // must report the first change's value as the old hash, not the
    // factory's original hash.
    assert_eq!(
        t.env.events().all(),
        vec![
            &t.env,
            (
                t.factory_addr.clone(),
                vec![
                    &t.env,
                    symbol_short!("factory").into_val(&t.env),
                    symbol_short!("wasm_set").into_val(&t.env),
                ],
                (first_hash, second_hash).into_val(&t.env),
            )
        ],
        "the second event must pair the superseded hash with the new one"
    );
}

// ── pool_count ────────────────────────────────────────────────────────────────

#[test]
fn test_pool_count_zero_after_initialize() {
    let t = setup();
    assert_eq!(t.client.pool_count(), 0);
}

// ── get_pool ──────────────────────────────────────────────────────────────────

#[test]
fn test_get_pool_returns_error_on_missing_id() {
    let t = setup();
    assert_eq!(
        t.client.try_get_pool(&0u32),
        Err(Ok(FactoryError::PoolNotFound))
    );
}

#[test]
fn test_list_pools_returns_first_page() {
    let t = setup_with_pool_records(25);
    let page = t.client.list_pools(&0u32, &10u32);

    assert_eq!(page.records.len(), 10);
    assert_eq!(page.next_start_id, 10);
    assert_eq!(page.total, 25);
    assert!(page.has_more);

    assert_eq!(
        page.records
            .get(0)
            .map(|record| (record.0, record.1.credit_rate)),
        Some((0, 100))
    );
    assert_eq!(
        page.records
            .get(9)
            .map(|record| (record.0, record.1.credit_rate)),
        Some((9, 109))
    );
}

#[test]
fn test_list_pools_returns_second_page() {
    let t = setup_with_pool_records(25);
    let page = t.client.list_pools(&10u32, &10u32);

    assert_eq!(page.records.len(), 10);
    assert_eq!(page.next_start_id, 20);
    assert_eq!(page.total, 25);
    assert!(page.has_more);
    assert_eq!(page.records.get(0).map(|record| record.0), Some(10));
    assert_eq!(page.records.get(9).map(|record| record.0), Some(19));
}

#[test]
fn test_list_pools_returns_partial_last_page() {
    let t = setup_with_pool_records(MAX_LIST_POOLS_LIMIT + 5);
    let page = t.client.list_pools(&MAX_LIST_POOLS_LIMIT, &10u32);

    assert_eq!(page.records.len(), 5);
    assert_eq!(page.next_start_id, MAX_LIST_POOLS_LIMIT + 5);
    assert_eq!(page.total, MAX_LIST_POOLS_LIMIT + 5);
    assert!(!page.has_more);
    assert_eq!(
        page.records.get(0).map(|record| record.0),
        Some(MAX_LIST_POOLS_LIMIT)
    );
    assert_eq!(
        page.records.get(4).map(|record| record.0),
        Some(MAX_LIST_POOLS_LIMIT + 4)
    );
}

#[test]
fn test_list_pools_returns_empty_when_start_is_beyond_count() {
    let t = setup_with_pool_records(3);
    let page = t.client.list_pools(&10u32, &5u32);

    assert_eq!(page.records.len(), 0);
    assert_eq!(page.next_start_id, 3);
    assert_eq!(page.total, 3);
    assert!(!page.has_more);
}

#[test]
fn test_list_pools_returns_empty_when_start_equals_count() {
    let t = setup_with_pool_records(3);
    let page = t.client.list_pools(&3u32, &5u32);

    assert_eq!(page.records.len(), 0);
    assert_eq!(page.next_start_id, 3);
    assert_eq!(page.total, 3);
    assert!(!page.has_more);
}

#[test]
fn test_list_pools_caps_limit_at_twenty() {
    let t = setup_with_pool_records(MAX_LIST_POOLS_LIMIT + 5);
    let page = t.client.list_pools(&0u32, &100u32);

    assert_eq!(page.records.len(), MAX_LIST_POOLS_LIMIT);
    assert_eq!(page.next_start_id, MAX_LIST_POOLS_LIMIT);
    assert_eq!(page.total, MAX_LIST_POOLS_LIMIT + 5);
    assert!(page.has_more);
    assert_eq!(
        page.records.get(MAX_LIST_POOLS_LIMIT - 1).map(|record| record.0),
        Some(MAX_LIST_POOLS_LIMIT - 1)
    );
}

#[test]
fn test_list_pools_has_more_flag_accuracy() {
    let t = setup_with_pool_records(5);

    // First page (limit 3 of 5) -> has_more is true
    let page1 = t.client.list_pools(&0u32, &3u32);
    assert_eq!(page1.records.len(), 3);
    assert_eq!(page1.next_start_id, 3);
    assert!(page1.has_more);

    // Next page (start 3, limit 3 of 5) -> has_more is false (reaches end: 5)
    let page2 = t.client.list_pools(&page1.next_start_id, &3u32);
    assert_eq!(page2.records.len(), 2);
    assert_eq!(page2.next_start_id, 5);
    assert!(!page2.has_more);
}

// ── get_pools_by_asset ────────────────────────────────────────────────────────

#[test]
fn test_get_pools_by_asset_returns_empty_when_no_pools() {
    let t = setup();
    let asset = test_asset(&t.env);
    let page = t.client.get_pools_by_asset(&asset, &0u32, &10u32);
    assert_eq!(
        page.records.len(),
        0,
        "expected no pools for a fresh factory"
    );
}

// ── transfer_admin ────────────────────────────────────────────────────────────

#[test]
fn test_transfer_admin_changes_admin() {
    let t = setup();
    let new_admin = Address::generate(&t.env);
    t.client.transfer_admin(&new_admin);

    assert_eq!(
        t.env.auths(),
        [(
            t.admin.clone(),
            AuthorizedInvocation {
                function: AuthorizedFunction::Contract((
                    t.factory_addr.clone(),
                    Symbol::new(&t.env, "transfer_admin"),
                    (&new_admin,).into_val(&t.env),
                )),
                sub_invocations: [].into(),
            },
        )]
    );
    assert_eq!(t.client.admin(), new_admin);
}

#[test]
fn test_transfer_admin_non_admin_rejected() {
    let t = setup();
    let new_admin = Address::generate(&t.env);
    let not_admin = Address::generate(&t.env);
    let args = (&new_admin,).into_val(&t.env);
    let invoke = MockAuthInvoke {
        contract: &t.factory_addr,
        fn_name: "transfer_admin",
        args,
        sub_invokes: &[],
    };
    let result = t
        .client
        .mock_auths(&[MockAuth {
            address: &not_admin,
            invoke: &invoke,
        }])
        .try_transfer_admin(&new_admin);

    assert!(
        result.is_err(),
        "only the current admin may transfer admin rights"
    );
    assert_eq!(t.client.admin(), t.admin);
}

#[test]
fn test_transfer_admin_rejects_zero_address() {
    // #329: handing the factory to the zero address would permanently lock
    // it, so the transfer must be rejected and the admin left unchanged.
    let t = setup();
    let zero_admin = Address::from_string(&soroban_sdk::String::from_str(
        &t.env,
        "GAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAWHF",
    ));
    assert_eq!(
        t.client.try_transfer_admin(&zero_admin),
        Err(Ok(FactoryError::InvalidAdmin))
    );
    assert_eq!(t.client.admin(), t.admin);
    assert_eq!(t.client.admin_transfer_count(), 0);
}

#[test]
fn test_transfer_admin_emits_event_with_old_and_new_admin() {
    let t = setup();
    let new_admin = Address::generate(&t.env);
    t.client.transfer_admin(&new_admin);

    assert_eq!(
        t.env.events().all(),
        vec![
            &t.env,
            (
                t.factory_addr.clone(),
                vec![
                    &t.env,
                    symbol_short!("factory").into_val(&t.env),
                    symbol_short!("adm_xfr").into_val(&t.env),
                ],
                (t.admin.clone(), new_admin.clone()).into_val(&t.env),
            )
        ]
    );
}

// ── upgrade_pool ──────────────────────────────────────────────────────────────

#[test]
fn test_upgrade_pool_hot_swaps_registered_pool_without_changing_factory_hash() {
    let t = setup();
    let original_factory_hash = t.client.pool_wasm_hash();
    let pool_id = t
        .client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &10u64, &0i128);
    let pool_addr = t.client.get_pool(&pool_id).address;

    let new_wasm_hash = upload_replacement_wasm(&t.env);
    t.client.upgrade_pool(&pool_id, &new_wasm_hash);

    assert_eq!(
        t.env.events().all(),
        vec![
            &t.env,
            (
                pool_addr.clone(),
                vec![
                    &t.env,
                    symbol_short!("pool").into_val(&t.env),
                    symbol_short!("upgraded").into_val(&t.env),
                ],
                (original_factory_hash.clone(), new_wasm_hash.clone()).into_val(&t.env),
            ),
            (
                t.factory_addr.clone(),
                vec![
                    &t.env,
                    symbol_short!("factory").into_val(&t.env),
                    symbol_short!("pool_upg").into_val(&t.env),
                ],
                (
                    pool_id,
                    pool_addr.clone(),
                    t.wasm_hash.clone(),
                    new_wasm_hash.clone()
                )
                    .into_val(&t.env),
            )
        ]
    );

    assert_eq!(
        t.client.pool_wasm_hash(),
        original_factory_hash,
        "pool-by-pool upgrades must not replace the factory default hash"
    );
    assert_eq!(
        pool_record_ttl(&t.env, &t.factory_addr, pool_id),
        TTL_EXTEND_TO
    );
    let record = t.client.get_pool(&pool_id);
    assert_eq!(record.address, pool_addr);
}

#[test]
fn test_upgrade_pool_same_hash_returns_pool_upgrade_failed() {
    let t = setup();
    let pool_id = t
        .client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &10u64, &0i128);

    assert_eq!(
        t.client.try_upgrade_pool(&pool_id, &t.wasm_hash),
        Err(Ok(FactoryError::PoolUpgradeFailed))
    );
}

#[test]
fn test_upgrade_pool_missing_pool_returns_not_found() {
    let t = setup();
    let new_wasm_hash = t.wasm_hash.clone();
    assert_eq!(
        t.client.try_upgrade_pool(&0u32, &new_wasm_hash),
        Err(Ok(FactoryError::PoolNotFound))
    );
}

#[test]
fn test_upgrade_pool_requires_factory_admin_auth() {
    let t = setup();
    let pool_id = t
        .client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &10u64, &0i128);

    let not_admin = Address::generate(&t.env);
    let new_wasm_hash = t.wasm_hash.clone();
    let args = (&pool_id, &new_wasm_hash).into_val(&t.env);
    let invoke = MockAuthInvoke {
        contract: &t.factory_addr,
        fn_name: "upgrade_pool",
        args,
        sub_invokes: &[],
    };
    let result = t
        .client
        .mock_auths(&[MockAuth {
            address: &not_admin,
            invoke: &invoke,
        }])
        .try_upgrade_pool(&pool_id, &new_wasm_hash);

    assert!(result.is_err(), "only the factory admin may upgrade pools");
}

#[contract]
struct NonUpgradableContract;

#[contractimpl]
impl NonUpgradableContract {
    pub fn dummy(_env: Env) -> bool {
        true
    }
}

#[test]
fn test_upgrade_pool_non_upgradable_pool_returns_pool_upgrade_failed() {
    let t = setup();
    let non_upgradable_addr = t.env.register(NonUpgradableContract, ());
    let fake_record = PoolRecord {
        address: non_upgradable_addr,
        asset: test_asset(&t.env),
        credit_rate: 100,
        global_multiplier: 1,
        min_lock_period: 10,
        daily_rate: 100 * 17280,
        wasm_hash: soroban_sdk::BytesN::from_array(&t.env, &[0; 32]),
        deprecated: false,
        version: 0,
    };
    t.env.as_contract(&t.factory_addr, || {
        t.env
            .storage()
            .persistent()
            .set(&DataKey::Pool(99), &fake_record);
    });

    let new_wasm_hash = upload_replacement_wasm(&t.env);
    let result = t.client.try_upgrade_pool(&99u32, &new_wasm_hash);
    assert_eq!(result, Err(Ok(FactoryError::PoolUpgradeFailed)));
}

// ── create_pool auth gate ─────────────────────────────────────────────────────

#[test]
fn test_create_pool_rejects_missing_pool_wasm_hash() {
    let env = Env::default();
    let admin = Address::generate(&env);
    let wasm_hash = BytesN::from_array(&env, &[0xABu8; 32]);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);

    env.mock_all_auths();
    client.initialize(&admin, &wasm_hash);

    // This factory points at a hash that was never uploaded, so deployment must fail.
    let env2 = Env::default();
    let factory_addr2 = env2.register(Factory, ());
    let client2 = FactoryClient::new(&env2, &factory_addr2);
    let wasm_hash2 = BytesN::from_array(&env2, &[0xABu8; 32]);
    env2.mock_all_auths();
    client2.initialize(&admin, &wasm_hash2);

    let asset = test_asset(&env2);
    let result = client2.try_create_pool(&asset, &17_280_000u128, &2u32, &86_400u64, &0i128);
    assert!(
        result.is_err(),
        "create_pool must reject an unknown pool WASM hash"
    );
}

// ── Deployment tests (require pre-built farming-pool WASM) ───────────────────

#[test]
fn test_create_pool_returns_incrementing_ids() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let id_a = client.create_pool(&test_asset(&env), &8_640_000u128, &2u32, &100u64, &0i128);
    let id_b = client.create_pool(&test_asset(&env), &17_280_000u128, &3u32, &200u64, &0i128);
    assert_eq!(id_a, 0);
    assert_eq!(id_b, 1);
    assert_eq!(client.pool_count(), 2);
}

#[test]
fn test_create_pools_batch_returns_ids_and_registers_every_pool() {
    let t = setup();
    let asset_a = test_asset(&t.env);
    let asset_b = test_asset(&t.env);
    let pools = vec![
        &t.env,
        PoolParams {
            asset: asset_a.clone(),
            daily_rate: 17_280_000,
            global_multiplier: 2,
            min_lock_period: 100,
            min_stake_amount: 1_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        },
        PoolParams {
            asset: asset_b.clone(),
            daily_rate: 34_560_000,
            global_multiplier: 3,
            min_lock_period: 200,
            min_stake_amount: 2_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        },
    ];

    let ids = t.client.create_pools_batch(&pools);

    assert_eq!(ids, vec![&t.env, 0, 1]);
    assert_eq!(t.client.pool_count(), 2);
    assert_eq!(t.client.get_pool(&0).asset, asset_a);
    assert_eq!(t.client.get_pool(&1).asset, asset_b);
}

#[test]
fn test_create_pools_batch_rolls_back_when_any_pool_is_invalid() {
    let t = setup();
    let pools = vec![
        &t.env,
        PoolParams {
            asset: test_asset(&t.env),
            daily_rate: 17_280_000,
            global_multiplier: 2,
            min_lock_period: 100,
            min_stake_amount: 1_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        },
        PoolParams {
            asset: test_asset(&t.env),
            daily_rate: 17_280_000,
            global_multiplier: 0,
            min_lock_period: 100,
            min_stake_amount: 1_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        },
    ];

    assert_eq!(
        t.client.try_create_pools_batch(&pools),
        Err(Ok(FactoryError::InvalidGlobalMultiplier))
    );
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pools_batch_rejects_more_than_max_batch_size() {
    let t = setup();
    let mut pools = vec![&t.env];
    for _ in 0..=MAX_BATCH_SIZE {
        pools.push_back(PoolParams {
            asset: test_asset(&t.env),
            daily_rate: 17_280_000,
            global_multiplier: 2,
            min_lock_period: 100,
            min_stake_amount: 1_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        });
    }

    assert_eq!(
        t.client.try_create_pools_batch(&pools),
        Err(Ok(FactoryError::BatchTooLarge))
    );
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pools_batch_accepts_exactly_max_batch_size() {
    let t = setup();
    let mut pools = vec![&t.env];
    for _ in 0..MAX_BATCH_SIZE {
        pools.push_back(PoolParams {
            asset: test_asset(&t.env),
            daily_rate: 17_280_000,
            global_multiplier: 2,
            min_lock_period: 100,
            min_stake_amount: 1_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        });
    }

    let ids = t.client.create_pools_batch(&pools);
    assert_eq!(ids.len(), MAX_BATCH_SIZE);
    assert_eq!(t.client.pool_count(), MAX_BATCH_SIZE);
}

#[test]
fn test_get_pool_returns_correct_record() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let asset = test_asset(&env);
    let id = client.create_pool(&asset, &4_320_000u128, &2u32, &50u64, &0i128);
    let record = client.get_pool(&id);
    assert_eq!(record.asset, asset);
    assert_eq!(record.credit_rate, 250);
    assert_eq!(record.global_multiplier, 2);
    assert_eq!(record.min_lock_period, 50u32);
}

#[test]
fn test_get_pools_by_asset_returns_matching_ids() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let asset_a = test_asset(&env);
    let asset_b = test_asset(&env);

    let id_0 = client.create_pool(&asset_a, &1_728_000u128, &2u32, &10u64, &0i128);
    let id_1 = client.create_pool(&asset_b, &3_456_000u128, &2u32, &20u64, &0i128);
    let id_2 = client.create_pool(&asset_a, &5_184_000u128, &2u32, &30u64, &0i128);

    let by_a = client.get_pools_by_asset(&asset_a, &0u32, &10u32);
    assert_eq!(by_a.records.len(), 2);
    assert_eq!(by_a.records.get(0).map(|r| r.0), Some(id_0));
    assert_eq!(by_a.records.get(1).map(|r| r.0), Some(id_2));

    let by_b = client.get_pools_by_asset(&asset_b, &0u32, &10u32);
    assert_eq!(by_b.records.len(), 1);
    assert_eq!(by_b.records.get(0).map(|r| r.0), Some(id_1));
}

#[test]
fn test_get_pools_by_asset_unknown_asset_returns_empty() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    client.create_pool(&test_asset(&env), &1_728_000u128, &2u32, &10u64, &0i128);
    let unknown = Address::generate(&env);
    let result = client.get_pools_by_asset(&unknown, &0u32, &10u32);
    assert_eq!(result.records.len(), 0);
}

#[test]
fn test_get_pools_by_asset_paginates_large_matching_registry() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    // Create 25 pools all sharing the same asset
    let asset = test_asset(&env);
    for i in 0..25 {
        client.create_pool(
            &asset,
            &(1_728_000 + i as u128 * 17_280),
            &2u32,
            &(10 + i as u64),
            &0i128,
        );
    }

    // First page should return 20 records
    let page1 = client.get_pools_by_asset(&asset, &0u32, &20u32);
    assert_eq!(page1.records.len(), 20);
    assert_eq!(page1.records.get(0).map(|r| r.0), Some(0));
    assert_eq!(page1.records.get(19).map(|r| r.0), Some(19));
    assert_eq!(page1.next_start_id, 20);
    assert_eq!(page1.total, 25);

    // Second page should return remaining 5 records
    let page2 = client.get_pools_by_asset(&asset, &page1.next_start_id, &20u32);
    assert_eq!(page2.records.len(), 5);
    assert_eq!(page2.records.get(0).map(|r| r.0), Some(20));
    assert_eq!(page2.records.get(4).map(|r| r.0), Some(24));
    assert_eq!(page2.next_start_id, 25);
    assert_eq!(page2.total, 25);

    // Third page should be empty
    let page3 = client.get_pools_by_asset(&asset, &page2.next_start_id, &20u32);
    assert_eq!(page3.records.len(), 0);
    assert_eq!(page3.next_start_id, 25);
    assert_eq!(page3.total, 25);
}

#[test]
fn test_get_pools_by_asset_bounds_scan_for_sparse_matches() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let sparse_asset = test_asset(&env);
    let other_asset = test_asset(&env);
    for i in 0..500 {
        let asset = if i == 499 {
            sparse_asset.clone()
        } else {
            other_asset.clone()
        };
        client.create_pool(
            &asset,
            &(1_728_000 + i as u128 * 17_280),
            &2u32,
            &(10 + i as u64),
            &0i128,
        );
    }

    let page = client.get_pools_by_asset(&sparse_asset, &0u32, &20u32);

    assert_eq!(page.records.len(), 0);
    assert_eq!(page.next_start_id, 50);
    assert_eq!(page.total, 500);
}

#[test]
fn test_get_pools_by_asset_can_page_sparse_matches_to_completion() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let sparse_asset = test_asset(&env);
    let other_asset = test_asset(&env);
    for i in 0..500 {
        let asset = if i == 250 || i == 499 {
            sparse_asset.clone()
        } else {
            other_asset.clone()
        };
        client.create_pool(
            &asset,
            &(1_728_000 + i as u128 * 17_280),
            &2u32,
            &(10 + i as u64),
            &0i128,
        );
    }

    let mut start_id = 0u32;
    let mut found_ids: Vec<u32> = vec![&env];

    loop {
        let page = client.get_pools_by_asset(&sparse_asset, &start_id, &20u32);
        for idx in 0..page.records.len() {
            found_ids.push_back(page.records.get(idx).unwrap().0);
        }
        if page.next_start_id == page.total {
            break;
        }
        start_id = page.next_start_id;
    }

    assert_eq!(found_ids.len(), 2);
    assert_eq!(found_ids.get(0), Some(250));
    assert_eq!(found_ids.get(1), Some(499));
}

#[test]
fn test_get_pools_by_asset_range_custom_scan_limit() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let sparse_asset = test_asset(&env);
    let other_asset = test_asset(&env);
    for i in 0..100 {
        let asset = if i == 90 {
            sparse_asset.clone()
        } else {
            other_asset.clone()
        };
        client.create_pool(
            &asset,
            &(1_728_000 + i as u128 * 17_280),
            &2u32,
            &(10 + i as u64),
            &0i128,
        );
    }

    // With a scan_limit of 50, first call should only scan 0..50
    let page1 = client.get_pools_by_asset_range(&sparse_asset, &0u32, &50u32, &20u32);
    assert_eq!(page1.records.len(), 0);
    assert_eq!(page1.next_start_id, 50);

    // Second call scanning 50..100 should find the match at 90
    let page2 =
        client.get_pools_by_asset_range(&sparse_asset, &page1.next_start_id, &50u32, &20u32);
    assert_eq!(page2.records.len(), 1);
    assert_eq!(page2.records.get(0).unwrap().0, 90);
    assert_eq!(page2.next_start_id, 100);
}

#[test]
fn test_create_pool_emits_pool_crtd_event() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    client.create_pool(&test_asset(&env), &5_184_000u128, &2u32, &30u64, &0i128);
    assert!(
        !env.events().all().events().is_empty(),
        "expected pool_crtd event"
    );
}

#[test]
fn test_multiple_pools_stored_independently() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let wasm_hash = upload_farming_pool_wasm(&env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);
    let asset_a = test_asset(&env);
    let asset_b = test_asset(&env);
    let id_a = client.create_pool(&asset_a, &1_728_000u128, &2u32, &10u64, &0i128);
    let id_b = client.create_pool(&asset_b, &3_456_000u128, &2u32, &20u64, &0i128);
    let rec_a = client.get_pool(&id_a);
    let rec_b = client.get_pool(&id_b);
    assert_eq!(rec_a.asset, asset_a);
    assert_eq!(rec_b.asset, asset_b);
    assert_ne!(rec_a.address, rec_b.address);
}

#[test]
fn test_create_pool_rejects_unmatched_non_admin_auth() {
    let t = setup();
    let not_admin = Address::generate(&t.env);
    let asset = test_asset(&t.env);
    let args = (&asset, 17_280_000u128, 2u32, 86_400u64, 0i128).into_val(&t.env);
    let invoke = MockAuthInvoke {
        contract: &t.factory_addr,
        fn_name: "create_pool",
        args,
        sub_invokes: &[],
    };
    let result = t
        .client
        .mock_auths(&[MockAuth {
            address: &not_admin,
            invoke: &invoke,
        }])
        .try_create_pool(&asset, &17_280_000u128, &2u32, &86_400u64, &0i128);

    assert!(
        result.is_err(),
        "create_pool must require the stored admin auth"
    );
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_increments_count_after_each_pool() {
    let t = setup();

    assert_eq!(t.client.pool_count(), 0);
    let id_a = t
        .client
        .create_pool(&test_asset(&t.env), &8_640_000u128, &2u32, &100u64, &0i128);
    assert_eq!(id_a, 0);
    assert_eq!(t.client.pool_count(), 1);

    let id_b = t
        .client
        .create_pool(&test_asset(&t.env), &17_280_000u128, &2u32, &200u64, &0i128);
    assert_eq!(id_b, 1);
    assert_eq!(t.client.pool_count(), 2);
}

#[test]
fn test_create_pool_returns_typed_error_when_pool_count_overflows() {
    let t = setup();

    t.env.as_contract(&t.factory_addr, || {
        t.env
            .storage()
            .instance()
            .set(&DataKey::PoolCount, &u32::MAX);
    });

    let result =
        t.client
            .try_create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &100u64, &0i128);

    assert_eq!(result, Err(Ok(FactoryError::PoolCountOverflow)));
    assert_eq!(t.client.pool_count(), u32::MAX);
    assert!(!t.env.as_contract(&t.factory_addr, || {
        t.env.storage().persistent().has(&DataKey::Pool(u32::MAX))
    }));
}

#[test]
fn test_create_pool_uses_deterministic_pool_addresses() {
    let t = setup();
    let asset = test_asset(&t.env);
    let expected_before = expected_pool_address(&t.env, &t.factory_addr, 0);
    let expected_again = expected_pool_address(&t.env, &t.factory_addr, 0);

    let id = t
        .client
        .create_pool(&asset, &4_320_000u128, &2u32, &50u64, &0i128);
    let record = t.client.get_pool(&id);

    assert_eq!(id, 0);
    assert_eq!(expected_before, expected_again);
    assert_eq!(record.address, expected_before);
}

#[test]
fn test_deterministic_pool_address_fixture_for_sdk() {
    let t = setup();

    // Known salt byte vectors documented in docs/POOL_ADDRESS_DERIVATION.md (#814).
    let expected_salt_0 = [0u8; 32];
    let mut expected_salt_1 = [0u8; 32];
    expected_salt_1[31] = 1;
    let mut expected_salt_258 = [0u8; 32];
    expected_salt_258[30] = 0x01;
    expected_salt_258[31] = 0x02;

    assert_eq!(
        pool_salt(&t.env, 0),
        BytesN::from_array(&t.env, &expected_salt_0)
    );
    assert_eq!(
        pool_salt(&t.env, 1),
        BytesN::from_array(&t.env, &expected_salt_1)
    );
    assert_eq!(
        pool_salt(&t.env, 258),
        BytesN::from_array(&t.env, &expected_salt_258)
    );

    // Distinct assets derive identical addresses for the same (factory, pool_id) fixture.
    let asset0 = test_asset(&t.env);
    let asset1 = test_asset(&t.env);
    let pred0 = expected_pool_address(&t.env, &t.factory_addr, 0);
    let pred1 = expected_pool_address(&t.env, &t.factory_addr, 1);

    let id0 = t
        .client
        .create_pool(&asset0, &4_320_000u128, &2u32, &50u64, &0i128);
    let id1 = t
        .client
        .create_pool(&asset1, &4_320_000u128, &2u32, &50u64, &0i128);
    assert_eq!(t.client.get_pool(&id0).address, pred0);
    assert_eq!(t.client.get_pool(&id1).address, pred1);
    assert_ne!(pred0, pred1);
}

#[test]
fn test_create_pool_rejects_zero_daily_rate() {
    let t = setup();
    let asset = test_asset(&t.env);

    // Below LEDGERS_PER_DAY (17_280), the daily_rate -> credit_rate conversion
    // truncates to zero, which FarmingPool::initialize would reject anyway
    // (credit_rate must be > 0) — create_pool must catch this itself rather
    // than deploying a pool that can never be initialized.
    let result = t
        .client
        .try_create_pool(&asset, &0u128, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidCreditRate)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_dust_minimum_stake() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &25u64, &1i128);

    assert_eq!(result, Err(Ok(FactoryError::InvalidMinStakeAmount)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_daily_rate_below_ledgers_per_day() {
    let t = setup();
    let asset = test_asset(&t.env);

    // Any daily_rate below LEDGERS_PER_DAY (17_280) is rejected to prevent
    // over-accrual: ceiling division would map it to credit_rate = 1 (identical
    // to LEDGERS_PER_DAY), rewarding more than the caller intended. See #600.
    let result = t
        .client
        .try_create_pool(&asset, &17_279u128, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidCreditRate)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_global_multiplier_below_one() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &0u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidGlobalMultiplier)));
}

#[test]
fn test_create_pool_rejects_global_multiplier_above_max() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &1_001u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidGlobalMultiplier)));
}

#[test]
fn test_create_pool_rejects_daily_rate_exceeding_max_credit_rate() {
    let t = setup();
    let asset = test_asset(&t.env);

    // 100_000_001 * 17_280 yields credit_rate 100_000_001, exceeding MAX_CREDIT_RATE (100_000_000).
    let excessive_daily_rate = 100_000_001u128 * 17_280u128;
    let result = t
        .client
        .try_create_pool(&asset, &excessive_daily_rate, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidCreditRate)));
}

#[test]
fn test_create_pool_rejects_daily_rate_above_max_daily_rate() {
    let t = setup();
    let asset = test_asset(&t.env);

    // MAX_DAILY_RATE = MAX_CREDIT_RATE * LEDGERS_PER_DAY = 1_728_000_000_000.
    let above_max = 1_728_000_000_001u128;
    let result = t
        .client
        .try_create_pool(&asset, &above_max, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidCreditRate)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_accepts_daily_rate_exactly_at_max_daily_rate() {
    let t = setup();
    let asset = test_asset(&t.env);

    let at_max = 1_728_000_000_000u128;
    let pool_id = t.client.create_pool(&asset, &at_max, &2u32, &25u64, &0i128);
    let record = t.client.get_pool(&pool_id);
    assert_eq!(record.daily_rate, at_max);
    assert_eq!(record.credit_rate, 100_000_000);
}

#[test]
fn test_create_pool_rejects_min_lock_period_out_of_u32_range() {
    let t = setup();
    let asset = test_asset(&t.env);

    let too_large = (u32::MAX as u64) + 1;
    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &too_large, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::MinLockPeriodOutOfRange)));
}

#[test]
fn test_create_pool_rejects_min_lock_period_above_ceiling() {
    let t = setup();
    let asset = test_asset(&t.env);

    let above_ceiling = (MAX_MIN_LOCK_PERIOD as u64) + 1;
    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &above_ceiling, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::MinLockPeriodAboveCeiling)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_accepts_min_lock_period_exactly_at_ceiling() {
    let t = setup();
    let asset = test_asset(&t.env);

    let pool_id = t.client.create_pool(
        &asset,
        &1_728_000u128,
        &2u32,
        &(MAX_MIN_LOCK_PERIOD as u64),
        &0i128,
    );
    let record = t.client.get_pool(&pool_id);
    assert_eq!(record.min_lock_period, MAX_MIN_LOCK_PERIOD);
}

#[test]
fn test_create_pool_rejects_zero_daily_rate_at_api_boundary() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t
        .client
        .try_create_pool(&asset, &0u128, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidCreditRate)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_min_stake_amount_above_max_before_defaulting() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t.client.try_create_pool(
        &asset,
        &1_728_000u128,
        &2u32,
        &25u64,
        &(MAX_STAKE_AMOUNT + 1),
    );
    assert_eq!(result, Err(Ok(FactoryError::InvalidMinStakeAmount)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_zero_min_lock_period() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &0u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::MinLockPeriodTooShort)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_factory_address_as_asset() {
    let t = setup();

    let result = t
        .client
        .try_create_pool(&t.factory_addr, &1_728_000u128, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidAsset)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_min_stake_amount_below_negative_max() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t.client.try_create_pool(
        &asset,
        &1_728_000u128,
        &2u32,
        &25u64,
        &(0i128 - MAX_STAKE_AMOUNT - 1),
    );
    assert_eq!(result, Err(Ok(FactoryError::InvalidMinStakeAmount)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_i128_min_min_stake_amount() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &25u64, &i128::MIN);
    assert_eq!(result, Err(Ok(FactoryError::InvalidMinStakeAmount)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_asset_equal_to_admin() {
    let t = setup();
    let asset = test_asset(&t.env);

    // Point the factory admin at the token contract so `asset == admin`, then
    // confirm the pool is refused rather than deployed with a token-controlled
    // admin (#541).
    t.client.transfer_admin(&asset);
    t.env.mock_all_auths();

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidAsset)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_asset_without_balance_entry_point() {
    let t = setup();
    let asset = t.env.register(SymbolOnlyToken, ());

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &25u64, &0i128);
    assert_eq!(result, Err(Ok(FactoryError::InvalidAsset)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pools_batch_rejects_empty_batch() {
    let t = setup();

    let result = t.client.try_create_pools_batch(&vec![&t.env]);
    assert_eq!(result, Err(Ok(FactoryError::EmptyBatch)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_non_token_asset() {
    let t = setup();
    // A bare generated address is not a deployed SEP-41 token contract, so it
    // cannot answer the interface probe and must be rejected (#430).
    let asset = Address::generate(&t.env);

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &25u64, &0i128);

    assert_eq!(result, Err(Ok(FactoryError::InvalidAsset)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_rejects_contract_without_sep41_interface() {
    let t = setup();
    // The factory itself is a real deployed contract, but it exposes no SEP-41
    // read entry point, so it must not pass token validation either.
    let asset = t.factory_addr.clone();

    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &25u64, &0i128);

    assert_eq!(result, Err(Ok(FactoryError::InvalidAsset)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_accepts_sep41_token_asset() {
    let t = setup();
    let asset = test_asset(&t.env);

    let pool_id = t
        .client
        .create_pool(&asset, &1_728_000u128, &2u32, &25u64, &0i128);

    assert_eq!(t.client.get_pool(&pool_id).asset, asset);
    assert_eq!(t.client.pool_count(), 1);
}

#[test]
fn test_create_pools_batch_rejects_non_token_asset() {
    let t = setup();
    let pools = vec![
        &t.env,
        PoolParams {
            asset: test_asset(&t.env),
            daily_rate: 17_280_000,
            global_multiplier: 2,
            min_lock_period: 100,
            min_stake_amount: 1_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        },
        PoolParams {
            asset: Address::generate(&t.env),
            daily_rate: 17_280_000,
            global_multiplier: 2,
            min_lock_period: 100,
            min_stake_amount: 1_000_000,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        },
    ];

    assert_eq!(
        t.client.try_create_pools_batch(&pools),
        Err(Ok(FactoryError::InvalidAsset))
    );
    // Atomic batch: the leading valid pool must be rolled back too.
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_get_pool_bumps_pool_record_ttl() {
    let t = setup();
    let id = t
        .client
        .create_pool(&test_asset(&t.env), &4_320_000u128, &2u32, &50u64, &0i128);

    assert_eq!(pool_record_ttl(&t.env, &t.factory_addr, id), TTL_EXTEND_TO);

    advance_ledgers(&t.env, TTL_EXTEND_TO - TTL_THRESHOLD + 1);
    assert!(pool_record_ttl(&t.env, &t.factory_addr, id) < TTL_THRESHOLD);

    assert!(t.client.try_get_pool(&id).is_ok());
    assert_eq!(pool_record_ttl(&t.env, &t.factory_addr, id), TTL_EXTEND_TO);
}

#[test]
fn test_list_pools_bumps_pool_record_ttl() {
    let t = setup();
    let id = t
        .client
        .create_pool(&test_asset(&t.env), &4_320_000u128, &2u32, &50u64, &0i128);

    assert_eq!(pool_record_ttl(&t.env, &t.factory_addr, id), TTL_EXTEND_TO);

    advance_ledgers(&t.env, TTL_EXTEND_TO - TTL_THRESHOLD + 1);
    assert!(pool_record_ttl(&t.env, &t.factory_addr, id) < TTL_THRESHOLD);

    assert!(t.client.try_list_pools(&id, &1u32).is_ok());
    assert_eq!(pool_record_ttl(&t.env, &t.factory_addr, id), TTL_EXTEND_TO);
}

#[test]
fn test_list_pools_empty_page_bumps_factory_instance_ttl() {
    let t = setup();

    advance_ledgers(&t.env, TTL_EXTEND_TO - TTL_THRESHOLD + 1);
    assert!(factory_instance_ttl(&t.env, &t.factory_addr) < TTL_THRESHOLD);

    let page = t.client.list_pools(&0, &10);
    assert!(page.records.is_empty());
    assert_eq!(factory_instance_ttl(&t.env, &t.factory_addr), TTL_EXTEND_TO);
}

#[test]
fn test_refresh_pool_ttls_restores_ttl_for_unqueried_pool() {
    let t = setup();
    let id = t
        .client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &50u64, &0i128);

    // Initial TTL after creation
    assert_eq!(pool_record_ttl(&t.env, &t.factory_addr, id), TTL_EXTEND_TO);

    // Advance ledgers past TTL_EXTEND_TO without ever calling get_pool on this pool
    advance_ledgers(&t.env, TTL_EXTEND_TO + 1);
    assert!(pool_record_ttl(&t.env, &t.factory_addr, id) < TTL_THRESHOLD);

    // Call refresh_pool_ttls to restore TTL without a specific get_pool query.
    // #393: the sweep now reports which IDs were actually refreshed.
    let refreshed = t.client.try_refresh_pool_ttls(&id, &1u32);
    assert!(refreshed.is_ok());
    let sweep = refreshed.unwrap().unwrap();
    assert_eq!(sweep.refreshed.len(), 1);
    assert_eq!(sweep.refreshed.get(0), Some(id));
    assert_eq!(sweep.end_id, id + 1);
    assert_eq!(sweep.missing, 0);

    // Verify TTL is restored
    assert_eq!(pool_record_ttl(&t.env, &t.factory_addr, id), TTL_EXTEND_TO);
}

#[test]
fn test_refresh_pool_ttls_stays_permissionless_for_any_caller() {
    // #168: refresh_pool_ttls remains callable by anyone — the keep-alive
    // mechanism must not be gated behind the admin, otherwise a factory whose
    // only lifeline relies on a single admin becomes a single point of failure.
    let t = setup_with_pool_records(3);
    let stranger = Address::generate(&t.env);
    // No admin auth provided at all: assert the refresh still succeeds.
    let sweep = t
        .client
        .try_refresh_pool_ttls(&0u32, &3u32)
        .unwrap()
        .unwrap();
    assert_eq!(sweep.refreshed.len(), 3);
    assert_eq!(sweep.missing, 0);
    assert_eq!(
        pool_record_ttl(&t.env, &t.factory_addr, 1),
        TTL_EXTEND_TO,
        "stranger-triggered keep-alive must still extend TTLs"
    );
    // Sanity: the stranger address is not the admin.
    assert_ne!(t.client.admin(), stranger);
}

#[test]
fn test_refresh_pool_ttls_requires_initialized_factory() {
    // #168: an uninitialized factory has no registry to keep alive, so the
    // permissionless refresh entry point must reject the call with a typed
    // error rather than silently bumping instance state.
    let (_env, client) = setup_uninitialized();
    let result = client.try_refresh_pool_ttls(&0u32, &20u32);
    assert!(matches!(result, Err(Ok(FactoryError::NotInitialized))));
}

#[test]
fn test_refresh_pool_ttls_reports_only_existing_pools_and_counts_gaps() {
    // #393 / #394: pool IDs are handed out sequentially from PoolCount, so a
    // hole in `start_id..end` means a record was removed from storage (TTL
    // expiry / archival) — the same situation list_pools reports as a
    // "pool_gap". The sweep must skip it, say so in the response, and leave
    // the surviving records bumped.
    let t = setup();

    let p0 = t
        .client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &50u64, &0i128);
    let p1 = t
        .client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &50u64, &0i128);
    let p2 = t
        .client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &50u64, &0i128);

    // Archive the middle record out from under the registry, as a TTL lapse
    // would, leaving the count intact so the ID stays inside the sweep range.
    t.env.as_contract(&t.factory_addr, || {
        t.env.storage().persistent().remove(&DataKey::Pool(p1));
    });

    // Age the surviving records past the refresh threshold.
    advance_ledgers(&t.env, TTL_EXTEND_TO + 1);
    for id in [p0, p2] {
        assert!(pool_record_ttl(&t.env, &t.factory_addr, id) < TTL_THRESHOLD);
    }

    let sweep = t.client.refresh_pool_ttls(&p0, &20u32);

    assert_eq!(sweep.refreshed.len(), 2);
    assert_eq!(sweep.refreshed.get(0), Some(p0));
    assert_eq!(sweep.refreshed.get(1), Some(p2));
    assert_eq!(
        sweep.missing, 1,
        "the gap must be reported, not silently skipped"
    );
    assert_eq!(sweep.end_id, p2 + 1);

    for id in [p0, p2] {
        assert_eq!(
            pool_record_ttl(&t.env, &t.factory_addr, id),
            TTL_EXTEND_TO,
            "existing pool {id} must have had its TTL extended"
        );
    }
    t.env.as_contract(&t.factory_addr, || {
        assert!(
            !t.env.storage().persistent().has(&DataKey::Pool(p1)),
            "a TTL sweep must not materialise an archived pool record"
        );
    });
}

#[test]
fn test_refresh_pool_ttls_reports_empty_sweep_past_the_registry() {
    // #393: a start_id at or past the pool count sweeps nothing and says so,
    // rather than returning a unit value the caller has to interpret.
    let t = setup_with_pool_records(2);

    let sweep = t.client.refresh_pool_ttls(&5u32, &20u32);

    assert_eq!(sweep.refreshed.len(), 0);
    assert_eq!(sweep.missing, 0);
    assert_eq!(sweep.end_id, 2, "end is clamped to the registry count");
}

#[test]
fn test_create_pool_emits_pool_crtd_event_with_payload() {
    let t = setup();
    let asset = test_asset(&t.env);
    let expected_address = expected_pool_address(&t.env, &t.factory_addr, 0);
    let id = t
        .client
        .create_pool(&asset, &5_184_000u128, &2u32, &30u64, &0i128);

    assert_eq!(
        t.env.events().all(),
        vec![
            &t.env,
            (
                t.factory_addr.clone(),
                vec![
                    &t.env,
                    symbol_short!("factory").into_val(&t.env),
                    symbol_short!("pool_crtd").into_val(&t.env),
                ],
                (
                    id,
                    expected_address,
                    t.admin.clone(),
                    asset,
                    300i128,
                    2u32,
                    30u32,
                    5_184_000u128,
                    t.wasm_hash.clone(),
                    // `min_stake_amount` was passed as 0, so the event carries
                    // the resolved dust-threshold default (#330).
                    1_000_000i128,
                )
                    .into_val(&t.env),
            )
        ]
    );
}

#[test]
fn test_old_admin_cannot_create_pool_after_transfer_but_new_admin_can() {
    let t = setup();
    let new_admin = Address::generate(&t.env);
    t.client.transfer_admin(&new_admin);

    let old_asset = test_asset(&t.env);
    let old_args = (&old_asset, 1_728_000u128, 2u32, 10u64, 0i128).into_val(&t.env);
    let old_invoke = MockAuthInvoke {
        contract: &t.factory_addr,
        fn_name: "create_pool",
        args: old_args,
        sub_invokes: &[],
    };
    let old_result = t
        .client
        .mock_auths(&[MockAuth {
            address: &t.admin,
            invoke: &old_invoke,
        }])
        .try_create_pool(&old_asset, &1_728_000u128, &2u32, &10u64, &0i128);

    assert!(
        old_result.is_err(),
        "old admin must not authorize new pool creation"
    );
    assert_eq!(t.client.pool_count(), 0);

    let new_asset = test_asset(&t.env);
    let new_args = (&new_asset, 3_456_000u128, 2u32, 20u64, 0i128).into_val(&t.env);
    let new_invoke = MockAuthInvoke {
        contract: &t.factory_addr,
        fn_name: "create_pool",
        args: new_args,
        sub_invokes: &[],
    };
    let new_id = t
        .client
        .mock_auths(&[MockAuth {
            address: &new_admin,
            invoke: &new_invoke,
        }])
        .create_pool(&new_asset, &3_456_000u128, &2u32, &20u64, &0i128);

    assert_eq!(new_id, 0);
    assert_eq!(t.client.pool_count(), 1);
}

#[test]
fn test_create_pool_initializes_real_farming_pool_atomically() {
    // Regression test for #79/#80: create_pool must call the deployed pool's
    // own `initialize` in the same transaction as the deploy, so there is no
    // window where an uninitialized pool address is observable on-chain.
    //
    // NOTE: We cannot reuse `MOCK_POOL_WASM` here, because that stub contract does
    // not implement FarmingPool entrypoints.
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let factory_addr = env.register(Factory, ());

    let wasm_hash = env.deployer().upload_contract_wasm(farming_pool::WASM);
    let client = FactoryClient::new(&env, &factory_addr);
    client.initialize(&admin, &wasm_hash);

    let asset = test_asset(&env);
    let pool_id = client.create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
    let record = client.get_pool(&pool_id);

    let pool_client = FarmingPoolClient::new(&env, &record.address);

    // The pool must already be initialized: an initialized-only getter must
    // succeed and return the factory's admin, not panic with NotInitialized.
    assert_eq!(pool_client.admin(), admin);
}

// ── pause_pool_creation tests ──────────────────────────────────────────────────

#[test]
fn test_pause_pool_creation_prevents_create_pool() {
    let t = setup();
    assert!(!t.client.is_pool_creation_paused());

    t.client.pause_pool_creation();
    assert!(t.client.is_pool_creation_paused());

    let asset = test_asset(&t.env);
    let result = t
        .client
        .try_create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);

    assert!(matches!(result, Err(Ok(FactoryError::PoolCreationPaused))));
}

#[test]
fn test_unpause_pool_creation_allows_create_pool() {
    let t = setup();
    t.client.pause_pool_creation();
    assert!(t.client.is_pool_creation_paused());

    t.client.unpause_pool_creation();
    assert!(!t.client.is_pool_creation_paused());

    let asset = test_asset(&t.env);
    let pool_id = t
        .client
        .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
    assert_eq!(pool_id, 0);
}

#[test]
fn test_pause_pool_creation_requires_admin_auth() {
    let t = setup();
    let user = Address::generate(&t.env);

    let result = t
        .client
        .mock_auths(&[MockAuth {
            address: &user,
            invoke: &MockAuthInvoke {
                contract: &t.factory_addr,
                fn_name: "pause_pool_creation",
                args: ().into_val(&t.env),
                sub_invokes: &[],
            },
        }])
        .try_pause_pool_creation();

    assert!(
        result.is_err(),
        "non-admin pause_pool_creation must be rejected"
    );
}

#[test]
fn test_admin_transfer_count_increments_on_transfer() {
    let t = setup();
    assert_eq!(t.client.admin_transfer_count(), 0);
    assert_eq!(t.client.get_admin_transfer_count(), 0);

    let new_admin = Address::generate(&t.env);
    t.client.transfer_admin(&new_admin);
    assert_eq!(t.client.admin_transfer_count(), 1);
    assert_eq!(t.client.get_admin_transfer_count(), 1);

    let next_admin = Address::generate(&t.env);
    t.client.transfer_admin(&next_admin);
    assert_eq!(t.client.admin_transfer_count(), 2);
    assert_eq!(t.client.get_admin_transfer_count(), 2);

    // Rejected non-admin attempt does not increment
    let unauthorized = Address::generate(&t.env);
    let candidate = Address::generate(&t.env);
    let args = (&candidate,).into_val(&t.env);
    let invoke = MockAuthInvoke {
        contract: &t.factory_addr,
        fn_name: "transfer_admin",
        args,
        sub_invokes: &[],
    };
    let result = t
        .client
        .mock_auths(&[MockAuth {
            address: &unauthorized,
            invoke: &invoke,
        }])
        .try_transfer_admin(&candidate);
    assert!(result.is_err());
    assert_eq!(t.client.admin_transfer_count(), 2);
}

#[test]
fn test_get_pools_by_admin_returns_created_pools() {
    let t = setup();
    assert_eq!(t.client.get_pools_by_admin(&t.admin), vec![&t.env]);

    let asset1 = test_asset(&t.env);
    let id1 = t
        .client
        .create_pool(&asset1, &1_728_000u128, &2u32, &10u64, &0i128);

    let asset2 = test_asset(&t.env);
    let id2 = t
        .client
        .create_pool(&asset2, &3_456_000u128, &2u32, &20u64, &0i128);

    let pools = t.client.get_pools_by_admin(&t.admin);
    assert_eq!(pools, vec![&t.env, id1, id2]);
}

#[test]
fn test_get_pools_by_admin_paged_with_sparse_distribution() {
    let t = setup();
    let other_admin = Address::generate(&t.env);
    let mut expected_primary = vec![&t.env];

    // Create 23 pools for t.admin interleaved sparsely with pools created by other_admin (#813).
    for i in 0..35u32 {
        let asset = test_asset(&t.env);
        if i % 3 == 1 {
            t.client.transfer_admin(&other_admin);
            t.client
                .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
            t.client.transfer_admin(&t.admin);
        } else {
            let pid = t
                .client
                .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
            expected_primary.push_back(pid);
        }
    }

    assert_eq!(expected_primary.len(), 23);
    assert_eq!(t.client.get_admin_pool_count(&t.admin), 23);

    // First page (capped at 20 when requesting >20), second page returns remaining 3, beyond end empty.
    let page1 = t.client.get_pools_by_admin_paged(&t.admin, &0u32, &50u32);
    assert_eq!(page1.len(), 20);
    for idx in 0..20u32 {
        assert_eq!(page1.get(idx).unwrap(), expected_primary.get(idx).unwrap());
    }

    let page2 = t.client.get_pools_by_admin_paged(&t.admin, &20u32, &20u32);
    assert_eq!(page2.len(), 3);
    for idx in 0..3u32 {
        assert_eq!(page2.get(idx).unwrap(), expected_primary.get(20 + idx).unwrap());
    }

    let empty = t.client.get_pools_by_admin_paged(&t.admin, &23u32, &10u32);
    assert_eq!(empty.len(), 0);
}

#[test]
fn test_get_admin_pool_count_tracks_pools_created_by_admin() {
    let t = setup();
    assert_eq!(t.client.get_admin_pool_count(&t.admin), 0);

    let asset1 = test_asset(&t.env);
    t.client
        .create_pool(&asset1, &1_728_000u128, &2u32, &10u64, &0i128);
    assert_eq!(t.client.get_admin_pool_count(&t.admin), 1);

    let asset2 = test_asset(&t.env);
    t.client
        .create_pool(&asset2, &3_456_000u128, &2u32, &20u64, &0i128);
    assert_eq!(t.client.get_admin_pool_count(&t.admin), 2);

    let other_admin = Address::generate(&t.env);
    assert_eq!(t.client.get_admin_pool_count(&other_admin), 0);
}

#[test]
fn test_get_admin_pool_count_uninitialized_returns_not_initialized() {
    let (_env, client) = setup_uninitialized();
    let admin = Address::generate(&_env);
    let result = client.try_get_admin_pool_count(&admin);
    assert!(matches!(result, Err(Ok(FactoryError::NotInitialized))));
}

// ── #323: min_stake_amount range ─────────────────────────────────────────────

#[test]
fn test_create_pool_rejects_minimum_stake_above_the_maximum() {
    let t = setup();
    let asset = test_asset(&t.env);

    let result =
        t.client
            .try_create_pool(&asset, &1_728_000u128, &2u32, &25u64, &(10i128.pow(18) + 1));

    assert_eq!(result, Err(Ok(FactoryError::InvalidMinStakeAmount)));
    assert_eq!(t.client.pool_count(), 0);
}

#[test]
fn test_create_pool_treats_a_non_positive_minimum_stake_as_the_default() {
    let t = setup();

    let negative =
        t.client
            .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &25u64, &-5i128);

    assert_eq!(negative, 0);
}

// ── #325: gaps in the registry are reported ─────────────────────────────────

#[test]
fn test_list_pools_reports_missing_records_with_a_pool_gap_event() {
    let t = setup_with_pool_records(3);
    t.env.as_contract(&t.factory_addr, || {
        t.env.storage().persistent().remove(&DataKey::Pool(1));
    });

    let page = t.client.list_pools(&0u32, &10u32);

    // The missing record is skipped in the page but not silently.
    assert_eq!(page.records.len(), 2);
    assert_eq!(page.total, 3);
    assert_eq!(
        t.env.events().all(),
        vec![
            &t.env,
            (
                t.factory_addr.clone(),
                vec![
                    &t.env,
                    symbol_short!("factory").into_val(&t.env),
                    symbol_short!("pool_gap").into_val(&t.env),
                ],
                1u32.into_val(&t.env),
            )
        ]
    );
}

// ── asset index coverage (#397) ───────────────────────────────────────────────
//
// `create_pool` maintains `DataKey::AssetPools(asset) -> Vec<u32>` (and its
// constant-time companion `DataKey::AssetPoolCount`) so `get_pools_by_asset`
// reads the index instead of walking the registry. These tests pin that the
// index is actually written and actually read — the issue's ask, since the
// index existed but nothing asserted it.

#[test]
fn test_create_pool_maintains_the_asset_index() {
    let t = setup();
    let asset = test_asset(&t.env);
    let other_asset = test_asset(&t.env);

    let first = t
        .client
        .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
    let second = t
        .client
        .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
    let other = t
        .client
        .create_pool(&other_asset, &1_728_000u128, &2u32, &10u64, &0i128);

    // The index returns only the pools for the requested asset...
    let page = t.client.get_pools_by_asset(&asset, &0u32, &10u32);
    let ids: std::vec::Vec<u32> = page.records.iter().map(|(id, _)| id).collect();
    assert_eq!(ids, std::vec![first, second]);
    assert_eq!(
        page.total, 3,
        "total reports the whole registry, not just the asset's pools"
    );

    // ...and the other asset's lookup is not polluted by them.
    let other_page = t.client.get_pools_by_asset(&other_asset, &0u32, &10u32);
    let other_ids: std::vec::Vec<u32> = other_page.records.iter().map(|(id, _)| id).collect();
    assert_eq!(other_ids, std::vec![other]);
}

#[test]
fn test_asset_pool_count_agrees_with_the_index() {
    let t = setup();
    let asset = test_asset(&t.env);

    assert_eq!(t.client.pool_count_by_asset(&asset), 0);

    t.client
        .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
    t.client
        .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);

    assert_eq!(t.client.pool_count_by_asset(&asset), 2);
    assert_eq!(
        t.client
            .get_pools_by_asset(&asset, &0u32, &10u32)
            .records
            .len(),
        2
    );
}

#[test]
fn test_create_pools_batch_maintains_the_asset_index() {
    let t = setup();
    let asset = test_asset(&t.env);
    let other_asset = test_asset(&t.env);

    let mut batch = vec![&t.env];
    for _ in 0..2 {
        batch.push_back(PoolParams {
            asset: asset.clone(),
            daily_rate: 1_728_000u128,
            global_multiplier: 2u32,
            min_lock_period: 10u64,
            min_stake_amount: 0i128,
            metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
        });
    }
    batch.push_back(PoolParams {
        asset: other_asset.clone(),
        daily_rate: 1_728_000u128,
        global_multiplier: 2u32,
        min_lock_period: 10u64,
        min_stake_amount: 0i128,
        metadata: PoolMetadata { name: String::from_str(&env, "test-pool") },
    });

    let created = t.client.create_pools_batch(&batch);
    let ids: std::vec::Vec<u32> = created.iter().collect();
    assert_eq!(ids.len(), 3);

    // Batched creation must index exactly like single creation.
    let page = t.client.get_pools_by_asset(&asset, &0u32, &10u32);
    let indexed: std::vec::Vec<u32> = page.records.iter().map(|(id, _)| id).collect();
    assert_eq!(indexed, std::vec![ids[0], ids[1]]);
    assert_eq!(t.client.pool_count_by_asset(&asset), 2);
    assert_eq!(t.client.pool_count_by_asset(&other_asset), 1);
}

#[test]
fn test_asset_index_survives_a_paginated_walk() {
    let t = setup();
    let asset = test_asset(&t.env);
    for _ in 0..3 {
        t.client
            .create_pool(&asset, &1_728_000u128, &2u32, &10u64, &0i128);
    }
    t.client
        .create_pool(&test_asset(&t.env), &1_728_000u128, &2u32, &10u64, &0i128);

    // Resuming from the previous page's `next_start_id` must not drop or
    // duplicate indexed pools (the #327 resume invariant, index path).
    let mut collected: std::vec::Vec<u32> = std::vec::Vec::new();
    let mut start = 0u32;
    loop {
        let page = t.client.get_pools_by_asset(&asset, &start, &1u32);
        for (id, _) in page.records.iter() {
            collected.push(id);
        }
        if page.next_start_id >= page.total || page.records.is_empty() {
            break;
        }
        start = page.next_start_id;
    }

    assert_eq!(
        collected.len(),
        3,
        "every indexed pool for the asset should be returned exactly once"
    );
}

// ── get_pool_risk (#614) ───────────────────────────────────────────────────────

fn risk_pool_record(
    env: &Env,
    wasm_hash: &BytesN<32>,
    credit_rate: i128,
    min_lock_period: u32,
    deprecated: bool,
) -> PoolRecord {
    PoolRecord {
        address: Address::generate(env),
        asset: Address::generate(env),
        credit_rate,
        global_multiplier: 1_000,
        min_lock_period,
        daily_rate: (credit_rate as u128) * 17_280,
        wasm_hash: wasm_hash.clone(),
        deprecated,
        version: 0,
    }
}

/// Fixture-free setup: writes pool records straight to storage after a tiny
/// WASM upload, so risk tests never depend on the oversized farming-pool WASM.
fn setup_risk_fixture(
    env: &Env,
    wasm_hash: &BytesN<32>,
    configs: &[(PoolRecord, i128, i128)],
) -> (FactoryClient<'static>, Address) {
    env.mock_all_auths();
    let admin = Address::generate(env);
    let factory_addr = env.register(Factory, ());
    let client = FactoryClient::new(env, &factory_addr);
    client.initialize(&admin, wasm_hash);
    let client =
        unsafe { core::mem::transmute::<FactoryClient<'_>, FactoryClient<'static>>(client) };

    env.as_contract(&factory_addr, || {
        for (pool_id, (record, tvl, insurance)) in configs.iter().enumerate() {
            let pool_id = pool_id as u32;
            env.storage()
                .persistent()
                .set(&DataKey::Pool(pool_id), record);
            env.storage()
                .persistent()
                .set(&DataKey::PoolTvl(pool_id), tvl);
            if *insurance > 0 {
                env.storage()
                    .persistent()
                    .set(&DataKey::InsuranceFund(pool_id), insurance);
            }
        }
        env.storage()
            .instance()
            .set(&DataKey::PoolCount, &(configs.len() as u32));
    });

    (client, factory_addr)
}

#[test]
fn test_get_pool_risk_healthy_pool_scores_zero() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [(
        risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false),
        10_000_000i128,
        0i128,
    )];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    assert_eq!(client.get_pool_risk(&0), 0);
    assert_eq!(client.get_pool_risk(&0), client.get_pool_risk(&0));
}

#[test]
fn test_get_pool_risk_all_signals_fire_and_are_capped() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let outdated = BytesN::from_array(&env, &[9; 32]);
    let configs = [(
        risk_pool_record(&env, &outdated, 60_000_000, 1, true),
        0i128,
        0i128,
    )];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    assert_eq!(client.get_pool_risk(&0), 100);
}

#[test]
fn test_get_pool_risk_insurance_offsets_deprecation_and_short_lock() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [(
        risk_pool_record(&env, &wasm_hash, 0, 1, true),
        10_000_000i128,
        10_000_000i128,
    )];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    assert_eq!(client.get_pool_risk(&0), 50);
}

#[test]
fn test_get_pool_risk_rejects_uninitialized_and_unknown_pool() {
    let (_, uninitialized) = setup_uninitialized();
    assert_eq!(
        uninitialized.try_get_pool_risk(&0),
        Err(Ok(FactoryError::NotInitialized))
    );

    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &[]);
    assert_eq!(
        client.try_get_pool_risk(&0),
        Err(Ok(FactoryError::PoolNotFound))
    );
}

// ── compare_pools (#617) ───────────────────────────────────────────────────────

#[test]
fn test_compare_pools_returns_requested_order_with_risk_and_state() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let outdated = BytesN::from_array(&env, &[9; 32]);
    let configs = [
        (
            risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false),
            10_000_000i128,
            0i128,
        ),
        (
            risk_pool_record(&env, &outdated, 60_000_000, 1, true),
            0i128,
            0i128,
        ),
    ];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    let compared = client.compare_pools(&vec![&env, 1u32, 0u32]);
    assert_eq!(compared.len(), 2);

    let risky = compared.get(0).unwrap();
    assert_eq!(risky.pool_id, 1);
    assert_eq!(risky.risk_score, 100);
    assert_eq!(risky.deprecated, true);
    assert_eq!(risky.tvl, 0);
    assert_eq!(risky.credit_rate, 60_000_000);

    let healthy = compared.get(1).unwrap();
    assert_eq!(healthy.pool_id, 0);
    assert_eq!(healthy.risk_score, 0);
    assert_eq!(healthy.deprecated, false);
    assert_eq!(healthy.tvl, 10_000_000);
    assert_eq!(healthy.address, configs[0].0.address);
    assert_eq!(healthy.asset, configs[0].0.asset);
}

#[test]
fn test_compare_pools_rejects_invalid_requests() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [(
        risk_pool_record(&env, &wasm_hash, 1_000, 100, false),
        1_000_000i128,
        0i128,
    )];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    assert_eq!(
        client.try_compare_pools(&vec![&env]),
        Err(Ok(FactoryError::EmptyPoolList))
    );
    assert_eq!(
        client.try_compare_pools(&vec![&env, 0u32, 0u32]),
        Err(Ok(FactoryError::DuplicatePoolId))
    );
    assert_eq!(
        client.try_compare_pools(&vec![&env, 99u32]),
        Err(Ok(FactoryError::PoolNotFound))
    );

    let mut too_many: Vec<u32> = Vec::new(&env);
    for id in 0..11 {
        too_many.push_back(id);
    }
    assert_eq!(
        client.try_compare_pools(&too_many),
        Err(Ok(FactoryError::TooManyPools))
    );
}

#[test]
fn test_compare_pools_requires_initialization() {
    let (env, uninitialized) = setup_uninitialized();
    assert_eq!(
        uninitialized.try_compare_pools(&vec![&env, 0u32]),
        Err(Ok(FactoryError::NotInitialized))
    );
}

#[test]
fn test_recommend_pools_uses_votes_and_ranks_eligible_pools() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [
        (
            risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false),
            10_000_000i128,
            0i128,
        ),
        (
            risk_pool_record(&env, &wasm_hash, 60_000_000, 1, false),
            0i128,
            0i128,
        ),
        (
            risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false),
            10_000_000i128,
            0i128,
        ),
        (
            risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, true),
            10_000_000i128,
            0i128,
        ),
    ];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);
    let user = Address::generate(&env);
    client.vote_on_pool(&1, &user, &true);
    client.vote_on_pool(&2, &user, &false);

    assert_eq!(
        client.recommend_pools(&user),
        vec![&env, 1u32, 0u32]
    );
}

#[test]
fn test_recommend_pools_returns_empty_and_requires_initialization() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &[]);
    let user = Address::generate(&env);
    assert_eq!(client.recommend_pools(&user), vec![&env]);

    let (_, uninitialized) = setup_uninitialized();
    assert_eq!(
        uninitialized.try_recommend_pools(&user),
        Err(Ok(FactoryError::NotInitialized))
    );
}

// ── pool dependency graph (#668) ────────────────────────────────────────────────

#[test]
fn test_set_and_get_pool_dependencies() {
    let t = setup_with_pool_records(3);

    t.client
        .set_pool_dependencies(&2, &vec![&t.env, 0u32, 1u32]);

    assert_eq!(t.client.get_pool_dependencies(&2), vec![&t.env, 0u32, 1u32]);
    assert_eq!(t.client.get_pool_dependencies(&0), vec![&t.env]);
}

#[test]
fn test_set_pool_dependencies_replaces_previous_list() {
    let t = setup_with_pool_records(3);

    t.client.set_pool_dependencies(&2, &vec![&t.env, 0u32]);
    t.client.set_pool_dependencies(&2, &vec![&t.env, 1u32]);

    assert_eq!(t.client.get_pool_dependencies(&2), vec![&t.env, 1u32]);
}

#[test]
fn test_get_dependency_graph_includes_only_pools_with_dependencies_set() {
    let t = setup_with_pool_records(3);

    t.client.set_pool_dependencies(&1, &vec![&t.env, 0u32]);
    t.client
        .set_pool_dependencies(&2, &vec![&t.env, 0u32, 1u32]);

    let graph = t.client.get_dependency_graph();
    assert_eq!(graph.edges.len(), 2);
    assert_eq!(graph.edges.get(0).unwrap(), (1u32, vec![&t.env, 0u32]));
    assert_eq!(
        graph.edges.get(1).unwrap(),
        (2u32, vec![&t.env, 0u32, 1u32])
    );
}

#[test]
fn test_set_pool_dependencies_rejects_invalid_requests() {
    let t = setup_with_pool_records(2);

    assert_eq!(
        t.client.try_set_pool_dependencies(&99, &vec![&t.env]),
        Err(Ok(FactoryError::PoolNotFound))
    );
    assert_eq!(
        t.client.try_set_pool_dependencies(&0, &vec![&t.env, 99u32]),
        Err(Ok(FactoryError::PoolNotFound))
    );
    assert_eq!(
        t.client.try_set_pool_dependencies(&0, &vec![&t.env, 0u32]),
        Err(Ok(FactoryError::SelfDependency))
    );

    let mut too_many: Vec<u32> = Vec::new(&t.env);
    for id in 0..11 {
        too_many.push_back(id);
    }
    assert_eq!(
        t.client.try_set_pool_dependencies(&0, &too_many),
        Err(Ok(FactoryError::TooManyDependencies))
    );
}

#[test]
fn test_set_pool_dependencies_requires_admin_auth() {
    let t = setup_with_pool_records(2);
    t.env.mock_auths(&[]);

    assert!(t
        .client
        .try_set_pool_dependencies(&0, &vec![&t.env, 1u32])
        .is_err());
}

#[test]
fn test_pool_dependencies_require_initialization() {
    let (_env, uninitialized) = setup_uninitialized();
    assert_eq!(
        uninitialized.try_get_dependency_graph(),
        Err(Ok(FactoryError::NotInitialized))
    );
    assert_eq!(
        uninitialized.try_get_pool_dependencies(&0),
        Err(Ok(FactoryError::NotInitialized))
    );
}

// ── compare_configs / get_config_optimization ─────────────────────────────────

#[test]
fn test_compare_configs_reports_deltas_and_winners() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [
        (risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false), 10_000_000i128, 0i128),
        (risk_pool_record(&env, &wasm_hash, 60_000_000, 1, false), 0i128, 0i128),
    ];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    let cmp = client.compare_configs(&0u32, &1u32);
    assert_eq!(cmp.a.pool_id, 0);
    assert_eq!(cmp.b.pool_id, 1);
    assert_eq!(cmp.credit_rate_diff, 1_000_000 - 60_000_000);
    assert_eq!(cmp.min_lock_period_diff, 30 * 17_280 - 1);
    assert_eq!(cmp.tvl_diff, 10_000_000);
    assert_eq!(cmp.global_multiplier_diff, 0);
    assert!(!cmp.same_asset);
    assert_eq!(cmp.higher_yield, Some(1));
    assert_eq!(cmp.lower_risk, Some(0));
    assert!(cmp.risk_score_diff < 0);
}

#[test]
fn test_compare_configs_rejects_invalid_requests() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [(risk_pool_record(&env, &wasm_hash, 1_000, 100, false), 1_000_000i128, 0i128)];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    assert_eq!(client.try_compare_configs(&0u32, &0u32), Err(Ok(FactoryError::DuplicatePoolId)));
    assert_eq!(client.try_compare_configs(&0u32, &9u32), Err(Ok(FactoryError::PoolNotFound)));
}

#[test]
fn test_config_optimization_empty_for_healthy_pool() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [(risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false), 10_000_000i128, 0i128)];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    let opt = client.get_config_optimization(&0u32);
    assert_eq!(opt.risk_score, 0);
    assert_eq!(opt.suggestions.len(), 0);
}

#[test]
fn test_config_optimization_lists_every_firing_signal() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let outdated = BytesN::from_array(&env, &[9; 32]);
    let configs = [(risk_pool_record(&env, &outdated, 60_000_000, 1, false), 0i128, 0i128)];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    let opt = client.get_config_optimization(&0u32);
    let kinds: std::vec::Vec<OptimizationKind> = opt.suggestions.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        std::vec![
            OptimizationKind::IncreaseMinLockPeriod,
            OptimizationKind::ReduceCreditRate,
            OptimizationKind::IncreaseTvl,
            OptimizationKind::UpgradeWasm,
            OptimizationKind::IncreaseInsurance,
        ]
    );
    let rate = opt.suggestions.get(1).unwrap();
    assert_eq!(rate.current, 60_000_000);
    assert_eq!(rate.suggested, 9_999_999);
}

#[test]
fn test_config_optimization_deprecated_pool_only_suggests_migration() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let configs = [(risk_pool_record(&env, &wasm_hash, 60_000_000, 1, true), 0i128, 0i128)];
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &configs);

    let opt = client.get_config_optimization(&0u32);
    assert_eq!(opt.suggestions.len(), 1);
    assert_eq!(opt.suggestions.get(0).unwrap().kind, OptimizationKind::MigrateDeprecated);
    assert_eq!(client.try_get_config_optimization(&5u32), Err(Ok(FactoryError::PoolNotFound)));
}

// ── Issue #707: get_config_history ────────────────────────────────────────────

#[test]
fn test_get_config_history_rejects_uninitialized_and_missing_pool() {
    let (_env, uninitialized) = setup_uninitialized();
    assert_eq!(
        uninitialized.try_get_config_history(&0u32, &0u32, &10u32),
        Err(Ok(FactoryError::NotInitialized))
    );

    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &[]);
    assert_eq!(
        client.try_get_config_history(&99u32, &0u32, &10u32),
        Err(Ok(FactoryError::PoolNotFound))
    );
}

#[test]
fn test_get_config_history_returns_paginated_entries() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let record = risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false);
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &[(record, 1_000_000i128, 0i128)]);

    // Initially empty when no history entries have been recorded yet.
    let empty = client.get_config_history(&0u32, &0u32, &10u32);
    assert_eq!(empty.total, 0);
    assert_eq!(empty.events.len(), 0);

    // Deprecating the pool records a configuration change entry.
    client.deprecate_pool(&0u32);
    let page = client.get_config_history(&0u32, &0u32, &10u32);
    assert_eq!(page.total, 1);
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events.get(0).unwrap().pool_id, 0);
    assert_eq!(page.events.get(0).unwrap().action, symbol_short!("deprecate"));
    assert!(page.events.get(0).unwrap().new_config.unwrap().deprecated);
}

// ── Issue #695: restore_config ────────────────────────────────────────────────

#[test]
fn test_restore_config_restores_exported_backup_and_records_history() {
    let env = Env::default();
    let wasm_hash = upload_replacement_wasm(&env);
    let initial = risk_pool_record(&env, &wasm_hash, 1_000_000, 30 * 17_280, false);
    let (client, _) = setup_risk_fixture(&env, &wasm_hash, &[(initial.clone(), 1_000_000i128, 0i128)]);

    // Take a backup via export_config, then mutate state (deprecate pool).
    let backup = client.export_config(&0u32);
    client.deprecate_pool(&0u32);
    assert!(client.get_pool(&0u32).deprecated);

    // Restore from backup.
    client.restore_config(&0u32, &backup);
    let restored = client.get_pool(&0u32);
    assert_eq!(restored, initial);
    assert!(!restored.deprecated);

    // Verify restoration was recorded in pool configuration history.
    let history = client.get_config_history(&0u32, &0u32, &10u32);
    assert_eq!(history.total, 2);
    let last_event = history.events.get(1).unwrap();
    assert_eq!(last_event.action, symbol_short!("restored"));
    assert!(last_event.old_config.unwrap().deprecated);
    assert!(!last_event.new_config.unwrap().deprecated);
}

#[test]
fn test_restore_config_rejects_invalid_backup_and_missing_pool() {
    let (_env, uninitialized) = setup_uninitialized();
    let dummy_env = Env::default();
    let wasm_hash = upload_replacement_wasm(&dummy_env);
    let valid_record = risk_pool_record(&dummy_env, &wasm_hash, 1_000_000, 30 * 17_280, false);
    assert_eq!(
        uninitialized.try_restore_config(&0u32, &valid_record),
        Err(Ok(FactoryError::NotInitialized))
    );

    let (client, _) = setup_risk_fixture(&dummy_env, &wasm_hash, &[(valid_record.clone(), 0i128, 0i128)]);
    assert_eq!(
        client.try_restore_config(&99u32, &valid_record),
        Err(Ok(FactoryError::PoolNotFound))
    );

    let mut bad_multiplier = valid_record.clone();
    bad_multiplier.global_multiplier = 0;
    assert_eq!(
        client.try_restore_config(&0u32, &bad_multiplier),
        Err(Ok(FactoryError::InvalidGlobalMultiplier))
    );

    let mut bad_wasm = valid_record.clone();
    bad_wasm.wasm_hash = BytesN::from_array(&dummy_env, &[0u8; 32]);
    assert_eq!(
        client.try_restore_config(&0u32, &bad_wasm),
        Err(Ok(FactoryError::InvalidWasmHash))
    );
}
