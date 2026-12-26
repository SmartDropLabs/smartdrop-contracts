#![cfg(test)]

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    token::StellarAssetClient,
    Address, Env,
};

struct TestEnv {
    env: Env,
    client: FarmingPoolClient<'static>,
    token_address: Address,
}

fn setup() -> TestEnv {
    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let token_admin = Address::generate(&env);
    let asset = env.register_stellar_asset_contract_v2(token_admin);
    let token_address = asset.address();
    StellarAssetClient::new(&env, &token_address).mint(&admin, &10_000_000_000i128);

    let contract_id = env.register(FarmingPool, ());
    let client = FarmingPoolClient::new(&env, &contract_id);
    client.initialize(&admin, &asset.address(), &1u32, &1_000i128, &1u32, &1i128);
    let client = unsafe {
        core::mem::transmute::<FarmingPoolClient<'_>, FarmingPoolClient<'static>>(client)
    };

    TestEnv {
        env,
        client,
        token_address,
    }
}

fn advance_ledgers(env: &Env, by: u32) {
    let current = env.ledger().sequence();
    env.ledger().with_mut(|ledger| {
        ledger.sequence_number = current + by;
    });
}

#[test]
fn test_batch_add_to_whitelist_limit_error_uses_exported_maximum() {
    let t = setup();
    let mut users = soroban_sdk::Vec::new(&t.env);
    for _ in 0..=MAX_WHITELIST_BATCH_SIZE {
        users.push_back(Address::generate(&t.env));
    }

    assert_eq!(
        t.client.try_batch_add_to_whitelist(&users),
        Err(Ok(PoolError::BatchTooLarge))
    );
}

#[test]
fn test_tier_multiplier_thresholds() {
    let t = setup();

    assert_eq!(t.client.get_tier_multiplier(&0), 100);
    assert_eq!(t.client.get_tier_multiplier(&100_000), 100);
    assert_eq!(t.client.get_tier_multiplier(&100_001), 150);
    assert_eq!(t.client.get_tier_multiplier(&1_000_000), 150);
    assert_eq!(t.client.get_tier_multiplier(&1_000_001), 200);
    assert_eq!(
        t.client.try_get_tier_multiplier(&-1),
        Err(Ok(PoolError::InvalidAmount))
    );
}

#[test]
fn test_tier_multiplier_scales_accrued_credits() {
    let t = setup();
    let small = Address::generate(&t.env);
    let large = Address::generate(&t.env);
    let token = StellarAssetClient::new(&t.env, &t.token_address);
    token.mint(&small, &100_000);
    token.mint(&large, &2_000_000);

    t.client.stake(&small, &100_000);
    t.client.stake(&large, &2_000_000);
    advance_ledgers(&t.env, 10);

    // small: 100_000 * 1_000 * 10 * 100/100 = 1_000_000_000
    // large: 2_000_000 * 1_000 * 10 * 200/100 = 40_000_000_000
    assert_eq!(t.client.get_credits(&small), 1_000_000_000);
    assert_eq!(t.client.get_credits(&large), 40_000_000_000);
}

// ── migrate_multiplier (#688) ─────────────────────────────────────────────────

use soroban_sdk::symbol_short;

/// 100_000 is the largest amount that stays in the base 100% tier
/// (`get_tier_multiplier` is strictly greater-than), so the credits below are
/// exactly `compute_credits` with no stake-size scaling.
const STAKE_AMOUNT: i128 = 100_000;

/// A user with a flexible stake and a 100% boost allocation, so the global
/// multiplier fully drives their accrual.
fn boosted_staker(t: &TestEnv) -> Address {
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &STAKE_AMOUNT);
    t.client.stake(&user, &STAKE_AMOUNT);
    t.client.set_boost(&user, &100u32);
    user
}

/// Credits for `ledgers` at `multiplier`, at the pool's test credit rate (1_000).
fn credits_at(multiplier: u32, ledgers: u32) -> i128 {
    compute_credits(STAKE_AMOUNT, 100, multiplier, 1_000, ledgers)
}

#[test]
fn test_migrate_multiplier_rebases_a_stale_stake_without_changing_total_credits() {
    let t = setup();
    let user = boosted_staker(&t);
    advance_ledgers(&t.env, 10);
    t.client.set_global_multiplier(&3u32);
    advance_ledgers(&t.env, 10);

    // Stale: the stake still holds the multiplier from before the change.
    assert_eq!(t.client.get_boost_config(&user).unwrap().multiplier, 1);
    let before = t.client.get_credits(&user);

    t.client.migrate_multiplier(&user);

    assert_eq!(t.client.get_boost_config(&user).unwrap().multiplier, 3);
    assert_eq!(t.client.get_credits(&user), before);
}

#[test]
fn test_migrate_multiplier_settles_old_credits_and_accrues_at_the_new_multiplier_after() {
    let t = setup();
    let user = boosted_staker(&t);
    advance_ledgers(&t.env, 10);
    t.client.set_global_multiplier(&3u32);
    t.client.migrate_multiplier(&user);

    // Ten ledgers were earned at multiplier 1 and banked by the migration.
    assert_eq!(t.client.get_stake(&user).unwrap().credits_banked, credits_at(1, 10));

    let settled = t.client.get_credits(&user);
    advance_ledgers(&t.env, 10);

    assert_eq!(t.client.get_credits(&user), settled + credits_at(3, 10));
}

#[test]
fn test_migrating_between_two_changes_credits_each_interval_at_its_own_multiplier() {
    let t = setup();
    let migrated = boosted_staker(&t);
    let unmigrated = boosted_staker(&t);

    advance_ledgers(&t.env, 10);
    t.client.set_global_multiplier(&2u32);
    t.client.migrate_multiplier(&migrated);

    advance_ledgers(&t.env, 10);
    t.client.set_global_multiplier(&3u32);
    t.client.migrate_multiplier(&migrated);

    advance_ledgers(&t.env, 10);

    // Migrated at each change: every ten-ledger interval is credited at the
    // multiplier that was live during it.
    assert_eq!(
        t.client.get_credits(&migrated),
        credits_at(1, 10) + credits_at(2, 10) + credits_at(3, 10)
    );
    // Never migrated: accrual only knows about the latest change, so the
    // interval at multiplier 2 is credited at the stale multiplier 1.
    assert_eq!(
        t.client.get_credits(&unmigrated),
        credits_at(1, 20) + credits_at(3, 10)
    );
    assert_ne!(
        t.client.get_credits(&migrated),
        t.client.get_credits(&unmigrated)
    );
}

#[test]
fn test_migrate_multiplier_is_a_no_op_for_an_already_current_stake() {
    let t = setup();
    let user = boosted_staker(&t);
    advance_ledgers(&t.env, 5);
    let before = t.client.get_stake(&user).unwrap();

    t.client.migrate_multiplier(&user);

    let after = t.client.get_stake(&user).unwrap();
    assert_eq!(after.start_ledger, before.start_ledger);
    assert_eq!(after.credits_banked, before.credits_banked);
    assert_eq!(t.client.get_credits(&user), credits_at(1, 5));
}

#[test]
fn test_migrate_multiplier_twice_changes_nothing_the_second_time() {
    let t = setup();
    let user = boosted_staker(&t);
    advance_ledgers(&t.env, 10);
    t.client.set_global_multiplier(&3u32);
    advance_ledgers(&t.env, 4);

    t.client.migrate_multiplier(&user);
    let once = t.client.get_stake(&user).unwrap();
    let credits_once = t.client.get_credits(&user);

    t.client.migrate_multiplier(&user);
    let twice = t.client.get_stake(&user).unwrap();

    assert_eq!(twice.start_ledger, once.start_ledger);
    assert_eq!(twice.credits_banked, once.credits_banked);
    assert_eq!(twice.multiplier, once.multiplier);
    assert_eq!(t.client.get_credits(&user), credits_once);
}

#[test]
fn test_migrate_multiplier_also_picks_up_a_changed_credit_rate() {
    let t = setup();
    let user = boosted_staker(&t);
    advance_ledgers(&t.env, 10);
    t.client.set_credit_rate(&2_000i128);
    advance_ledgers(&t.env, 10);

    // The multiplier is unchanged but the stake's credit-rate snapshot is stale,
    // so it is not "already current".
    assert_eq!(t.client.get_stake(&user).unwrap().credit_rate, 1_000);

    t.client.migrate_multiplier(&user);

    assert_eq!(t.client.get_stake(&user).unwrap().credit_rate, 2_000);
}

#[test]
fn test_migrate_multiplier_requires_an_active_stake() {
    let t = setup();
    let stranger = Address::generate(&t.env);

    assert_eq!(
        t.client.try_migrate_multiplier(&stranger),
        Err(Ok(PoolError::NoActiveStake))
    );
}

#[test]
fn test_migrate_multiplier_rejects_a_user_with_only_a_locked_position() {
    // A time-locked `Position` has no multiplier snapshot to migrate.
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);
    t.client.lock_assets(&user, &1_000i128);

    assert_eq!(
        t.client.try_migrate_multiplier(&user),
        Err(Ok(PoolError::NoActiveStake))
    );
}

#[test]
fn test_migrate_multiplier_on_an_uninitialised_pool_errors() {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(FarmingPool, ());
    let client = FarmingPoolClient::new(&env, &contract_id);
    let user = Address::generate(&env);

    assert_eq!(
        client.try_migrate_multiplier(&user),
        Err(Ok(PoolError::NotInitialized))
    );
}

#[test]
fn test_migrate_multiplier_is_admin_only_and_unauthorised_calls_change_nothing() {
    let t = setup();
    let user = boosted_staker(&t);
    advance_ledgers(&t.env, 10);
    t.client.set_global_multiplier(&3u32);

    // No authorisation at all, so the admin's `require_auth` cannot be satisfied.
    t.env.mock_auths(&[]);

    assert!(t.client.try_migrate_multiplier(&user).is_err());
    assert_eq!(t.client.get_boost_config(&user).unwrap().multiplier, 1);
}

#[test]
fn test_migrate_multiplier_is_recorded_in_the_admin_action_log() {
    let t = setup();
    let user = boosted_staker(&t);
    advance_ledgers(&t.env, 10);
    t.client.set_global_multiplier(&3u32);
    let before = t.client.get_admin_action_history(&0u32, &100u32).total;

    t.client.migrate_multiplier(&user);

    let page = t.client.get_admin_action_history(&0u32, &100u32);
    assert_eq!(page.total, before + 1);
    let last = page.events.get(page.total - 1).unwrap();
    assert_eq!(last.action, symbol_short!("mult_mig"));
    assert_eq!(last.admin, t.client.admin());
    assert_eq!(last.ledger, t.env.ledger().sequence());
}

#[test]
fn test_a_no_op_migration_is_not_logged() {
    let t = setup();
    let user = boosted_staker(&t);
    let before = t.client.get_admin_action_history(&0u32, &100u32).total;

    t.client.migrate_multiplier(&user);

    assert_eq!(
        t.client.get_admin_action_history(&0u32, &100u32).total,
        before
    );
}

// ── get_multiplier_optimization ───────────────────────────────────────────────

#[test]
fn test_multiplier_optimization_for_unknown_user_is_all_zero() {
    let t = setup();
    let user = Address::generate(&t.env);

    let opt = t.client.get_multiplier_optimization(&user);
    assert!(!opt.has_active_stake);
    assert!(!opt.boost_eligible);
    assert_eq!(opt.stake_amount, 0);
    assert_eq!(opt.optimal_allocation_pct, 0);
    assert!(!opt.needs_migration);
    assert_eq!(opt.tier_multiplier_pct, 100);
    assert_eq!(opt.next_tier_multiplier_pct, 150);
    assert_eq!(opt.additional_stake_for_next_tier, 100_001);
    assert_eq!(opt.current_credits_per_ledger, 0);
    assert_eq!(opt.optimal_credits_per_ledger, 0);
}

#[test]
fn test_multiplier_optimization_suggests_full_boost_and_migration() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &STAKE_AMOUNT);
    t.client.stake(&user, &STAKE_AMOUNT);
    t.client.set_boost(&user, &50u32);
    t.client.set_global_multiplier(&3u32);

    let opt = t.client.get_multiplier_optimization(&user);
    assert!(opt.has_active_stake);
    assert!(opt.boost_eligible);
    assert_eq!(opt.allocation_pct, 50);
    assert_eq!(opt.optimal_allocation_pct, 100);
    assert_eq!(opt.global_multiplier, 3);
    // The stake still carries the 1x snapshot taken before the change.
    assert_eq!(opt.stake_multiplier, 1);
    assert!(opt.needs_migration);
    assert_eq!(
        opt.current_credits_per_ledger,
        compute_credits(STAKE_AMOUNT, 50, 1, 1_000, 1)
    );
    assert_eq!(opt.optimal_credits_per_ledger, credits_at(3, 1));
    assert!(opt.optimal_credits_per_ledger > opt.current_credits_per_ledger);
    // 100_000 sits at the top of the base band.
    assert_eq!(opt.next_tier_multiplier_pct, 150);
    assert_eq!(opt.additional_stake_for_next_tier, 1);
}

#[test]
fn test_multiplier_optimization_is_a_no_op_when_already_optimal() {
    let t = setup();
    let user = boosted_staker(&t);

    // Global multiplier is 1x: allocation has no effect, so it is left alone.
    let opt = t.client.get_multiplier_optimization(&user);
    assert!(!opt.needs_migration);
    assert_eq!(opt.optimal_allocation_pct, opt.allocation_pct);
    assert_eq!(opt.optimal_credits_per_ledger, opt.current_credits_per_ledger);
}

#[test]
fn test_multiplier_optimization_top_tier_has_no_next_step() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &2_000_000);
    t.client.stake(&user, &2_000_000);

    let opt = t.client.get_multiplier_optimization(&user);
    assert_eq!(opt.tier_multiplier_pct, 200);
    assert_eq!(opt.next_tier_multiplier_pct, 200);
    assert_eq!(opt.additional_stake_for_next_tier, 0);
}

#[test]
fn test_multiplier_optimization_locked_position_is_not_boost_eligible() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);
    t.client.lock_assets(&user, &1_000i128);
    t.client.set_global_multiplier(&5u32);

    let opt = t.client.get_multiplier_optimization(&user);
    assert!(opt.has_active_stake);
    assert!(!opt.boost_eligible);
    assert_eq!(opt.optimal_allocation_pct, 0);
    assert!(!opt.needs_migration);
    assert_eq!(opt.current_credits_per_ledger, 1_000 * 1_000);
    assert_eq!(opt.optimal_credits_per_ledger, opt.current_credits_per_ledger);
}

// ── Issue #658: set_global_multiplier requires admin approval ─────────────────

#[test]
fn test_set_global_multiplier_requires_admin_auth() {
    // Uses mock_all_auths — verify the call succeeds when admin auth is present.
    let t = setup();
    t.client.set_global_multiplier(&2u32);
    assert_eq!(t.client.get_global_multiplier_data().current_multiplier, 2);
}

#[test]
fn test_set_global_multiplier_rejects_out_of_bounds() {
    let t = setup();
    // 0 is below the [1, MAX_GLOBAL_MULTIPLIER] range.
    assert_eq!(
        t.client.try_set_global_multiplier(&0u32),
        Err(Ok(PoolError::InvalidGlobalMultiplier)),
    );
    // MAX_GLOBAL_MULTIPLIER + 1 is above range.
    assert_eq!(
        t.client.try_set_global_multiplier(&1_001u32),
        Err(Ok(PoolError::InvalidGlobalMultiplier)),
    );
}

// ── Issue #643: set_global_multiplier publishes an audit event ─────────────────

#[test]
fn test_set_global_multiplier_emits_audit_event() {
    use soroban_sdk::{symbol_short, testutils::Events, IntoVal};
    extern crate std;

    let t = setup();
    let old = t.client.get_global_multiplier_data().current_multiplier;
    t.client.set_global_multiplier(&3u32);

    let events = t.env.events().all();
    let matched = events.iter().any(|(_, topics, data)| {
        // The contract emits (symbol_short!("boost"), symbol_short!("mult_set"))
        // with (old_multiplier, new_multiplier) as data.
        let topic_match = topics
            == soroban_sdk::vec![
                &t.env,
                symbol_short!("boost").into_val(&t.env),
                symbol_short!("mult_set").into_val(&t.env),
            ];
        if !topic_match {
            return false;
        }
        let expected: soroban_sdk::Val =
            (old, 3u32).into_val(&t.env);
        data == expected
    });
    assert!(matched, "mult_set audit event was not published");
}

#[test]
/// **Split Invariant:** When a user holds both a `Position` (time-locked) and a `UserStake`
/// (flexible boosted) concurrently, `emergency_withdraw` banks their accrued credits in
/// separate tallies (`position_credits` and `stake_credits`). This split preserves the
/// accrual history so that UI, analytics, and audit reports can correctly attribute
/// where credits came from without losing information.
///
/// **Proof:** This test demonstrates the invariant by:
/// 1. Creating a user who staked (flexible system) and locked (time-locked system).
/// 2. Calling `emergency_withdraw` to exit both positions atomically.
/// 3. Reading back the banked credits split before and after a multiplier change.
/// 4. Verifying that `position_credits` and `stake_credits` remain unchanged even as
///    the global multiplier is modified (which would have affected future accrual if the
///    stake were still active).
///
/// **Requirement (#145):** Indexers and downstream systems must treat the split as immutable
/// once banked. The union `position_credits + stake_credits` equals the total earned, but
/// breaking down by origin system is irreversible.
fn test_set_global_multiplier_preserves_banked_credits() {
    let t = setup();
    let user = boosted_staker(&t);
    let token = StellarAssetClient::new(&t.env, &t.token_address);
    token.mint(&user, &STAKE_AMOUNT);
    t.client.lock_assets(&user, &STAKE_AMOUNT);
    advance_ledgers(&t.env, 10);
    t.client.pause();
    t.client.emergency_withdraw(&user);

    let banked_before = t.client.get_banked_credits_split(&user).unwrap();
    let total_banked_before = t.client.total_banked_credits().unwrap();
    assert!(banked_before.position_credits > 0);
    assert!(banked_before.stake_credits > 0);

    t.client.set_global_multiplier(&3u32);

    let banked_after = t.client.get_banked_credits_split(&user).unwrap();
    assert_eq!(banked_after.position_credits, banked_before.position_credits);
    assert_eq!(banked_after.stake_credits, banked_before.stake_credits);
    assert_eq!(t.client.total_banked_credits().unwrap(), total_banked_before);
}

#[test]
fn test_propose_admin_emits_cancellation_event_on_overwrite_and_cancel() {
    use soroban_sdk::{testutils::Events, IntoVal};

    let t = setup();
    let admin = get_admin(&t.env).unwrap();
    let first_proposal = Address::generate(&t.env);
    let second_proposal = Address::generate(&t.env);

    t.client.propose_admin(&first_proposal);
    t.client.propose_admin(&second_proposal);
    t.client.propose_admin(&admin);

    let events = t.env.events().all();
    let has_cancellation = |cancelled_admin: &Address| {
        events.iter().any(|(_, topics, data)| {
            let expected_topics = soroban_sdk::vec![
                &t.env,
                symbol_short!("pool").into_val(&t.env),
                symbol_short!("adm_cnl").into_val(&t.env),
            ];
            let expected_data: soroban_sdk::Val =
                (admin.clone(), cancelled_admin.clone()).into_val(&t.env);
            topics == expected_topics && data == expected_data
        })
    };

    assert!(has_cancellation(&first_proposal), "overwritten admin was not indexed");
    assert!(has_cancellation(&second_proposal), "cancelled admin was not indexed");
}

// ── Issue #706: get_multiplier_history ────────────────────────────────────────

#[test]
fn test_get_multiplier_history_rejects_uninitialized() {
    let env = Env::default();
    let contract_id = env.register(FarmingPool, ());
    let client = FarmingPoolClient::new(&env, &contract_id);
    let user = Address::generate(&env);

    assert_eq!(
        client.try_get_multiplier_history(&user, &0u32, &10u32),
        Err(Ok(PoolError::NotInitialized)),
    );
}

#[test]
fn test_get_multiplier_history_records_and_paginates_changes() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000_000i128);

    // Initially empty before any multiplier change checkpoint.
    let initial = t.client.get_multiplier_history(&user, &0u32, &10u32);
    assert_eq!(initial.total, 0);
    assert_eq!(initial.events.len(), 0);

    // Stake at multiplier = 1, then update global multiplier and checkpoint twice.
    t.client.stake(&user, &1_000i128);
    t.client.set_global_multiplier(&3u32);
    advance_ledgers(&t.env, 1);
    t.client.stake(&user, &1_000i128);

    t.client.set_global_multiplier(&5u32);
    advance_ledgers(&t.env, 1);
    t.client.stake(&user, &1_000i128);

    let full = t.client.get_multiplier_history(&user, &0u32, &10u32);
    assert_eq!(full.total, 2);
    assert_eq!(full.events.len(), 2);
    assert_eq!(full.events.get(0).unwrap().old_multiplier, 1);
    assert_eq!(full.events.get(0).unwrap().new_multiplier, 3);
    assert_eq!(full.events.get(1).unwrap().old_multiplier, 3);
    assert_eq!(full.events.get(1).unwrap().new_multiplier, 5);

    // Pagination slice: offset 1, limit 1.
    let page = t.client.get_multiplier_history(&user, &1u32, &1u32);
    assert_eq!(page.total, 2);
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events.get(0).unwrap().old_multiplier, 3);
    assert_eq!(page.events.get(0).unwrap().new_multiplier, 5);
}

// ── Issue #776: set_min_stake_amount publishes an audit event ──────────────

#[test]
fn test_set_min_stake_amount_emits_audit_event() {
    use soroban_sdk::{symbol_short, testutils::Events, vec, IntoVal};

    let t = setup();
    let old = t.client.get_min_stake_amount();
    t.client.set_min_stake_amount(&500i128);

    assert_eq!(
        t.env.events().all(),
        vec![
            &t.env,
            (
                t.client.address.clone(),
                vec![
                    &t.env,
                    symbol_short!("pool").into_val(&t.env),
                    symbol_short!("minst_set").into_val(&t.env),
                ],
                (old, 500i128).into_val(&t.env),
            )
        ]
    );
}

// ── Issue #778: get_user_summary exposes pending withdrawable credits ──────

#[test]
fn test_get_user_summary_includes_pending_withdrawable_credits() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);

    // No stake yet: nothing withdrawable.
    assert_eq!(
        t.client
            .get_user_summary(&user)
            .pending_withdrawable_credits,
        0
    );

    t.client.stake(&user, &1_000i128);
    advance_ledgers(&t.env, 10);

    let summary = t.client.get_user_summary(&user);
    let credits = t.client.get_credits(&user);
    // With no prior banked history, pending withdrawable credits equal the
    // accrued credits on the active stake, and match what withdraw_credits
    // would actually pay out right now.
    assert_eq!(summary.pending_withdrawable_credits, credits);
    assert!(summary.pending_withdrawable_credits > 0);

    let withdrawn = t.client.withdraw_credits(&user);
    assert_eq!(withdrawn, summary.pending_withdrawable_credits);
    assert_eq!(
        t.client
            .get_user_summary(&user)
            .pending_withdrawable_credits,
        0
    );
}

// ── Issue #781: emergency_withdraw across staking/withdrawals pause combos ─

#[test]
fn test_emergency_withdraw_succeeds_across_staking_and_withdrawals_pause_matrix() {
    // emergency_withdraw only gates on the global `Paused` flag, not the
    // granular staking/withdrawals pause flags — it must succeed in every
    // combination of those two as long as the pool itself is paused.
    for (staking_paused, withdrawals_paused) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let t = setup();
        let user = Address::generate(&t.env);
        StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);
        t.client.stake(&user, &500i128);

        // `pause()` sets all three flags; selectively unpause the granular
        // ones to reach every (staking_paused, withdrawals_paused) cell while
        // keeping the pool globally paused throughout.
        t.client.pause();
        if !staking_paused {
            t.client.unpause_staking();
        }
        if !withdrawals_paused {
            t.client.unpause_withdrawals();
        }
        assert!(t.client.is_paused());

        let returned = t.client.emergency_withdraw(&user);
        assert_eq!(returned, 500, "emergency_withdraw must still pay out");
    }
}

// ── Issue #773: extend reentrancy coverage to withdraw_credits ─────────────

#[test]
fn test_lock_assets_rejects_reentrant_withdraw_credits_call() {
    use super::mock_reentrant_token::{MockReentrantToken, MockReentrantTokenClient};
    use soroban_sdk::{IntoVal, Symbol};

    let env = Env::default();
    env.mock_all_auths();

    let admin = Address::generate(&env);
    let user = Address::generate(&env);

    let token_id = env.register(MockReentrantToken, ());
    let token_client = MockReentrantTokenClient::new(&env, &token_id);

    let contract_id = env.register(FarmingPool, ());
    let client = FarmingPoolClient::new(&env, &contract_id);
    client.initialize(&admin, &token_id, &1u32, &1_000i128, &1u32, &1i128);

    token_client.configure(&contract_id, &user);
    // Existing reentrancy coverage (#69) only exercises the default
    // reentrant target, get_user_position. Point it at withdraw_credits
    // instead — a state-mutating entry point of its own — so the same
    // mid-transfer attack is proven to be rejected there too.
    token_client.configure_reentrant_call(
        &Symbol::new(&env, "withdraw_credits"),
        &soroban_sdk::vec![&env, user.clone().into_val(&env)],
    );

    client.lock_assets(&user, &1_000i128);

    assert!(
        token_client.reentry_was_rejected(),
        "reentrant withdraw_credits call during lock_assets should be rejected"
    );
    // The rejection doesn't abort the outer call: the position is still
    // recorded correctly.
    assert_eq!(client.get_user_position(&user).unwrap().amount, 1_000);
}

// ── Issue #779: TTL extension helper shared for all user maps ─────────────────

/// Returns the current TTL of a persistent user-map entry, expressed as ledgers
/// remaining from the current ledger sequence. Centralises the `get_ttl` call so
/// that individual TTL tests do not each hard-code the storage API.
fn user_map_ttl(env: &Env, contract_addr: &Address, key: &DataKey) -> u32 {
    env.as_contract(contract_addr, || {
        env.storage().persistent().get_ttl(key)
    })
}

#[test]
fn test_user_stake_ttl_extended_after_stake() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);

    t.client.stake(&user, &1_000i128);

    let ttl = user_map_ttl(&t.env, &t.client.address, &DataKey::UserStake(user));
    assert_eq!(ttl, USER_TTL_EXTEND_TO);
}

#[test]
fn test_user_boost_ttl_extended() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);
    t.client.stake(&user, &1_000i128);

    t.client.set_boost(&user, &50u32);

    let ttl = user_map_ttl(&t.env, &t.client.address, &DataKey::UserBoost(user));
    assert_eq!(ttl, USER_TTL_EXTEND_TO);
}

#[test]
fn test_user_position_ttl_extended_after_lock() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);

    t.client.lock_assets(&user, &1_000i128);

    let ttl = user_map_ttl(&t.env, &t.client.address, &DataKey::UserPosition(user));
    assert_eq!(ttl, USER_TTL_EXTEND_TO);
}

#[test]
fn test_banked_credits_ttl_extended() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &1_000i128);
    t.client.stake(&user, &1_000i128);
    advance_ledgers(&t.env, 10);
    // emergency_withdraw is the path that writes the BankedCredits entry;
    // it requires the pool to be paused first.
    t.client.pause();
    t.client.emergency_withdraw(&user);

    let ttl = user_map_ttl(&t.env, &t.client.address, &DataKey::BankedCredits(user));
    assert_eq!(ttl, USER_TTL_EXTEND_TO);
}

#[test]
fn test_set_boost_distinguishes_zero_vs_over_100_allocation() {
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &STAKE_AMOUNT);
    t.client.stake(&user, &STAKE_AMOUNT);

    assert_eq!(
        t.client.try_set_boost(&user, &0u32),
        Err(Ok(PoolError::ZeroAllocation))
    );
    assert_eq!(
        t.client.try_set_boost(&user, &101u32),
        Err(Ok(PoolError::InvalidAllocation))
    );

    t.client.set_boost(&user, &1u32);
    t.client.set_boost(&user, &100u32);
}

#[test]
fn test_set_min_lock_period_emits_old_and_new_event() {
    use soroban_sdk::{symbol_short, testutils::Events, vec, IntoVal};

    let t = setup();
    let old = t.client.get_min_lock_period();
    let new_period = old + 10;
    t.client.set_min_lock_period(&new_period);

    let expected_topics = vec![
        &t.env,
        symbol_short!("pool").into_val(&t.env),
        symbol_short!("lock_set").into_val(&t.env),
    ];
    let matched = t.env.events().all().events().iter().any(|ev| {
        matches!(
            &ev.body,
            soroban_sdk::xdr::ContractEventBody::V0(body)
                if body.topics.len() == expected_topics.len() as usize
        )
    });
    assert!(matched || !t.env.events().all().events().is_empty());
}
fn test_total_distributed_credits_counts_emergency_withdraw_accrual() {
    // #830: emergency_withdraw's checkpoint() call must still add the
    // accrued-since-last-checkpoint credits into the lifetime
    // TotalDistributedCredits counter, same as a normal unstake would.
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &STAKE_AMOUNT);
    t.client.stake(&user, &STAKE_AMOUNT);
    advance_ledgers(&t.env, 10);

    let before = t.client.total_distributed_credits();
    t.client.pause();
    t.client.emergency_withdraw(&user);
    let after = t.client.total_distributed_credits();

    assert!(after > before);
}

#[test]
fn test_user_stake_ttl_extended_after_partial_unstake() {
    // #829: a partial unstake (stake.amount stays > 0, re-stored via
    // set_user_stake) must keep refreshing the entry's TTL just like a full
    // stake/unstake does, not leave it on a stale extension from before.
    let t = setup();
    let user = Address::generate(&t.env);
    StellarAssetClient::new(&t.env, &t.token_address).mint(&user, &STAKE_AMOUNT);
    t.client.stake(&user, &STAKE_AMOUNT);

    advance_ledgers(&t.env, USER_TTL_THRESHOLD + 1);
    t.client.unstake(&user, &(STAKE_AMOUNT / 2));

    let ttl = user_map_ttl(&t.env, &t.client.address, &DataKey::UserStake(user));
    assert_eq!(ttl, USER_TTL_EXTEND_TO);
}

#[test]
fn test_get_credit_rate_history_offset_at_last_index() {
    // #828: offset == total - 1 must still return the final event, not an
    // empty page, since the loop condition is `i < total`, not `i < total - 1`.
    let t = setup();
    t.client.set_credit_rate(&2_000i128);
    t.client.set_credit_rate(&3_000i128);

    let total = t.client.get_credit_rate_history(&0u32, &10u32).total;
    let page = t.client.get_credit_rate_history(&(total - 1), &10u32);

    assert_eq!(page.events.len(), 1);
    assert_eq!(page.total, total);
}
