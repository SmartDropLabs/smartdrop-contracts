#![no_std]
#![allow(deprecated)]

#[cfg(test)]
mod mock_fee_token;
#[cfg(test)]
mod mock_reentrant_token;
mod types;
mod whitelist_limits;

use soroban_sdk::{
    contract, contractimpl, symbol_short, token, Address, BytesN, Env, Executable, Vec,
};
use types::{
    AdminActionEvent, AdminActionHistoryPage, BankedCreditTotals, BoostConfig, BoostEvent,
    BoostHistoryPage, CreditRateEvent, CreditRateHistoryPage, DataKey, DistributionEvent,
    DistributionHistoryPage, GlobalMultiplierEvent, GlobalMultiplierHistoryPage,
    LeaderboardEntry, ListWhitelistedResponse, MultiplierAuditEntry, MultiplierAuditPage,
    PoolAnalytics, Position, StakeEvent, StakeHistoryPage, TierInfo, UserActivity, UserStake,
    WhitelistEvent, WhitelistHistoryPage,
};
pub use types::{
    MultiplierBreakdown, MultiplierData, MultiplierOptimization, PoolError, PoolInfo,
    Transparency, UserSummary,
};
pub use whitelist_limits::MAX_WHITELIST_BATCH_SIZE;

// Expose compiled WASM bytes so sibling crates (e.g. `factory`) can upload the
// real farming-pool contract in their integration tests via:
//   `env.deployer().upload_contract_wasm(farming_pool::WASM)`
// Gated behind `testutils` feature (enabled by factory's dev-dependency) so it
// is never included in on-chain release builds.
#[cfg(any(test, feature = "testutils"))]
mod wasm_import {
    // Scoped in its own module (per contractimport!'s documented pattern) so
    // its generated `WASM`/`Client` items don't collide with this crate's
    // own `#[contract]`-generated names. No sha256 pinning here — unlike
    // contractfile!, contractimport! doesn't require it, which matters
    // because this WASM is our own sibling crate's freshly-built output on
    // every CI run, not a fixed external artifact: Rust/LLVM codegen isn't
    // bit-for-bit reproducible across separate `cargo build` invocations of
    // the same source, so a hardcoded hash here would break intermittently
    // for reasons unrelated to any real content change.
    soroban_sdk::contractimport!(file = "../../target/wasm32v1-none/release/farming_pool.wasm");
}
#[cfg(any(test, feature = "testutils"))]
pub use wasm_import::WASM;

// Persistent-storage TTL: extend to ~60 days if below ~30 days (at ~5s/ledger).
const USER_TTL_THRESHOLD: u32 = 518_400;
const USER_TTL_EXTEND_TO: u32 = 1_036_800;

/// Current contract schema version, written by `initialize`/`migrate`. A pool
/// deployed before `SchemaVersion` was tracked at all reads back `SCHEMA_VERSION`
/// via `read_schema_version`'s `unwrap_or`, so it's treated as already current
/// rather than needing a migration.
const SCHEMA_VERSION: u32 = 1;

/// Sanity ceilings on `global_multiplier` and `credit_rate` (see #89).
///
/// `compute_credits` computes
/// `compute_total_stake(amount, allocation_pct, multiplier) * credit_rate * ledgers_elapsed`,
/// and `compute_total_stake` reduces to exactly `amount * multiplier` at
/// `allocation_pct = 100` (its worst case: `boosted = amount`, `principal = 0`).
/// The `/100` division in `compute_total_stake` therefore does *not* loosen
/// this bound at the boundary — the naive product below is tight, not a
/// conservative over-estimate.
///
/// Worst-case overflow chain:
///
/// ```text
/// amount_max * multiplier_max * credit_rate_max * elapsed_max <= i128::MAX / 16
/// ```
///
/// Inputs, chosen and justified independently of the multiplier/credit-rate
/// ceilings themselves:
/// - `amount_max = 10^18` — 100 billion whole tokens at Stellar's standard
///   7-decimal ("stroop") convention. Far above any realistic pool TVL, but
///   many orders of magnitude below `i128::MAX` (~1.7 x 10^38).
/// - `elapsed_max = 63_072_000` ledgers — ~10 years at 5s/ledger
///   (`10 * 365 * 24 * 3600 / 5`), a multi-year operational horizon between
///   checkpoints.
/// - Headroom factor of 16x, i.e. the worst-case product must not exceed
///   `i128::MAX / 16`, leaving ample margin beyond the bare non-overflow
///   requirement.
///
/// Solving for `multiplier_max * credit_rate_max`:
/// `(i128::MAX / 16) / (amount_max * elapsed_max) ≈ 1.686 x 10^11`.
///
/// Chosen ceilings (round, human-readable, at or below the derived bound):
/// - `MAX_GLOBAL_MULTIPLIER = 1_000`
/// - `MAX_CREDIT_RATE = 100_000_000` (10^8)
/// - product = 10^11, comfortably under the 1.686 x 10^11 budget.
///
/// Verification: `amount_max * multiplier_max * credit_rate_max * elapsed_max`
/// = `10^18 * 1_000 * 10^8 * 63_072_000` ≈ `6.307 x 10^36`, versus
/// `i128::MAX ≈ 1.701 x 10^38` — a headroom ratio of ~27x, comfortably
/// exceeding the required 16x. (For reference, the earlier sketch pair of
/// 1_000 / 1_000_000_000 gives a worst case of ≈ 6.307 x 10^37, which fits
/// under raw `i128::MAX` but only with ~2.7x headroom — it does not survive
/// this derivation's 16x margin, hence `MAX_CREDIT_RATE` here is 10x smaller.)
const MAX_GLOBAL_MULTIPLIER: u32 = 1_000;
const MAX_CREDIT_RATE: i128 = 100_000_000;
const MAX_STAKE_AMOUNT: i128 = 10i128.pow(18);
const MAX_LOCK_PERIOD: u32 = 63_072_000; // 10 years at 5s/ledger

fn bump_instance(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(USER_TTL_THRESHOLD, USER_TTL_EXTEND_TO);
}

fn bump_user(env: &Env, key: &DataKey) {
    env.storage()
        .persistent()
        .extend_ttl(key, USER_TTL_THRESHOLD, USER_TTL_EXTEND_TO);
}

fn require_initialized(env: &Env) -> Result<(), PoolError> {
    if !env.storage().instance().has(&DataKey::Admin) {
        return Err(PoolError::NotInitialized);
    }
    Ok(())
}

fn require_staking_not_paused(env: &Env) -> Result<(), PoolError> {
    if pool_is_paused(env) || pool_is_staking_paused(env) {
        return Err(PoolError::Paused);
    }
    Ok(())
}

fn require_withdrawals_not_paused(env: &Env) -> Result<(), PoolError> {
    if pool_is_paused(env) || pool_is_withdrawals_paused(env) {
        return Err(PoolError::Paused);
    }
    Ok(())
}

fn get_admin(env: &Env) -> Result<Address, PoolError> {
    env.storage()
        .instance()
        .get(&DataKey::Admin)
        .ok_or(PoolError::NotInitialized)
}

fn read_global_multiplier(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::GlobalMultiplier)
        .unwrap_or(1)
}

fn read_credit_rate(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::CreditRate)
        .unwrap_or(1)
}

fn read_total_credits(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalCredits)
        .unwrap_or(0)
}

fn get_stake_token(env: &Env) -> Result<Address, PoolError> {
    env.storage()
        .instance()
        .get(&DataKey::StakeToken)
        .ok_or(PoolError::NotInitialized)
}

fn read_min_lock_period(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::MinLockPeriod)
        .unwrap_or(0)
}

fn pool_is_paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::Paused)
        .unwrap_or(false)
}

fn pool_is_staking_paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::PausedStaking)
        .unwrap_or(false)
}

fn pool_is_withdrawals_paused(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::PausedWithdrawals)
        .unwrap_or(false)
}

fn read_global_multiplier_change_ledger(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::GlobalMultiplierChangeLedger)
        .unwrap_or(0)
}

fn read_schema_version(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::SchemaVersion)
        .unwrap_or(SCHEMA_VERSION)
}

fn get_user_boost(env: &Env, user: &Address) -> Option<u32> {
    let key = DataKey::UserBoost(user.clone());
    let value: Option<u32> = env.storage().persistent().get(&key);
    if value.is_some() {
        bump_user(env, &key);
    }
    value
}

fn get_user_stake(env: &Env, user: &Address) -> Option<UserStake> {
    let key = DataKey::UserStake(user.clone());
    let value: Option<UserStake> = env.storage().persistent().get(&key);
    if value.is_some() {
        bump_user(env, &key);
    }
    value
}

fn set_user_stake(env: &Env, user: &Address, stake: &UserStake) {
    let key = DataKey::UserStake(user.clone());
    let is_new = !env.storage().persistent().has(&key);
    env.storage().persistent().set(&key, stake);
    bump_user(env, &key);
    let mut users = get_staked_users_list(env);
    if !users.contains(user) {
        users.push_back(user.clone());
        set_staked_users_list(env, &users);
        if is_new {
            increment_unique_user_count(env);
        }
    }
}

fn remove_user_stake(env: &Env, user: &Address) {
    env.storage()
        .persistent()
        .remove(&DataKey::UserStake(user.clone()));
    let users = get_staked_users_list(env);
    let mut new_users: Vec<Address> = Vec::new(env);
    for u in users.iter() {
        if u != *user {
            new_users.push_back(u);
        }
    }
    set_staked_users_list(env, &new_users);
}

fn read_total_staked(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalStaked)
        .unwrap_or(0)
}

fn add_total_staked(env: &Env, amount: i128) {
    let total = env
        .storage()
        .instance()
        .get::<DataKey, i128>(&DataKey::TotalStaked)
        .unwrap_or(0);
    let new_total = total.checked_add(amount).expect("total stake overflow");
    env.storage()
        .instance()
        .set(&DataKey::TotalStaked, &new_total);
    update_peak_total_staked(env, new_total);
}

fn subtract_total_staked(env: &Env, amount: i128) {
    let total = env
        .storage()
        .instance()
        .get::<DataKey, i128>(&DataKey::TotalStaked)
        .unwrap_or(0);
    env.storage().instance().set(
        &DataKey::TotalStaked,
        &total.checked_sub(amount).expect("total stake underflow"),
    );
}

fn read_total_locked(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalLocked)
        .unwrap_or(0)
}

fn add_total_locked(env: &Env, amount: i128) {
    let total = env
        .storage()
        .instance()
        .get::<DataKey, i128>(&DataKey::TotalLocked)
        .unwrap_or(0);
    env.storage().instance().set(
        &DataKey::TotalLocked,
        &total.checked_add(amount).expect("total locked overflow"),
    );
}

fn subtract_total_locked(env: &Env, amount: i128) {
    let total = env
        .storage()
        .instance()
        .get::<DataKey, i128>(&DataKey::TotalLocked)
        .unwrap_or(0);
    env.storage().instance().set(
        &DataKey::TotalLocked,
        &total.checked_sub(amount).expect("total locked underflow"),
    );
}

fn read_boost_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::BoostCount)
        .unwrap_or(0)
}

fn increment_boost_count(env: &Env) {
    let count = read_boost_count(env);
    env.storage()
        .instance()
        .set(&DataKey::BoostCount, &(count + 1));
}

fn is_user_staked(env: &Env, user: &Address) -> bool {
    get_position(env, user).is_some() || get_user_stake(env, user).is_some()
}

fn increment_staked_user_count(env: &Env) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::StakedUserCount)
        .unwrap_or(0);
    env.storage()
        .instance()
        .set(&DataKey::StakedUserCount, &(count + 1));
}

fn decrement_staked_user_count(env: &Env) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::StakedUserCount)
        .unwrap_or(0);
    if count > 0 {
        env.storage()
            .instance()
            .set(&DataKey::StakedUserCount, &(count - 1));
    }
}

fn read_lock_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::LockCount)
        .unwrap_or(0)
}

fn increment_lock_count(env: &Env) {
    let count = read_lock_count(env);
    env.storage()
        .instance()
        .set(&DataKey::LockCount, &(count + 1));
}

fn read_unstake_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::UnstakeCount)
        .unwrap_or(0)
}

fn increment_unstake_count(env: &Env) {
    let count = read_unstake_count(env);
    env.storage()
        .instance()
        .set(&DataKey::UnstakeCount, &(count + 1));
}

fn read_active_stake_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::ActiveStakeCount)
        .unwrap_or(0)
}

// ── Feature 1: User Activity Tracking ────────────────────────────────────────

fn record_user_activity(env: &Env, user: &Address) {
    let key = DataKey::UserLastActivity(user.clone());
    let current_ledger = env.ledger().sequence();
    env.storage().persistent().set(&key, &current_ledger);
    bump_user(env, &key);
}

fn get_user_last_activity(env: &Env, user: &Address) -> Option<u32> {
    let key = DataKey::UserLastActivity(user.clone());
    let value: Option<u32> = env.storage().persistent().get(&key);
    if value.is_some() {
        bump_user(env, &key);
    }
    value
}

fn increment_user_activity_count(env: &Env, user: &Address) {
    let key = DataKey::UserActivityCount(user.clone());
    let count: u32 = env.storage().persistent().get(&key).unwrap_or(0);
    env.storage().persistent().set(&key, &(count + 1));
    bump_user(env, &key);
}

fn read_user_activity_count(env: &Env, user: &Address) -> u32 {
    let key = DataKey::UserActivityCount(user.clone());
    let count: u32 = env.storage().persistent().get(&key).unwrap_or(0);
    if count > 0 {
        bump_user(env, &key);
    }
    count
}

// ── Feature 2: Performance Tier System ───────────────────────────────────────

#[allow(dead_code)]
fn get_user_tier(env: &Env, user: &Address) -> u32 {
    let key = DataKey::UserTier(user.clone());
    let tier: u32 = env.storage().persistent().get(&key).unwrap_or(0);
    if tier > 0 {
        bump_user(env, &key);
    }
    tier
}

fn set_user_tier(env: &Env, user: &Address, tier: u32) {
    let key = DataKey::UserTier(user.clone());
    env.storage().persistent().set(&key, &tier);
    bump_user(env, &key);
}

fn get_user_tier_points(env: &Env, user: &Address) -> i128 {
    let key = DataKey::UserTierPoints(user.clone());
    let points: i128 = env.storage().persistent().get(&key).unwrap_or(0);
    if points > 0 {
        bump_user(env, &key);
    }
    points
}

fn add_user_tier_points(env: &Env, user: &Address, points: i128) {
    let key = DataKey::UserTierPoints(user.clone());
    let current = env
        .storage()
        .persistent()
        .get::<DataKey, i128>(&key)
        .unwrap_or(0);
    env.storage().persistent().set(&key, &(current + points));
    bump_user(env, &key);
}

// Calculate tier based on points and lock duration
fn calculate_user_tier(points: i128, lock_ledgers: u32) -> u32 {
    match (points, lock_ledgers) {
        (p, l) if p >= 10000 && l >= 2000000 => 3, // platinum: 10k+ points, 2M+ ledgers
        (p, l) if p >= 5000 && l >= 1000000 => 2,  // gold: 5k+ points, 1M+ ledgers
        (p, l) if p >= 1000 && l >= 500000 => 1,   // silver: 1k+ points, 500k+ ledgers
        _ => 0,                                    // bronze: default
    }
}

// ── Feature 3: Bulk Reward Distribution ──────────────────────────────────────

fn record_distribution_event(env: &Env, user_count: u32, total_amount: i128, admin: &Address) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::DistributionEventCount)
        .unwrap_or(0);
    let event = DistributionEvent {
        user_count,
        total_amount,
        admin: admin.clone(),
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::DistributionHistory(count), &event);
    env.storage()
        .instance()
        .set(&DataKey::DistributionEventCount, &(count + 1));
}

fn add_total_distributed_rewards(env: &Env, amount: i128) {
    let total: i128 = env
        .storage()
        .instance()
        .get(&DataKey::TotalDistributedRewards)
        .unwrap_or(0);
    env.storage().instance().set(
        &DataKey::TotalDistributedRewards,
        &total
            .checked_add(amount)
            .expect("reward distribution overflow"),
    );
}

// ── Feature 4: Extended Analytics ────────────────────────────────────────────

fn update_peak_total_staked(env: &Env, current_total: i128) {
    let peak: i128 = env
        .storage()
        .instance()
        .get(&DataKey::PeakTotalStaked)
        .unwrap_or(0);
    if current_total > peak {
        env.storage()
            .instance()
            .set(&DataKey::PeakTotalStaked, &current_total);
    }
}

fn increment_unique_user_count(env: &Env) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::UniqueUserCount)
        .unwrap_or(0);
    env.storage()
        .instance()
        .set(&DataKey::UniqueUserCount, &(count + 1));
}

#[allow(dead_code)]
fn decrement_unique_user_count(env: &Env) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::UniqueUserCount)
        .unwrap_or(0);
    if count > 0 {
        env.storage()
            .instance()
            .set(&DataKey::UniqueUserCount, &(count - 1));
    }
}

fn read_unique_user_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::UniqueUserCount)
        .unwrap_or(0)
}

fn increment_active_stake_count(env: &Env) {
    let count = read_active_stake_count(env);
    env.storage()
        .instance()
        .set(&DataKey::ActiveStakeCount, &(count + 1));
}

fn decrement_active_stake_count(env: &Env) {
    let count = read_active_stake_count(env);
    if count > 0 {
        env.storage()
            .instance()
            .set(&DataKey::ActiveStakeCount, &(count - 1));
    }
}

fn read_credit_rate_change_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::CreditRateChangeCount)
        .unwrap_or(0)
}

fn increment_credit_rate_change_count(env: &Env) {
    let count = read_credit_rate_change_count(env);
    env.storage()
        .instance()
        .set(&DataKey::CreditRateChangeCount, &(count + 1));
}

fn get_emergency_withdrawal_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::EmergencyWithdrawalCount)
        .unwrap_or(0)
}

fn increment_emergency_withdrawal_count(env: &Env) {
    let count = get_emergency_withdrawal_count(env);
    env.storage().instance().set(
        &DataKey::EmergencyWithdrawalCount,
        &(count.saturating_add(1)),
    );
}

fn set_banked_credits(env: &Env, user: &Address, totals: BankedCreditTotals) {
    let key = DataKey::BankedCredits(user.clone());
    env.storage().persistent().set(&key, &totals);
    bump_user(env, &key);
}

fn add_total_distributed_credits(env: &Env, amount: i128) {
    let total = env
        .storage()
        .instance()
        .get::<DataKey, i128>(&DataKey::TotalDistributedCredits)
        .unwrap_or(0);
    env.storage().instance().set(
        &DataKey::TotalDistributedCredits,
        &total.checked_add(amount).expect("total credits overflow"),
    );
}

fn add_total_credits(env: &Env, amount: i128) {
    let total = read_total_credits(env);
    env.storage().instance().set(
        &DataKey::TotalCredits,
        &total.checked_add(amount).expect("total credits overflow"),
    );
}

fn read_total_banked_credits(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalBankedCredits)
        .unwrap_or(0)
}

fn add_total_banked_credits(env: &Env, amount: i128) {
    let total = read_total_banked_credits(env);
    env.storage().instance().set(
        &DataKey::TotalBankedCredits,
        &total
            .checked_add(amount)
            .expect("total banked credits overflow"),
    );
}

fn subtract_total_banked_credits(env: &Env, amount: i128) {
    let total = read_total_banked_credits(env);
    env.storage().instance().set(
        &DataKey::TotalBankedCredits,
        &total
            .checked_sub(amount)
            .expect("total banked credits underflow"),
    );
}

fn read_total_credits_earned(env: &Env, user: &Address) -> i128 {
    let key = DataKey::TotalCreditsEarned(user.clone());
    env.storage().persistent().get(&key).unwrap_or(0)
}

fn add_total_credits_earned(env: &Env, user: &Address, amount: i128) {
    let key = DataKey::TotalCreditsEarned(user.clone());
    let total = env
        .storage()
        .persistent()
        .get::<DataKey, i128>(&key)
        .unwrap_or(0);
    env.storage().persistent().set(
        &key,
        &total
            .checked_add(amount)
            .expect("user lifetime credits overflow"),
    );
    bump_user(env, &key);
}

fn read_total_deposits(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalDeposits)
        .unwrap_or(0)
}

fn add_total_deposits(env: &Env, amount: i128) {
    let total = env
        .storage()
        .instance()
        .get::<DataKey, i128>(&DataKey::TotalDeposits)
        .unwrap_or(0);
    env.storage().instance().set(
        &DataKey::TotalDeposits,
        &total.checked_add(amount).expect("total deposits overflow"),
    );
}

fn read_total_withdrawals(env: &Env) -> i128 {
    env.storage()
        .instance()
        .get(&DataKey::TotalWithdrawals)
        .unwrap_or(0)
}

fn add_total_withdrawals(env: &Env, amount: i128) {
    let total = env
        .storage()
        .instance()
        .get::<DataKey, i128>(&DataKey::TotalWithdrawals)
        .unwrap_or(0);
    env.storage().instance().set(
        &DataKey::TotalWithdrawals,
        &total
            .checked_add(amount)
            .expect("total withdrawals overflow"),
    );
}

fn read_total_boost_allocations(env: &Env) -> u64 {
    env.storage()
        .instance()
        .get(&DataKey::TotalBoostAlloc)
        .unwrap_or(0)
}

fn add_total_boost_allocation(env: &Env, delta: i64) {
    let total = read_total_boost_allocations(env);
    if delta >= 0 {
        env.storage().instance().set(
            &DataKey::TotalBoostAlloc,
            &total
                .checked_add(delta as u64)
                .expect("total boost alloc overflow"),
        );
    } else {
        let sub = (-delta) as u64;
        env.storage().instance().set(
            &DataKey::TotalBoostAlloc,
            &total.checked_sub(sub).expect("total boost alloc underflow"),
        );
    }
}

fn read_boost_user_count(env: &Env) -> u32 {
    env.storage()
        .instance()
        .get(&DataKey::BoostUserCount)
        .unwrap_or(0)
}

fn increment_boost_user_count(env: &Env) {
    let count = read_boost_user_count(env);
    env.storage()
        .instance()
        .set(&DataKey::BoostUserCount, &(count + 1));
}

fn decrement_boost_user_count(env: &Env) {
    let count = read_boost_user_count(env);
    if count > 0 {
        env.storage()
            .instance()
            .set(&DataKey::BoostUserCount, &(count - 1));
    }
}

fn get_position(env: &Env, user: &Address) -> Option<Position> {
    let key = DataKey::UserPosition(user.clone());
    let value: Option<Position> = env.storage().persistent().get(&key);
    if value.is_some() {
        bump_user(env, &key);
    }
    value
}

fn set_position(env: &Env, user: &Address, position: &Position) {
    let key = DataKey::UserPosition(user.clone());
    let is_new = !env.storage().persistent().has(&key);
    env.storage().persistent().set(&key, position);
    bump_user(env, &key);
    let mut users = get_locked_users_list(env);
    if !users.contains(user) {
        users.push_back(user.clone());
        set_locked_users_list(env, &users);
        if is_new {
            increment_unique_user_count(env);
        }
    }
}

fn remove_position(env: &Env, user: &Address) {
    env.storage()
        .persistent()
        .remove(&DataKey::UserPosition(user.clone()));
    let users = get_locked_users_list(env);
    let mut new_users: Vec<Address> = Vec::new(env);
    for u in users.iter() {
        if u != *user {
            new_users.push_back(u);
        }
    }
    set_locked_users_list(env, &new_users);
}

fn whitelist_enabled(env: &Env) -> bool {
    env.storage()
        .instance()
        .get(&DataKey::WhitelistEnabled)
        .unwrap_or(false)
}

fn is_user_whitelisted(env: &Env, user: &Address) -> bool {
    let key = DataKey::Whitelisted(user.clone());
    let ok = env.storage().persistent().get(&key).unwrap_or(false);
    if ok {
        bump_user(env, &key);
    }
    ok
}

fn get_whitelisted_users_list(env: &Env) -> Vec<Address> {
    env.storage()
        .instance()
        .get(&DataKey::WhitelistedUsers)
        .unwrap_or(Vec::new(env))
}

fn set_whitelisted_users_list(env: &Env, users: &Vec<Address>) {
    env.storage()
        .instance()
        .set(&DataKey::WhitelistedUsers, users);
}

fn get_staked_users_list(env: &Env) -> Vec<Address> {
    env.storage()
        .instance()
        .get(&DataKey::StakedUsers)
        .unwrap_or(Vec::new(env))
}

fn set_staked_users_list(env: &Env, users: &Vec<Address>) {
    env.storage().instance().set(&DataKey::StakedUsers, users);
}

fn get_locked_users_list(env: &Env) -> Vec<Address> {
    env.storage()
        .instance()
        .get(&DataKey::LockedUsers)
        .unwrap_or(Vec::new(env))
}

fn set_locked_users_list(env: &Env, users: &Vec<Address>) {
    env.storage().instance().set(&DataKey::LockedUsers, users);
}

// ── History recording helpers ────────────────────────────────────────────────

fn record_whitelist_event(env: &Env, user: &Address, added: bool) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::WhitelistEventCount)
        .unwrap_or(0);
    let event = WhitelistEvent {
        user: user.clone(),
        added,
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::WhitelistHistory(count), &event);
    env.storage()
        .instance()
        .set(&DataKey::WhitelistEventCount, &(count + 1));
}

fn record_boost_event(env: &Env, user: &Address, old_allocation: u32, new_allocation: u32) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::BoostEventCount)
        .unwrap_or(0);
    let event = BoostEvent {
        user: user.clone(),
        old_allocation,
        new_allocation,
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::BoostHistory(count), &event);
    env.storage()
        .instance()
        .set(&DataKey::BoostEventCount, &(count + 1));
}

fn record_stake_event(env: &Env, user: &Address, action: soroban_sdk::Symbol, amount: i128) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::StakeEventCount)
        .unwrap_or(0);
    let event = StakeEvent {
        user: user.clone(),
        action,
        amount,
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::StakeHistory(count), &event);
    env.storage()
        .instance()
        .set(&DataKey::StakeEventCount, &(count + 1));
}

fn record_admin_action(env: &Env, action: soroban_sdk::Symbol, admin: &Address) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::AdminActionCount)
        .unwrap_or(0);
    let event = AdminActionEvent {
        action,
        admin: admin.clone(),
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::AdminActionHistory(count), &event);
    env.storage()
        .instance()
        .set(&DataKey::AdminActionCount, &(count + 1));
}

fn read_multiplier_audit_count(env: &Env, user: &Address) -> u32 {
    env.storage()
        .persistent()
        .get(&DataKey::MultiplierAuditCount(user.clone()))
        .unwrap_or(0)
}

fn record_multiplier_change(env: &Env, user: &Address, old_multiplier: u32, new_multiplier: u32) {
    let count = read_multiplier_audit_count(env, user);
    let entry = MultiplierAuditEntry {
        user: user.clone(),
        old_multiplier,
        new_multiplier,
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::MultiplierAuditHistory(user.clone(), count), &entry);
    env.storage()
        .persistent()
        .set(&DataKey::MultiplierAuditCount(user.clone()), &(count + 1));
}

// ── #310 — Credit rate history ────────────────────────────────────────────────

fn record_credit_rate_change(env: &Env, old_rate: i128, new_rate: i128) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::CreditRateEventCount)
        .unwrap_or(0);
    let event = CreditRateEvent {
        old_rate,
        new_rate,
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::CreditRateHistory(count), &event);
    env.storage()
        .instance()
        .set(&DataKey::CreditRateEventCount, &(count + 1));
}

// ── #311 — Global multiplier history ─────────────────────────────────────────

fn record_global_multiplier_change(env: &Env, old_multiplier: u32, new_multiplier: u32) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::GlobalMultiplierEventCount)
        .unwrap_or(0);
    let event = GlobalMultiplierEvent {
        old_multiplier,
        new_multiplier,
        ledger: env.ledger().sequence(),
    };
    env.storage()
        .persistent()
        .set(&DataKey::GlobalMultiplierHistory(count), &event);
    env.storage()
        .instance()
        .set(&DataKey::GlobalMultiplierEventCount, &(count + 1));
}

// ── Boost calculation ─────────────────────────────────────────────────────────

/// Compute the effective total stake for credit accrual.
///
/// Splits `amount` into a principal portion and a boosted virtual portion.
/// The computation uses a single trailing division so small stakes do not
/// lose their boost to intermediate truncation (#284):
///   total_stake = amount * (100 - allocation_pct + allocation_pct * multiplier) / 100
///
/// This is algebraically identical to the split form
/// (`boosted = amount * allocation_pct / 100`, `principal = amount - boosted`,
/// `virtual = boosted * multiplier`) but defers the `/ 100` until after all
/// multiplication, so e.g. `amount = 1, allocation_pct = 1, multiplier = 1000`
/// yields `10` instead of truncating `boosted` to `0` and returning `1`.
///
/// With no boost (allocation_pct = 0) total_stake == amount.
fn compute_total_stake(amount: i128, allocation_pct: u32, multiplier: u32) -> i128 {
    let alloc = allocation_pct as i128;
    let mult = multiplier as i128;
    amount * (100 - alloc + alloc * mult) / 100
}

/// Stake-size reward multiplier in percent, as specified by #616.
///
/// This is deliberately separate from the point-based `TierInfo.reward_multiplier`
/// (basis points, #555): large stakes earn 1.5x/2x credits here regardless of
/// the user's performance tier. Thresholds are strictly greater-than so the
/// boundary amounts themselves stay in the lower band.
fn get_tier_multiplier(stake_amount: i128) -> u32 {
    if stake_amount > 1_000_000 {
        200
    } else if stake_amount > 100_000 {
        150
    } else {
        100
    }
}

/// The next stake-size band above `stake_amount` as
/// `(tier_multiplier_pct, extra_stake_needed)`, or `None` in the top band.
/// Mirrors the strictly-greater-than thresholds of `get_tier_multiplier`.
fn next_tier_step(stake_amount: i128) -> Option<(u32, i128)> {
    if stake_amount > 1_000_000 {
        None
    } else if stake_amount > 100_000 {
        Some((200, 1_000_001 - stake_amount))
    } else {
        Some((150, 100_001 - stake_amount))
    }
}

fn compute_credits(
    amount: i128,
    allocation_pct: u32,
    multiplier: u32,
    credit_rate: i128,
    ledgers_elapsed: u32,
) -> Result<i128, PoolError> {
    let base = compute_total_stake(amount, allocation_pct, multiplier)
        .checked_mul(credit_rate)
        .and_then(|t| t.checked_mul(ledgers_elapsed as i128))
        .ok_or(PoolError::InvalidCreditRate)?;
    base.checked_mul(get_tier_multiplier(amount) as i128)
        .ok_or(PoolError::InvalidCreditRate)
        .map(|result| result / 100)
}

fn compute_stake_accrual(env: &Env, user: &Address, stake: &UserStake, current: u32) -> Result<i128, PoolError> {
    let allocation_pct = get_user_boost(env, user).unwrap_or(0);
    let current_multiplier = read_global_multiplier(env);
    let change_ledger = read_global_multiplier_change_ledger(env);
    let elapsed_since_start = current.saturating_sub(stake.start_ledger);

    if stake.multiplier == current_multiplier || change_ledger <= stake.start_ledger {
        return compute_credits(
            stake.amount,
            allocation_pct,
            stake.multiplier,
            stake.credit_rate,
            elapsed_since_start,
        );
    }

    let pre_change_elapsed = change_ledger
        .saturating_sub(stake.start_ledger)
        .min(elapsed_since_start);
    let post_change_elapsed = current
        .saturating_sub(change_ledger)
        .min(elapsed_since_start.saturating_sub(pre_change_elapsed));

    let pre_credits = compute_credits(
        stake.amount,
        allocation_pct,
        stake.multiplier,
        stake.credit_rate,
        pre_change_elapsed,
    )?;
    let post_credits = compute_credits(
        stake.amount,
        allocation_pct,
        current_multiplier,
        stake.credit_rate,
        post_change_elapsed,
    )?;
    Ok(pre_credits + post_credits)
}

/// Snapshot the user's current credit accrual and adopt the latest global
/// multiplier and credit rate.
///
/// This is called internally by `stake`, `unstake`, and `set_boost` to
/// freeze the user's accrued credits under the *old* rate/multiplier before
/// switching them to the *current* values for future accrual.
///
/// # Design trade-off: rate changes between checkpoints
///
/// `credit_rate` and `global_multiplier` are global parameters that can be
/// changed by the admin at any time (via `set_credit_rate` /
/// `set_global_multiplier`). Because each user's snapshot is only updated
/// when *they* trigger a checkpoint (stake, unstake, or set_boost), users
/// who checkpoint less frequently may earn credits at a different effective
/// rate than those who checkpoint more often during a rate change window.
///
/// This is an intentional design choice: it keeps credit accrual fully
/// local to each user's storage entry (no shared counter to synchronise),
/// avoids front-running concerns around rate changes, and ensures that the
/// cost of a rate change is O(1) rather than O(n) in the number of users.
/// Integrators should be aware that a user's on-chain credit balance may
/// temporarily reflect an outdated rate until their next checkpoint.
///
/// Helper function to perform a checkpoint on a user's `UserStake`.
///
/// Computes and banks accrued credits based on the active boost configuration,
/// updates `start_ledger`, and snapshots current global multiplier / credit rate.
/// Emits `(symbol_short!("pool"), symbol_short!("chkpt"))` when accrued > 0.
fn checkpoint(env: &Env, user: &Address, stake: &mut UserStake) {
    let current = env.ledger().sequence();
    let accrued = compute_stake_accrual(env, user, stake, current).unwrap_or(0);
    stake.credits_banked += accrued;
    add_total_credits(env, accrued);
    add_total_distributed_credits(env, accrued);
    if accrued > 0 {
        add_total_banked_credits(env, accrued);
        add_total_credits_earned(env, user, accrued);
    }
    stake.start_ledger = current;
    stake.credit_rate = read_credit_rate(env);
    
    let old_multiplier = stake.multiplier;
    let new_multiplier = read_global_multiplier(env);
    stake.multiplier = new_multiplier;
    
    // Record multiplier change for audit (#679)
    if old_multiplier != new_multiplier {
        record_multiplier_change(env, user, old_multiplier, new_multiplier);
    }

    if accrued > 0 {
        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("chkpt")),
            (user.clone(), accrued, stake.credits_banked),
        );
    }
}

fn checkpoint_position(env: &Env, user: &Address, position: &mut Position) {
    let current = env.ledger().sequence();
    let elapsed = current.saturating_sub(position.checkpoint_ledger);
    let delta = compute_credits(position.amount, 0, 1, position.credit_rate, elapsed).unwrap_or(0);
    position.total_credits += delta;
    add_total_credits(env, delta);
    add_total_distributed_credits(env, delta);
    if delta > 0 {
        add_total_banked_credits(env, delta);
        add_total_credits_earned(env, user, delta);
    }
    position.checkpoint_ledger = current;
    position.credit_rate = read_credit_rate(env);

    if delta > 0 {
        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("chkpt")),
            (user.clone(), delta, position.total_credits),
        );
    }
}

#[contract]
pub struct FarmingPool;

#[contractimpl]
impl FarmingPool {
    /// Initialize the pool. `global_multiplier` and `credit_rate` are bounded
    /// by `MAX_GLOBAL_MULTIPLIER`/`MAX_CREDIT_RATE` — see #89 for the
    /// overflow-safety derivation shared with `set_global_multiplier` and
    /// `set_credit_rate`.
    pub fn initialize(
        env: Env,
        admin: Address,
        stake_token: Address,
        global_multiplier: u32,
        credit_rate: i128,
        min_lock_period: u32,
        min_stake_amount: i128,
    ) -> Result<(), PoolError> {
        if env.storage().instance().has(&DataKey::Admin) {
            return Err(PoolError::AlreadyInitialized);
        }
        // Ceilings mirror `set_global_multiplier`/`set_credit_rate` — see #89.
        if !(1..=MAX_GLOBAL_MULTIPLIER).contains(&global_multiplier) {
            return Err(PoolError::InvalidGlobalMultiplier);
        }
        if credit_rate <= 0 || credit_rate > MAX_CREDIT_RATE {
            return Err(PoolError::InvalidCreditRate);
        }
        // Same ceiling `set_min_lock_period` enforces; without it a pool could be
        // deployed with a lock period the admin setter would refuse.
        if min_lock_period > MAX_LOCK_PERIOD {
            return Err(PoolError::InvalidLockPeriod);
        }
        let min_stake = if min_stake_amount <= 0 {
            1i128
        } else {
            min_stake_amount
        };
        if min_stake > MAX_STAKE_AMOUNT {
            return Err(PoolError::InvalidMinStakeAmount);
        }

        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .set(&DataKey::StakeToken, &stake_token);
        env.storage()
            .instance()
            .set(&DataKey::GlobalMultiplier, &global_multiplier);
        env.storage()
            .instance()
            .set(&DataKey::CreditRate, &credit_rate);
        env.storage()
            .instance()
            .set(&DataKey::MinLockPeriod, &min_lock_period);
        env.storage()
            .instance()
            .set(&DataKey::MinStakeAmount, &min_stake);
        env.storage().instance().set(&DataKey::TotalStaked, &0i128);
        env.storage().instance().set(&DataKey::TotalLocked, &0i128);
        env.storage().instance().set(&DataKey::TotalCredits, &0i128);
        env.storage()
            .instance()
            .set(&DataKey::TotalBankedCredits, &0i128);
        env.storage()
            .instance()
            .set(&DataKey::TotalDeposits, &0i128);
        env.storage()
            .instance()
            .set(&DataKey::TotalWithdrawals, &0i128);
        env.storage()
            .instance()
            .set(&DataKey::SchemaVersion, &SCHEMA_VERSION);
        bump_instance(&env);
        Ok(())
    }

    pub fn admin(env: Env) -> Result<Address, PoolError> {
        bump_instance(&env);
        get_admin(&env)
    }

    /// Return the stake token address configured for the pool (#558).
    pub fn stake_token(env: Env) -> Result<Address, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        get_stake_token(&env)
    }

    /// Alias for `stake_token` for consistency with getter conventions (#558).
    pub fn get_stake_token(env: Env) -> Result<Address, PoolError> {
        Self::stake_token(env)
    }

    /// Propose an admin handoff. The proposed admin must separately call
    /// `accept_admin` and authorise the call before the handoff completes.
    ///
    /// Proposing the current admin cancels any pending handoff. A new proposal
    /// also overwrites an existing pending handoff.
    /// Emits `("pool", "adm_prop")` with `(current_admin, proposed_admin)`.
    /// Overwriting or cancelling an existing handoff also emits
    /// `("pool", "adm_cnl")` with `(current_admin, cancelled_admin)`.
    pub fn propose_admin(env: Env, new_admin: Address) -> Result<(), PoolError> {
        let current = get_admin(&env)?;
        current.require_auth();
        bump_instance(&env);

        let pending: Option<Address> = env.storage().instance().get(&DataKey::PendingAdmin);
        if new_admin == current {
            env.storage().instance().remove(&DataKey::PendingAdmin);
            if let Some(cancelled_admin) = pending {
                env.events().publish(
                    (symbol_short!("pool"), symbol_short!("adm_cnl")),
                    (current.clone(), cancelled_admin),
                );
            }
        } else {
            if let Some(cancelled_admin) = pending {
                if cancelled_admin != new_admin {
                    env.events().publish(
                        (symbol_short!("pool"), symbol_short!("adm_cnl")),
                        (current.clone(), cancelled_admin),
                    );
                }
            }
            env.storage()
                .instance()
                .set(&DataKey::PendingAdmin, &new_admin);
        }
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("adm_prop")),
            (current, new_admin),
        );
        Ok(())
    }

    /// Accept the pending admin handoff. Only the proposed admin can authorise.
    pub fn accept_admin(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let pending: Address = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdmin)
            .ok_or(PoolError::NoPendingAdmin)?;
        pending.require_auth();
        let current = get_admin(&env)?;
        bump_instance(&env);

        env.storage().instance().set(&DataKey::Admin, &pending);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("adm_xfr")),
            (current, pending),
        );
        Ok(())
    }

    /// Admin: transfer admin rights to `new_admin` in one step.
    ///
    /// Deprecated: use `propose_admin` followed by `accept_admin` so the new
    /// admin must prove control of its address before the handoff completes.
    /// Emits a `("pool", "adm_xfr")` event with `(old_admin, new_admin)` tuple.
    #[deprecated(note = "use propose_admin followed by accept_admin")]
    pub fn transfer_admin(env: Env, new_admin: Address) -> Result<(), PoolError> {
        let current = get_admin(&env)?;
        current.require_auth();
        bump_instance(&env);

        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("adm_xfr")),
            (current, new_admin),
        );
        Ok(())
    }

    pub fn schema_version(env: Env) -> u32 {
        bump_instance(&env);
        read_schema_version(&env)
    }

    /// Schema migration entry-point (currently a no-op placeholder).
    ///
    /// This function exists so that future schema version bumps can perform
    /// data migrations inside the same entry-point without changing the ABI.
    /// At present `SCHEMA_VERSION == 1` and no stored data needs
    /// transformation, so the call simply stamps the current version and
    /// returns the previous one.
    ///
    /// Admin-only. Returns the schema version *before* this call.
    ///
    /// # Behaviour once real migrations are needed
    ///
    /// When `SCHEMA_VERSION` is bumped, add a `match` over the old version
    /// that performs the necessary storage reads/writes (e.g. re-encoding a
    /// stored struct, adding a new field with a default value, etc.) **before**
    /// writing the new `SCHEMA_VERSION`. Each migration step must be idempotent
    /// and should be tested in isolation.
    pub fn migrate(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);

        let current = read_schema_version(&env);
        let target = SCHEMA_VERSION;

        if current < target {
            let mut version = current;
            while version < target {
                match version {
                    0 => {
                        // Initial schema tracking migration (v0 -> v1)
                        version = 1;
                    }
                    1 => {
                        // Schema migration v1 -> v2 (placeholder for v1 -> v2 transformations)
                        version = 2;
                    }
                    _ => break,
                }
            }
            env.storage()
                .instance()
                .set(&DataKey::SchemaVersion, &target);
        }

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("migrated")),
            (current, target),
        );
        record_admin_action(&env, symbol_short!("migrate"), &admin);
        Ok(current)
    }

    pub fn upgrade(env: Env, new_wasm_hash: BytesN<32>) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);

        // Capture the old WASM hash before replacing it so the upgrade event
        // provides a complete audit trail of which version was replaced (#291).
        let old_wasm_hash = match env.current_contract_address().executable() {
            Some(Executable::Wasm(hash)) => Some(hash),
            _ => None,
        };

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("upgraded")),
            (old_wasm_hash, new_wasm_hash.clone()),
        );

        record_admin_action(&env, symbol_short!("upgrade"), &admin);

        env.deployer().update_current_contract_wasm(new_wasm_hash);
        Ok(())
    }

    /// Admin: re-initialize a user's banked credits after TTL expiry (#290).
    ///
    /// If a user's `BankedCredits` storage entry expired due to TTL, this
    /// function allows the admin to restore it from verified off-chain records.
    /// The admin must provide the correct position and stake credit totals as
    /// known from the last checkpoint before expiry.
    ///
    /// This does NOT restore the user's stake or position (those require a new
    /// `stake` or `lock_assets` call) — only their banked credit history so
    /// they do not lose previously-earned credits.
    pub fn recover_banked_credits(
        env: Env,
        user: Address,
        position_credits: i128,
        stake_credits: i128,
    ) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        if position_credits < 0 || stake_credits < 0 {
            return Err(PoolError::InvalidAmount);
        }
        bump_instance(&env);

        set_banked_credits(
            &env,
            &user,
            BankedCreditTotals {
                position_credits,
                stake_credits,
            },
        );

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("recov")),
            (user, position_credits, stake_credits),
        );
        Ok(())
    }

    /// Lock assets for the minimum lock period. A top-up checkpoints the
    /// existing position and extends its whole-position unlock ledger to the
    /// later of the existing unlock ledger and a fresh period from this call.
    ///
    /// # Reentrancy posture (#398)
    ///
    /// `stake_token` is admin-supplied and therefore not necessarily a trusted
    /// Stellar Asset Contract — a non-standard `transfer` could call back into
    /// this contract while it is still executing. Two independent defenses
    /// apply, in order:
    ///
    /// 1. **Checks-effects-interactions.** Every validation runs first, the
    ///    position (including the extended unlock ledger) is written to
    ///    storage, and only then is `token::transfer` called. A reentrant call
    ///    therefore observes the already-updated position rather than a
    ///    half-applied one, so it cannot withdraw or re-credit more than the
    ///    post-deposit position allows. `token::Client::transfer` returns
    ///    `()` on success and traps on failure, so a failed transfer reverts the
    ///    whole invocation and leaves no partial deposit (see #363).
    /// 2. **Host-level reentry prohibition.** Soroban's `ContractReentryMode`
    ///    defaults to `Prohibited`, so a token that tries to reenter this
    ///    contract during the transfer traps with "Contract re-entry is not
    ///    allowed" before any of our code runs.
    ///
    /// Both properties are covered by the reentrancy tests in `test.rs`
    /// (`test_lock_assets_reentrant_transfer_is_rejected_and_final_state_is_correct`
    /// and `test_lock_assets_reverts_entirely_if_stake_token_naively_reenters`),
    /// which use `MockReentrantToken` / `MockNaiveReentrantToken` to attempt
    /// the reentry mid-transfer. No code change is required for the reported
    /// concern; this comment records the verification.
    pub fn lock_assets(env: Env, user: Address, amount: i128) -> Result<(), PoolError> {
        user.require_auth();
        require_initialized(&env)?;
        require_staking_not_paused(&env)?;

        if amount <= 0 {
            return Err(PoolError::InvalidAmount);
        }
        if amount > MAX_STAKE_AMOUNT {
            return Err(PoolError::ExceedsMaxStake);
        }

        if whitelist_enabled(&env) && !is_user_whitelisted(&env, &user) {
            return Err(PoolError::NotWhitelisted);
        }
        let existing_amount = get_position(&env, &user).map_or(0i128, |p| p.amount);
        let total_amount = existing_amount + amount;
        let min_stake = Self::get_min_stake_amount(env.clone())?;
        if total_amount < min_stake {
            return Err(PoolError::BelowMinimumStake);
        }
        if total_amount > MAX_STAKE_AMOUNT {
            return Err(PoolError::ExceedsMaxStake);
        }

        // Same pre-write guards as `stake`: pool-wide totals must not overflow
        // (`add_total_staked` / `add_total_locked` would trap via `expect`), and
        // the caller must be funded. Both are decided before any write or
        // cross-contract call.
        read_total_staked(&env)
            .checked_add(amount)
            .ok_or(PoolError::ExceedsMaxStake)?;
        read_total_locked(&env)
            .checked_add(amount)
            .ok_or(PoolError::ExceedsMaxStake)?;

        let stake_token = get_stake_token(&env)?;
        let token_client = token::TokenClient::new(&env, &stake_token);
        let caller_balance = match token_client.try_balance(&user) {
            Ok(Ok(balance)) => balance,
            _ => return Err(PoolError::InvalidStakeToken),
        };
        if caller_balance < amount {
            return Err(PoolError::InsufficientBalance);
        }

        bump_instance(&env);

        let was_staked = is_user_staked(&env, &user);
        let current = env.ledger().sequence();
        let mut position = if let Some(mut existing) = get_position(&env, &user) {
            checkpoint_position(&env, &user, &mut existing);
            existing.amount += amount;

            // Issue #376: Update lock_ledger to current ledger for additional deposits
            // This ensures the lock period is based on the most recent deposit, not the original
            existing.lock_ledger = current;
            let fresh_unlock = current.saturating_add(read_min_lock_period(&env));
            existing.unlock_ledger = existing.unlock_ledger.max(fresh_unlock);
            existing
        } else {
            Position {
                amount,
                lock_ledger: current,
                unlock_ledger: current.saturating_add(read_min_lock_period(&env)),
                checkpoint_ledger: current,
                total_credits: 0,
                credit_rate: read_credit_rate(&env),
            }
        };

        position.credit_rate = read_credit_rate(&env);

        // Checks-effects-interactions: persist state *before* the external
        // token transfer below. `stake_token` is an admin-supplied address,
        // not necessarily a trusted Stellar Asset Contract, and its
        // `transfer` is a synchronous cross-contract call that could
        // otherwise observe (or, on a future host that permits it, mutate)
        // this position while it's still only a local variable. If the
        // transfer fails, the whole invocation reverts and this write is
        // rolled back with it — Soroban's per-invocation atomicity, not
        // manual sequencing, is what keeps this safe on failure. See #69.
        set_position(&env, &user, &position);
        if !was_staked && is_user_staked(&env, &user) {
            increment_staked_user_count(&env);
        }
        increment_lock_count(&env);
        add_total_staked(&env, amount);
        add_total_locked(&env, amount);
        add_total_deposits(&env, amount);

        // Verify the pool actually received the full amount, as `stake` does. A
        // fee-on-transfer or under-delivering token would otherwise leave the
        // locked position backed by less than its recorded amount. Returning an
        // error reverts the whole invocation, including the position write above.
        let pool_before = token_client.balance(&env.current_contract_address());
        token_client.transfer(&user, env.current_contract_address(), &amount);
        let pool_after = token_client.balance(&env.current_contract_address());
        if pool_after.checked_sub(pool_before).unwrap_or(0) < amount {
            return Err(PoolError::TransferAmountMismatch);
        }

        env.events().publish(
            (symbol_short!("pool"), symbol_short!("locked")),
            (user.clone(), amount, position.amount),
        );

        record_stake_event(&env, &user, symbol_short!("lock"), amount);
        record_user_activity(&env, &user);
        increment_user_activity_count(&env, &user);
        add_user_tier_points(
            &env,
            &user,
            (amount / 1000000) + (read_min_lock_period(&env) as i128 / 100000),
        );

        Ok(())
    }

    /// Unlocks staked assets and emits `(user, amount, credits_earned,
    /// total_credits)` (#842). `credits_earned` is the accrued delta of the
    /// user's position; `total_credits` matches `total_credits_earned(user)`.
    pub fn unlock_assets(env: Env, user: Address, amount: i128) -> Result<(), PoolError> {
        user.require_auth();
        require_initialized(&env)?;
        require_withdrawals_not_paused(&env)?;

        if amount <= 0 {
            return Err(PoolError::InvalidAmount);
        }
        if amount > MAX_STAKE_AMOUNT {
            return Err(PoolError::ExceedsMaxStake);
        }
        bump_instance(&env);

        let was_staked = is_user_staked(&env, &user);
        let mut position = get_position(&env, &user).ok_or(PoolError::NoActivePosition)?;
        if amount > position.amount {
            return Err(PoolError::InsufficientBalance);
        }

        let current = env.ledger().sequence();
        if current < position.unlock_ledger {
            return Err(PoolError::LockPeriodNotElapsed);
        }

        let credits_before = position.total_credits;
        checkpoint_position(&env, &user, &mut position);
        let credits_earned = position.total_credits - credits_before;
        let total_credits = position.total_credits;
        position.amount -= amount;

        // Checks-Effects-Interactions: persist state before token transfer (#70).
        if position.amount == 0 {
            let banked = Self::get_banked_credits_split(env.clone(), user.clone())?;
            set_banked_credits(
                &env,
                &user,
                BankedCreditTotals {
                    position_credits: banked.position_credits + total_credits,
                    stake_credits: banked.stake_credits,
                },
            );
            remove_position(&env, &user);
        } else {
            set_position(&env, &user, &position);
        }
        if was_staked && !is_user_staked(&env, &user) {
            decrement_staked_user_count(&env);
        }
        subtract_total_staked(&env, amount);
        subtract_total_locked(&env, amount);

        let stake_token = get_stake_token(&env)?;
        token::TokenClient::new(&env, &stake_token).transfer(
            &env.current_contract_address(),
            &user,
            &amount,
        );

        env.events().publish(
            (symbol_short!("pool"), symbol_short!("unlocked")),
            (user.clone(), amount, credits_earned, total_credits),
        );

        record_stake_event(&env, &user, symbol_short!("unlock"), amount);
        record_user_activity(&env, &user);
        increment_user_activity_count(&env, &user);

        Ok(())
    }

    /// Calculate current accrued credits specifically for the time-locked `Position` staking system.
    ///
    /// See also `get_position_credits` (an explicit alias for this function) and `get_credits`
    /// (which calculates combined credits across both `Position` and `UserStake` systems).
    pub fn calculate_credits(env: Env, user: Address) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        let Some(position) = get_position(&env, &user) else {
            return Ok(0);
        };

        let current_ledger = env.ledger().sequence();
        let elapsed = current_ledger.saturating_sub(position.checkpoint_ledger);
        let accrued = compute_credits(position.amount, 0, 1, position.credit_rate, elapsed)?;

        // Apply a 50% lock bonus when the position is still within its lock
        // period (#607). This aligns the display credit value with the economic
        // incentive for locking: a user who locks earns more credits per ledger
        // than one who has already unlocked their position.
        let is_locked = current_ledger < position.unlock_ledger;
        let total_raw = position.total_credits + accrued;
        let total = if is_locked {
            total_raw + total_raw / 2
        } else {
            total_raw
        };
        Ok(total)
    }

    /// Return current accrued credits for a user's time-locked `Position`.
    ///
    /// Alias for `calculate_credits` with explicit naming for the `Position`
    /// system. For flexible `UserStake` credits use `get_stake_credits`; for
    /// credits combined across both systems use `get_credits`.
    pub fn get_position_credits(env: Env, user: Address) -> Result<i128, PoolError> {
        Self::calculate_credits(env, user)
    }

    /// Return a detailed breakdown of how `user`'s reward multiplier is
    /// composed (#640).
    ///
    /// Useful for dashboards that want to show users exactly why their
    /// effective stake differs from their raw stake amount without having to
    /// replicate the pool's arithmetic client-side.
    pub fn get_multiplier_breakdown(
        env: Env,
        user: Address,
    ) -> Result<MultiplierBreakdown, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let allocation_pct = get_user_boost(&env, &user).unwrap_or(0);
        let global_multiplier = read_global_multiplier(&env);

        let (stake_amount, credit_rate, banked_credits) = match get_user_stake(&env, &user) {
            Some(stake) => (stake.amount, stake.credit_rate, stake.credits_banked),
            None => match get_position(&env, &user) {
                Some(pos) => (pos.amount, pos.credit_rate, pos.total_credits),
                None => (0i128, read_credit_rate(&env), 0i128),
            },
        };

        let effective_stake = compute_total_stake(stake_amount, allocation_pct, global_multiplier);

        Ok(MultiplierBreakdown {
            stake_amount,
            allocation_pct,
            global_multiplier,
            effective_stake,
            credit_rate,
            banked_credits,
        })
    }

    /// Export everything that determines `user`'s reward multiplier as one
    /// portable record (#697).
    ///
    /// Read-only and permissionless, like `get_multiplier_breakdown`: it
    /// exposes no state that is not already readable through the getters, and
    /// it never writes. A user with no stake or position exports their defaults
    /// (zero stake, current global multiplier) rather than an error, so tooling
    /// can export every address uniformly.
    pub fn export_multiplier(env: Env, user: Address) -> Result<MultiplierData, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let allocation_pct = get_user_boost(&env, &user).unwrap_or(0);
        let global_multiplier = read_global_multiplier(&env);

        let (stake_amount, credit_rate, banked_credits, stake_multiplier, has_active_stake) =
            match get_user_stake(&env, &user) {
                Some(stake) => (
                    stake.amount,
                    stake.credit_rate,
                    stake.credits_banked,
                    stake.multiplier,
                    true,
                ),
                None => match get_position(&env, &user) {
                    Some(pos) => (
                        pos.amount,
                        pos.credit_rate,
                        pos.total_credits,
                        global_multiplier,
                        true,
                    ),
                    None => (0i128, read_credit_rate(&env), 0i128, global_multiplier, false),
                },
            };

        Ok(MultiplierData {
            user,
            schema_version: read_schema_version(&env),
            exported_at_ledger: env.ledger().sequence(),
            global_multiplier,
            stake_multiplier,
            allocation_pct,
            tier_multiplier_pct: get_tier_multiplier(stake_amount),
            stake_amount,
            effective_stake: compute_total_stake(stake_amount, allocation_pct, global_multiplier),
            credit_rate,
            banked_credits,
            has_active_stake,
        })
    }

    /// Return the current view of a user's active time-locked `Position`,
    /// including credits accrued through the current ledger.
    ///
    /// This returns the position record, not a `UserStake`; use `get_stake`
    /// for the flexible staking system. For a scalar position credit balance
    /// use `get_position_credits`, or `get_credits` for both systems combined.
    pub fn get_user_position(env: Env, user: Address) -> Result<Option<Position>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        let Some(mut position) = get_position(&env, &user) else {
            return Ok(None);
        };
        let current = env.ledger().sequence();
        let elapsed = current.saturating_sub(position.checkpoint_ledger);
        let accrued = compute_credits(position.amount, 0, 1, position.credit_rate, elapsed)?;
        position.total_credits += accrued;
        position.checkpoint_ledger = current;
        position.credit_rate = read_credit_rate(&env);
        Ok(Some(position))
    }

    /// Lightweight check for whether `user` has an active locked position.
    ///
    /// Returns `true` if the user has a non-zero locked position, `false`
    /// otherwise. This is cheaper than `get_user_position` as it avoids
    /// computing uncommitted credit accrual.
    pub fn has_position(env: Env, user: Address) -> Result<bool, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(get_position(&env, &user).is_some())
    }

    /// Lightweight check for whether `user` has an active flexible stake (#560).
    ///
    /// Returns `true` if the user has an active flexible stake, `false`
    /// otherwise. This is cheaper than `get_stake` as it avoids computing
    /// uncommitted credit accrual and allocating the `UserStake` struct.
    pub fn has_stake(env: Env, user: Address) -> Result<bool, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(get_user_stake(&env, &user).is_some())
    }

    pub fn pause(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);
        env.storage().instance().set(&DataKey::Paused, &true);
        env.storage().instance().set(&DataKey::PausedStaking, &true);
        env.storage()
            .instance()
            .set(&DataKey::PausedWithdrawals, &true);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("paused")), ());

        record_admin_action(&env, symbol_short!("paused"), &admin);

        Ok(())
    }

    pub fn pause_staking(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);
        env.storage().instance().set(&DataKey::PausedStaking, &true);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("stg_pause")), ());
        Ok(())
    }

    pub fn pause_withdrawals(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);
        env.storage()
            .instance()
            .set(&DataKey::PausedWithdrawals, &true);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("wd_pause")), ());
        Ok(())
    }

    pub fn unpause(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);
        env.storage().instance().set(&DataKey::Paused, &false);
        env.storage()
            .instance()
            .set(&DataKey::PausedStaking, &false);
        env.storage()
            .instance()
            .set(&DataKey::PausedWithdrawals, &false);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("unpaused")), ());

        record_admin_action(&env, symbol_short!("unpaus"), &admin);

        Ok(())
    }

    pub fn unpause_staking(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);
        env.storage()
            .instance()
            .set(&DataKey::PausedStaking, &false);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("stg_unps")), ());
        Ok(())
    }

    pub fn unpause_withdrawals(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);
        env.storage()
            .instance()
            .set(&DataKey::PausedWithdrawals, &false);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("wd_unps")), ());
        Ok(())
    }

    pub fn is_paused(env: Env) -> Result<bool, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(pool_is_paused(&env))
    }

    /// Return whether staking operations are currently paused (#559).
    pub fn is_staking_paused(env: Env) -> Result<bool, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(pool_is_staking_paused(&env))
    }

    /// Return whether withdrawal operations are currently paused (#559).
    pub fn is_withdrawals_paused(env: Env) -> Result<bool, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(pool_is_withdrawals_paused(&env))
    }

    /// Withdraw staked/locked tokens during emergency when pool is paused.
    ///
    /// Allows users to withdraw their staked/locked assets during an emergency pause.
    /// Requires authorization from `user`. Checkpoints and preserves accrued credit
    /// totals in `BankedCredits`.
    ///
    /// # Usage & Operational Guidelines
    /// - **When to Use**: Called during emergency situations or protocol maintenance when
    ///   the contract has been explicitly paused via `pause()`.
    /// - **Credit Preservation**: Staked/locked assets are returned in full while accrued
    ///   credits are safely preserved in `BankedCredits` split between `position_credits`
    ///   and `stake_credits` (see `get_banked_credits_split`). Users do not forfeit earned credits.
    /// - **User Notification & Off-Chain Tracking**: Every emergency withdrawal emits an
    ///   on-chain `("pool", "emrg_exit")` event with payload `(admin, user, total_returned)`.
    ///   Indexers and frontends notify users of emergency exit transactions by monitoring this topic.
    /// - **Audit Requirements & Privilege Governance**: Because emergency mechanisms handle pool
    ///   assets during security pauses, all admin actions initiating pauses and emergency exits must
    ///   be logged to immutable audit trails and governed by multi-sig or timelock controls.
    pub fn emergency_withdraw(env: Env, user: Address) -> Result<i128, PoolError> {
        user.require_auth();
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        if !pool_is_paused(&env) {
            return Err(PoolError::NotPaused);
        }
        bump_instance(&env);

        let was_staked = is_user_staked(&env, &user);
        let mut position_opt = get_position(&env, &user);
        let mut stake_opt = get_user_stake(&env, &user);
        if position_opt.is_none() && stake_opt.is_none() {
            return Err(PoolError::NoActiveStake);
        }
        // Bank credits accrued since the last checkpoint so they survive the exit (#295).
        if let Some(p) = position_opt.as_mut() {
            checkpoint_position(&env, &user, p);
        }
        if let Some(s) = stake_opt.as_mut() {
            checkpoint(&env, &user, s);
        }
        let position_amount = position_opt.as_ref().map_or(0i128, |p| p.amount);
        let stake_amount = stake_opt.as_ref().map_or(0i128, |s| s.amount);
        let total_returned = position_amount + stake_amount;
        if total_returned == 0 {
            return Err(PoolError::NoActiveStake);
        }
        let position_credits = position_opt.as_ref().map_or(0i128, |p| p.total_credits);
        let stake_credits = stake_opt.as_ref().map_or(0i128, |s| s.credits_banked);

        // Checks-effects-interactions: clear all state *before* the external
        // token transfers below so a malicious token contract cannot
        // re-enter and double-withdraw. On transfer failure the whole
        // invocation reverts, rolling these writes back. See #279.
        if position_opt.is_some() {
            subtract_total_staked(&env, position_amount);
            subtract_total_locked(&env, position_amount);
            remove_position(&env, &user);
        }

        if stake_opt.is_some() {
            subtract_total_staked(&env, stake_amount);
            remove_user_stake(&env, &user);
            decrement_active_stake_count(&env);
        }

        if was_staked && !is_user_staked(&env, &user) {
            decrement_staked_user_count(&env);
        }

        add_total_withdrawals(&env, total_returned);

        // Bank the position and stake credits as separate totals so each staking
        // system's accrual history survives even when a user held both (#145).
        if position_credits > 0 || stake_credits > 0 {
            set_banked_credits(
                &env,
                &user,
                BankedCreditTotals {
                    position_credits,
                    stake_credits,
                },
            );
        }

        increment_emergency_withdrawal_count(&env);

        let stake_token = get_stake_token(&env)?;
        let token = token::TokenClient::new(&env, &stake_token);
        if position_amount > 0 {
            token.transfer(&env.current_contract_address(), &user, &position_amount);
        }
        if stake_amount > 0 {
            token.transfer(&env.current_contract_address(), &user, &stake_amount);
        }

        env.events().publish(
            (symbol_short!("pool"), symbol_short!("emrg_exit")),
            (admin, user, total_returned),
        );
        Ok(total_returned)
    }

    /// Total number of successful `emergency_withdraw` calls since pool
    /// initialization, for protocol risk monitoring (#257).
    pub fn emergency_withdrawal_count(env: Env) -> u32 {
        bump_instance(&env);
        get_emergency_withdrawal_count(&env)
    }

    pub fn get_banked_credits(env: Env, user: Address) -> i128 {
        bump_instance(&env);
        let totals = Self::get_banked_credits_split(env, user).unwrap_or(BankedCreditTotals {
            position_credits: 0,
            stake_credits: 0,
        });
        totals.position_credits + totals.stake_credits
    }

    /// Return the banked credits for `user`, split by staking system. The
    /// lock/unlock `position` and boost `stake` histories are kept separate so
    /// that a user who held both does not lose which credits came from where
    /// (#145). Returns zeros when `user` has no banked credits.
    pub fn get_banked_credits_split(
        env: Env,
        user: Address,
    ) -> Result<BankedCreditTotals, PoolError> {
        bump_instance(&env);
        let key = DataKey::BankedCredits(user.clone());
        let value: Option<BankedCreditTotals> = env.storage().persistent().get(&key);
        if value.is_some() {
            bump_user(&env, &key);
        }
        Ok(value.unwrap_or(BankedCreditTotals {
            position_credits: 0,
            stake_credits: 0,
        }))
    }

    // ── Whitelist system ──────────────────────────────────────────────────────

    /// Admin: enable whitelist mode. Admin must authorise.
    /// Emits `("pool", "wl_en")` event.
    pub fn enable_whitelist(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);
        env.storage()
            .instance()
            .set(&DataKey::WhitelistEnabled, &true);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("wl_en")), ());
        Ok(())
    }

    /// Admin: disable whitelist mode. Admin must authorise.
    /// Emits `("pool", "wl_dis")` event.
    pub fn disable_whitelist(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);
        env.storage()
            .instance()
            .set(&DataKey::WhitelistEnabled, &false);
        env.events()
            .publish((symbol_short!("pool"), symbol_short!("wl_dis")), ());
        Ok(())
    }

    /// Admin: add `user` to the whitelist. Admin must authorise.
    pub fn add_to_whitelist(env: Env, user: Address) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);

        let key = DataKey::Whitelisted(user.clone());
        env.storage().persistent().set(&key, &true);
        bump_user(&env, &key);

        let mut users = get_whitelisted_users_list(&env);
        if !users.contains(&user) {
            users.push_back(user.clone());
            set_whitelisted_users_list(&env, &users);
        }

        record_whitelist_event(&env, &user, true);

        Ok(())
    }

    /// Admin: remove `user` from the whitelist. Admin must authorise.
    pub fn remove_from_whitelist(env: Env, user: Address) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        bump_instance(&env);

        let key = DataKey::Whitelisted(user.clone());
        env.storage().persistent().remove(&key);

        let users = get_whitelisted_users_list(&env);
        let mut new_users: Vec<Address> = Vec::new(&env);
        for u in users.iter() {
            if u != user {
                new_users.push_back(u);
            }
        }
        set_whitelisted_users_list(&env, &new_users);

        record_whitelist_event(&env, &user, false);

        Ok(())
    }

    /// Public: check if `user` is whitelisted. Bumps TTL of the entry if whitelisted.
    pub fn is_whitelisted(env: Env, user: Address) -> bool {
        bump_instance(&env);
        is_user_whitelisted(&env, &user)
    }

    /// Return a paginated list of all whitelisted addresses.
    ///
    /// `offset`: zero-based index of the first address to return.
    /// `limit`: maximum number of addresses to return per call.
    ///
    /// Returns a `ListWhitelistedResponse` containing the requested page and
    /// the total number of whitelisted addresses. Call repeatedly with
    /// increasing `offset` until `offset >= total` to retrieve the full list.
    pub fn get_whitelisted_users(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<ListWhitelistedResponse, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let all = get_whitelisted_users_list(&env);
        let total = all.len();
        let mut page: Vec<Address> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            page.push_back(all.get(i).unwrap());
            i += 1;
            count += 1;
        }

        Ok(ListWhitelistedResponse { users: page, total })
    }

    /// Admin: batch add multiple `users` to the whitelist. Capped at
    /// `MAX_WHITELIST_BATCH_SIZE` addresses per call. Admin must authorise.
    pub fn batch_add_to_whitelist(env: Env, users: Vec<Address>) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        if users.len() > MAX_WHITELIST_BATCH_SIZE {
            return Err(PoolError::BatchTooLarge);
        }
        bump_instance(&env);

        let mut list = get_whitelisted_users_list(&env);
        for user in users.iter() {
            let key = DataKey::Whitelisted(user.clone());
            env.storage().persistent().set(&key, &true);
            bump_user(&env, &key);

            if !list.contains(&user) {
                list.push_back(user);
            }
        }
        set_whitelisted_users_list(&env, &list);
        Ok(())
    }

    /// Admin: batch remove multiple `users` from the whitelist. Capped at
    /// `MAX_WHITELIST_BATCH_SIZE` addresses per call. Admin must authorise.
    ///
    /// Mirrors `batch_add_to_whitelist` so admins who need to revoke many
    /// users do not have to issue one `remove_from_whitelist` call per user,
    /// which is gas-inefficient. See #167.
    pub fn batch_remove_from_whitelist(env: Env, users: Vec<Address>) -> Result<(), PoolError> {
        require_initialized(&env)?;
        get_admin(&env)?.require_auth();
        if users.len() > MAX_WHITELIST_BATCH_SIZE {
            return Err(PoolError::BatchTooLarge);
        }
        bump_instance(&env);

        let mut list = get_whitelisted_users_list(&env);
        for user in users.iter() {
            let key = DataKey::Whitelisted(user.clone());
            env.storage().persistent().remove(&key);

            let mut new_list: Vec<Address> = Vec::new(&env);
            for u in list.iter() {
                if u != user {
                    new_list.push_back(u);
                }
            }
            list = new_list;
        }
        set_whitelisted_users_list(&env, &list);
        Ok(())
    }

    // ── Boost / Stake system ─────────────────────────────────────────────────

    /// Stake `amount` tokens. If a prior stake exists, earned credits are checkpointed first.
    ///
    /// # No minimum lock period — deliberately
    /// Unlike `lock_assets`, this flexible stake system has **no** enforced lock
    /// period and `unstake` can be called immediately. This is an intentional
    /// design property of the boost/stake system (see `docs/staking_systems.md`),
    /// not an oversight: it is a separate continuous-staking model built for
    /// flexible deposits where a lock would defeat its purpose.
    ///
    /// The "flash-staking" concern raised in #169 (stake and immediately
    /// unstake) exposes no privilege, because:
    /// - A stake is **not** a loan of leverage: the pool never owes more than
    ///   the exact staked amount, and `unstake` returns only `stake.amount`.
    /// - Credits accrue linearly over *elapsed ledgers* (see `compute_stake_accrual`),
    ///   so an immediate round-trip banks ~0 credits; there is no fixed
    ///   up-front reward to harvest.
    /// - On stake, the position is checkpointed to the current ledger and
    ///   credit rate; on unstake it is checkpointed again, so any intermediate
    ///   ledger gap is the only thing ever rewarded.
    ///
    /// Pools that require a commitment lock should use the lock/unlock
    /// `Position` system (`lock_assets`/`unlock_assets`) instead.
    pub fn stake(env: Env, from: Address, amount: i128) -> Result<(), PoolError> {
        from.require_auth();
        require_initialized(&env)?;
        require_staking_not_paused(&env)?;
        if amount <= 0 {
            return Err(PoolError::InvalidAmount);
        }
        if amount > MAX_STAKE_AMOUNT {
            return Err(PoolError::ExceedsMaxStake);
        }

        if whitelist_enabled(&env) && !is_user_whitelisted(&env, &from) {
            return Err(PoolError::NotWhitelisted);
        }

        // Fetch the caller's stake record once, and validate the position this
        // call will write — not just the delta. Matches `lock_assets`: the
        // minimum and cap apply to the caller's *resulting* total stake, and
        // overflow returns `ExceedsMaxStake` instead of trapping. That single
        // read is reused for the write below, so the value that passed
        // validation is exactly the value that gets persisted: no second
        // storage read (and no re-derived total) sits between the checks and
        // the effects. See #448, #449, #457.
        let mut existing_stake = get_user_stake(&env, &from);
        let total_amount = existing_stake
            .as_ref()
            .map_or(0i128, |stake| stake.amount)
            .checked_add(amount)
            .ok_or(PoolError::ExceedsMaxStake)?;
        let min_stake = Self::get_min_stake_amount(env.clone())?;
        if total_amount < min_stake {
            return Err(PoolError::BelowMinimumStake);
        }
        if total_amount > MAX_STAKE_AMOUNT {
            return Err(PoolError::ExceedsMaxStake);
        }

        // Reject before any write if the pool-wide deposit total would overflow;
        // `add_total_deposits` would otherwise trap via `expect`. See #452.
        read_total_deposits(&env)
            .checked_add(amount)
            .ok_or(PoolError::ExceedsMaxStake)?;

        // Reject before any write if the pool-wide total staked would overflow;
        // `add_total_staked` would otherwise trap via `expect`. See #484, #485.
        read_total_staked(&env)
            .checked_add(amount)
            .ok_or(PoolError::ExceedsMaxStake)?;

        // Resolve the stake token before checkpointing or writing any state, so
        // a missing token config fails without touching the position. See #450, #451.
        let stake_token = get_stake_token(&env)?;
        let token_client = token::TokenClient::new(&env, &stake_token);
        // Validate that the stake token implements the SEP-41 interface before
        // any state mutation. A non-standard token address that doesn't answer
        // `symbol` is rejected here with a typed error rather than trapping
        // mid-invocation. This prevents non-standard tokens from being accepted
        // into the pool where they could cause transfer failures or stuck funds.
        // See #603.
        match token_client.try_symbol() {
            Ok(Ok(_)) => {}
            _ => return Err(PoolError::InvalidStakeToken),
        }
        // Validate funding before mutating the position.  Token transfers trap
        // when the caller is underfunded, but checking explicitly keeps the
        // contract API deterministic and avoids relying on token-specific trap
        // messages for a normal validation failure. A configured `stake_token`
        // that cannot answer `balance` at all — a misconfigured address, or a
        // contract without a token interface — is likewise reported as a typed
        // error instead of a host failure. See #453, #460, #459.
        //
        // Every local check above now runs before this first cross-contract
        // call: `balance` executes the stake token's own code, so it must not
        // run while a pool invariant could still reject the stake. See #456.
        let caller_balance = match token_client.try_balance(&from) {
            Ok(Ok(balance)) => balance,
            _ => return Err(PoolError::InvalidStakeToken),
        };
        if caller_balance < amount {
            return Err(PoolError::InsufficientBalance);
        }

        bump_instance(&env);

        let is_first_stake = existing_stake.is_none();
        let was_staked = is_user_staked(&env, &from);
        let current = env.ledger().sequence();
        let mut new_stake = if let Some(mut existing) = existing_stake.take() {
            checkpoint(&env, &from, &mut existing);
            existing.amount = total_amount;
            existing
        } else {
            UserStake {
                amount,
                start_ledger: current,
                credits_banked: 0,
                credit_rate: read_credit_rate(&env),
                multiplier: read_global_multiplier(&env),
            }
        };

        new_stake.credit_rate = read_credit_rate(&env);

        // Checks-effects-interactions: persist state *before* the external
        // token transfer below, consistent with `lock_assets`. See #69, #217.
        set_user_stake(&env, &from, &new_stake);
        if is_first_stake {
            increment_active_stake_count(&env);
        }
        if !was_staked && is_user_staked(&env, &from) {
            increment_staked_user_count(&env);
        }
        add_total_staked(&env, amount);
        add_total_deposits(&env, amount);

        // Pull tokens from caller into the contract, then verify the pool
        // actually received the full amount before the stake is left standing.
        // The position, `total_staked` and `total_deposits` all credit `amount`,
        // so a stake token that skims a fee (fee-on-transfer) or otherwise
        // under-delivers would leave the pool short of its own liabilities and
        // strand later withdrawers. Rejecting here reverts the whole
        // invocation, the transfer included. See #458.
        let pool_before = token_client.balance(&env.current_contract_address());
        token_client.transfer(&from, env.current_contract_address(), &amount);
        let pool_after = token_client.balance(&env.current_contract_address());
        if pool_after.checked_sub(pool_before).unwrap_or(0) < amount {
            return Err(PoolError::TransferAmountMismatch);
        }

        env.events().publish(
            (symbol_short!("pool"), symbol_short!("staked")),
            (from.clone(), amount),
        );

        record_stake_event(&env, &from, symbol_short!("stake"), amount);
        record_user_activity(&env, &from);
        increment_user_activity_count(&env, &from);
        add_user_tier_points(&env, &from, amount / 1000000); // Award tier points based on staked amount

        Ok(())
    }

    /// Withdraw the caller's entire flexible stake and bank the accrued credits.
    ///
    /// There is no minimum lock period (see `stake`); the caller may withdraw at
    /// any time. Because credits accrue only over elapsed ledgers (#169), an
    /// immediate stake→unstake round-trip earns no credits, so the lack of a
    /// lock does not create a flash-staking reward.
    pub fn unstake(env: Env, from: Address, amount: i128) -> Result<i128, PoolError> {
        from.require_auth();
        require_initialized(&env)?;
        require_withdrawals_not_paused(&env)?;
        bump_instance(&env);

        if amount <= 0 {
            return Err(PoolError::InvalidAmount);
        }

        let was_staked = is_user_staked(&env, &from);
        let mut stake = get_user_stake(&env, &from).ok_or(PoolError::NoActiveStake)?;
        if amount > stake.amount {
            return Err(PoolError::InsufficientBalance);
        }

        checkpoint(&env, &from, &mut stake);
        let total_credits = stake.credits_banked;
        stake.amount -= amount;

        // Checks-effects-interactions: clear state *before* the external
        // token transfer below so a reentrant token cannot re-enter and
        // double-withdraw. On transfer failure the whole invocation
        // reverts, rolling these writes back. See #279.
        if stake.amount == 0 {
            if total_credits > 0 {
                subtract_total_banked_credits(&env, total_credits);
            }
            remove_user_stake(&env, &from);
            decrement_active_stake_count(&env);
            if was_staked && !is_user_staked(&env, &from) {
                decrement_staked_user_count(&env);
            }
        } else {
            set_user_stake(&env, &from, &stake);
        }

        increment_unstake_count(&env);
        subtract_total_staked(&env, amount);
        add_total_withdrawals(&env, amount);

        // Return staked tokens to caller.
        let stake_token = get_stake_token(&env)?;
        token::TokenClient::new(&env, &stake_token).transfer(
            &env.current_contract_address(),
            &from,
            &amount,
        );

        env.events().publish(
            (symbol_short!("pool"), symbol_short!("unstaked")),
            (from.clone(), amount, total_credits),
        );

        record_stake_event(&env, &from, symbol_short!("unstake"), amount);
        record_user_activity(&env, &from);
        increment_user_activity_count(&env, &from);

        Ok(total_credits)
    }

    /// Withdraw accrued credits from the caller's flexible stake without unstaking.
    ///
    /// Claims and resets `credits_banked` to 0 while keeping the staked amount intact.
    /// Emits a `crd_wdr` event with `(user, credits)`.
    pub fn withdraw_credits(env: Env, user: Address) -> Result<i128, PoolError> {
        user.require_auth();
        require_initialized(&env)?;
        require_withdrawals_not_paused(&env)?;
        bump_instance(&env);

        let mut stake = get_user_stake(&env, &user).ok_or(PoolError::NoActiveStake)?;
        checkpoint(&env, &user, &mut stake);
        let credits = stake.credits_banked;
        if credits > 0 {
            subtract_total_banked_credits(&env, credits);
        }
        stake.credits_banked = 0;
        set_user_stake(&env, &user, &stake);

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("crd_wdr")),
            (user.clone(), credits),
        );

        Ok(credits)
    }

    /// Admin sets a user's boost allocation (`1-100%`). Requires an active
    /// flexible `UserStake` for `user` (#285): boosting an address with no
    /// stake is rejected with `NoActiveStake` instead of storing an inert
    /// allocation. A time-locked `Position` alone does not satisfy this —
    /// boost only accrues via the `UserStake` path.
    ///
    /// Validation errors (#817):
    /// * `ZeroAllocation` if `allocation_pct == 0`
    /// * `InvalidAllocation` if `allocation_pct > 100`
    pub fn set_boost(env: Env, user: Address, allocation_pct: u32) -> Result<(), PoolError> {
        require_initialized(&env)?;
        require_staking_not_paused(&env)?;
        get_admin(&env)?.require_auth();
        if allocation_pct == 0 {
            return Err(PoolError::ZeroAllocation);
        }
        if allocation_pct > 100 {
            return Err(PoolError::InvalidAllocation);
        }
        bump_instance(&env);

        let mut stake = get_user_stake(&env, &user).ok_or(PoolError::NoActiveStake)?;
        checkpoint(&env, &user, &mut stake);
        set_user_stake(&env, &user, &stake);

        let old_alloc: u32 = get_user_boost(&env, &user).unwrap_or(0);
        if allocation_pct == 0 {
            if old_alloc > 0 {
                decrement_boost_user_count(&env);
                add_total_boost_allocation(&env, -(old_alloc as i64));
                let key = DataKey::UserBoost(user.clone());
                env.storage().persistent().remove(&key);
            }
        } else if old_alloc == 0 {
            increment_boost_user_count(&env);
            add_total_boost_allocation(&env, allocation_pct as i64);
            let key = DataKey::UserBoost(user.clone());
            if !env.storage().persistent().has(&key) {
                increment_boost_count(&env);
            }
            env.storage().persistent().set(&key, &allocation_pct);
            bump_user(&env, &key);
        } else {
            let delta = allocation_pct as i64 - old_alloc as i64;
            if delta != 0 {
                add_total_boost_allocation(&env, delta);
            }
            let key = DataKey::UserBoost(user.clone());
            env.storage().persistent().set(&key, &allocation_pct);
            bump_user(&env, &key);
        }

        let multiplier = read_global_multiplier(&env);
        env.events().publish(
            (symbol_short!("boost"), symbol_short!("applied")),
            (user.clone(), old_alloc, allocation_pct, multiplier),
        );

        record_boost_event(&env, &user, old_alloc, allocation_pct);

        Ok(())
    }

    /// Return `user`'s boost configuration.
    ///
    /// The `Option` is the public return shape, but an initialized pool
    /// always yields `Some`: before `set_boost` has been called there is no
    /// stored config and the value is synthesized from defaults —
    /// `allocation_pct` of `0`, and `multiplier` taken from the user's stake
    /// snapshot when they have one, otherwise the current global multiplier.
    pub fn get_boost_config(env: Env, user: Address) -> Result<Option<BoostConfig>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        let multiplier = match get_user_stake(&env, &user) {
            Some(stake) => stake.multiplier,
            None => read_global_multiplier(&env),
        };
        Ok(Some(BoostConfig {
            multiplier,
            allocation_pct: get_user_boost(&env, &user).unwrap_or(0),
        }))
    }

    pub fn total_credits(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_total_credits(&env))
    }

    /// Re-base one staker onto the current global multiplier and credit rate (#688).
    ///
    /// A `UserStake` keeps a snapshot of the global multiplier and credit rate,
    /// refreshed only when that user next calls `stake`, `unstake` or has their
    /// boost set (see `checkpoint`). Until then `get_boost_config` keeps
    /// reporting the old multiplier, and accrual only accounts for the *latest*
    /// multiplier change: if the multiplier changed twice since the user's last
    /// checkpoint, the interval between the two changes is credited at the stale
    /// snapshot instead of the multiplier that was live then.
    ///
    /// This runs the same `checkpoint` the user's next interaction would, without
    /// the user having to act. Credits accrued so far are settled under the old
    /// snapshot and banked, then the stake adopts the current multiplier and
    /// credit rate for future accrual. The user's total credits at the moment of
    /// the call are unchanged. Run it for a user *before* a further multiplier
    /// change to stop the drift from compounding; it cannot recover credits
    /// already mis-attributed by earlier changes.
    ///
    /// - Admin only. Allowed while the pool is paused: it moves no funds.
    /// - Idempotent: a stake that is already current is left untouched and emits
    ///   nothing, so keepers can call it blindly.
    /// - `NoActiveStake` if `user` has no flexible `UserStake` (a time-locked
    ///   `Position` has no multiplier snapshot to migrate).
    ///
    /// Emits `(boost, mult_mig)` with `(user, old_multiplier, new_multiplier,
    /// credits_banked)`.
    pub fn migrate_multiplier(env: Env, user: Address) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);

        let mut stake = get_user_stake(&env, &user).ok_or(PoolError::NoActiveStake)?;
        let old_multiplier = stake.multiplier;
        let new_multiplier = read_global_multiplier(&env);
        if old_multiplier == new_multiplier && stake.credit_rate == read_credit_rate(&env) {
            return Ok(());
        }

        checkpoint(&env, &user, &mut stake);
        set_user_stake(&env, &user, &stake);

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("boost"), symbol_short!("mult_mig")),
            (user.clone(), old_multiplier, new_multiplier, stake.credits_banked),
        );
        record_admin_action(&env, symbol_short!("mult_mig"), &admin);
        Ok(())
    }

    /// Set the global credit multiplier. Rejects 0 and anything above
    /// `MAX_GLOBAL_MULTIPLIER` — see #89 for the overflow-safety derivation.
    /// Revert the global multiplier to its previous value (#664).
    ///
    /// Reads the last entry in `GlobalMultiplierHistory`, validates that the
    /// stored `new_multiplier` is what is currently live, and re-applies the
    /// stored `old_multiplier` via the same code path as `set_global_multiplier`.
    ///
    /// Returns `PoolError::NoMultiplierHistory` if there is no history entry to
    /// roll back to, or `PoolError::MultiplierRollbackConflict` if the current
    /// multiplier differs from the last recorded `new_multiplier` (which would
    /// indicate a concurrent change that must be resolved manually).
    pub fn rollback_multiplier(env: Env) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);

        let count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::GlobalMultiplierEventCount)
            .unwrap_or(0);
        if count == 0 {
            return Err(PoolError::NoMultiplierHistory);
        }
        let last_idx = count - 1;
        let event: GlobalMultiplierEvent = env
            .storage()
            .persistent()
            .get(&DataKey::GlobalMultiplierHistory(last_idx))
            .ok_or(PoolError::NoMultiplierHistory)?;

        let current = read_global_multiplier(&env);
        if current != event.new_multiplier {
            return Err(PoolError::MultiplierRollbackConflict);
        }

        // Apply the rollback through the standard setter to keep history
        // consistent and re-emit the multiplier change event.
        Self::set_global_multiplier(env, event.old_multiplier)
    }

    pub fn set_global_multiplier(env: Env, multiplier: u32) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        if !(1..=MAX_GLOBAL_MULTIPLIER).contains(&multiplier) {
            return Err(PoolError::InvalidGlobalMultiplier);
        }
        bump_instance(&env);

        // Capture the previous value before overwriting it so the event can
        // carry both terms — off-chain indexers need the old multiplier for
        // audit trails and rollback scenarios (#250).
        let old_multiplier = read_global_multiplier(&env);

        env.storage()
            .instance()
            .set(&DataKey::GlobalMultiplier, &multiplier);
        env.storage().instance().set(
            &DataKey::GlobalMultiplierChangeLedger,
            &env.ledger().sequence(),
        );
        record_global_multiplier_change(&env, old_multiplier, multiplier);
        env.events().publish(
            (symbol_short!("boost"), symbol_short!("mult_set")),
            (old_multiplier, multiplier),
        );

        record_admin_action(&env, symbol_short!("mult"), &admin);

        Ok(())
    }

    /// Set the default reward multiplier for new users (#685).
    ///
    /// Stores a default multiplier value that can be applied to users when they
    /// first stake. This provides flexibility for pool operators to configure
    /// default multipliers without hardcoding them. Admin-only.
    ///
    /// # Arguments
    /// * `multiplier` - The default multiplier value (must be between 1 and MAX_GLOBAL_MULTIPLIER)
    ///
    /// # Returns
    /// * `Ok(())` on success
    ///
    /// # Errors
    /// * `NotInitialized` - If the pool has not been initialized
    /// * `InvalidGlobalMultiplier` - If multiplier is out of bounds (< 1 or > MAX_GLOBAL_MULTIPLIER)
    pub fn set_default_multiplier(env: Env, multiplier: u32) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        
        if !(1..=MAX_GLOBAL_MULTIPLIER).contains(&multiplier) {
            return Err(PoolError::InvalidGlobalMultiplier);
        }
        bump_instance(&env);

        env.storage()
            .instance()
            .set(&DataKey::DefaultMultiplier, &multiplier);

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("def_mult")),
            multiplier,
        );

        record_admin_action(&env, symbol_short!("def_mult"), &admin);

        Ok(())
    }

    /// Get the default reward multiplier (#685).
    ///
    /// Returns the stored default multiplier value, or `None` if no default
    /// has been set.
    ///
    /// # Returns
    /// * `Option<u32>` - The default multiplier if set, None otherwise
    ///
    /// # Errors
    /// * `NotInitialized` - If the pool has not been initialized
    pub fn get_default_multiplier(env: Env) -> Result<Option<u32>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(env
            .storage()
            .instance()
            .get::<DataKey, u32>(&DataKey::DefaultMultiplier))
    }

    /// Set the credit accrual rate. Rejects non-positive values and anything
    /// above `MAX_CREDIT_RATE` — see #89 for the overflow-safety derivation.
    ///
    /// The new rate takes effect immediately for *new* checkpoints. Existing
    /// staked or locked users retain their previous rate snapshot until they
    /// interact (e.g. `stake`/`unstake` or `lock_assets`/`unlock_assets`),
    /// at which point `checkpoint` records the new rate. This is by design:
    /// iterating all on-chain user entries would be prohibitively expensive.
    /// Off-chain indexers should apply the rate from the `rate_set` event
    /// when computing credits for users who have not yet checkpointed.
    pub fn set_credit_rate(env: Env, new_rate: i128) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        if new_rate <= 0 || new_rate > MAX_CREDIT_RATE {
            return Err(PoolError::InvalidCreditRate);
        }
        bump_instance(&env);

        let old_rate = read_credit_rate(&env);
        env.storage()
            .instance()
            .set(&DataKey::CreditRate, &new_rate);
        increment_credit_rate_change_count(&env);
        record_credit_rate_change(&env, old_rate, new_rate);
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("rate_set")),
            (old_rate, new_rate, env.ledger().sequence()),
        );

        record_admin_action(&env, symbol_short!("cr_rate"), &admin);

        Ok(())
    }

    pub fn set_min_lock_period(env: Env, new_period: u32) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        if new_period > MAX_LOCK_PERIOD {
            return Err(PoolError::InvalidLockPeriod);
        }
        bump_instance(&env);

        let old_period = read_min_lock_period(&env);
        let current_ledger = env.ledger().sequence();

        if new_period > old_period {
            let locked_users = get_locked_users_list(&env);
            for user in locked_users.iter() {
                if let Some(position) = get_position(&env, &user) {
                    let required_unlock = position.lock_ledger.saturating_add(new_period);
                    if position.unlock_ledger < required_unlock && current_ledger < required_unlock
                    {
                        return Err(PoolError::NoActivePosition);
                    }
                }
            }
        }

        env.storage()
            .instance()
            .set(&DataKey::MinLockPeriod, &new_period);
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("lock_set")),
            (old_period, new_period),
        );

        record_admin_action(&env, symbol_short!("lk_per"), &admin);

        Ok(())
    }

    pub fn credit_rate(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_credit_rate(&env))
    }

    pub fn get_credit_rate(env: Env) -> Result<i128, PoolError> {
        Self::credit_rate(env)
    }

    pub fn min_lock_period(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_min_lock_period(&env))
    }

    pub fn get_min_lock_period(env: Env) -> Result<u32, PoolError> {
        Self::min_lock_period(env)
    }

    /// Return the minimum lock period in seconds (assuming ~5s/ledger).
    ///
    /// The raw ledger count in `min_lock_period` is an implementation detail
    /// that frontends and users cannot meaningfully display. This helper
    /// converts it to a human-readable duration so UIs can show days/hours
    /// directly. See #166.
    pub fn min_lock_period_seconds(env: Env) -> Result<u64, PoolError> {
        let ledgers = Self::min_lock_period(env)?;
        Ok((ledgers as u64) * 5)
    }

    pub fn get_min_lock_period_seconds(env: Env) -> Result<u64, PoolError> {
        Self::min_lock_period_seconds(env)
    }

    /// Return current accrued credits specifically for a user's `UserStake` (boost/continuous staking system).
    ///
    /// Includes live accrual for the active `UserStake` and its checkpointed
    /// credits. For the time-locked `Position` system use
    /// `get_position_credits`; for a detailed stake record use `get_stake`,
    /// and for credits across both systems use `get_credits`.
    pub fn get_stake_credits(env: Env, user: Address) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        let banked = Self::get_banked_credits_split(env.clone(), user.clone())?;

        let stake_credits = get_user_stake(&env, &user)
            .map(|stake| {
                compute_stake_accrual(&env, &user, &stake, env.ledger().sequence())
                    .map(|accrual| stake.credits_banked + accrual)
                    .unwrap_or(stake.credits_banked)
            })
            .unwrap_or(0);

        Ok(banked.stake_credits + stake_credits)
    }

    /// Return total combined accrued credits for `user` across all staking systems.
    ///
    /// Merges credits from time-locked `Position` staking, flexible `UserStake` boost staking,
    /// and prior `BankedCredits`. To query individual systems, see `get_position_credits`
    /// (`calculate_credits`) and `get_stake_credits`.
    pub fn get_credits(env: Env, user: Address) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        let banked = Self::get_banked_credits_split(env.clone(), user.clone())?;

        let position_credits = get_position(&env, &user)
            .map(|position| {
                let elapsed = env
                    .ledger()
                    .sequence()
                    .saturating_sub(position.checkpoint_ledger);
                compute_credits(position.amount, 0, 1, position.credit_rate, elapsed)
                    .map(|accrued| position.total_credits + accrued)
                    .unwrap_or(position.total_credits)
            })
            .unwrap_or(0);

        let stake_credits = get_user_stake(&env, &user)
            .map(|stake| {
                compute_stake_accrual(&env, &user, &stake, env.ledger().sequence())
                    .map(|accrual| stake.credits_banked + accrual)
                    .unwrap_or(stake.credits_banked)
            })
            .unwrap_or(0);

        Ok(banked.position_credits + banked.stake_credits + position_credits + stake_credits)
    }

    pub fn set_min_stake_amount(env: Env, amount: i128) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);

        if amount <= 0 || amount > MAX_STAKE_AMOUNT {
            return Err(PoolError::InvalidMinStakeAmount);
        }

        let old_amount = Self::get_min_stake_amount(env.clone())?;
        env.storage()
            .instance()
            .set(&DataKey::MinStakeAmount, &amount);
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("minst_set")),
            (old_amount, amount),
        );

        record_admin_action(&env, symbol_short!("min_stk"), &admin);

        Ok(())
    }
    /// Return the current min stake amount , or `None` if not staked.
    pub fn get_min_stake_amount(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        let min_stake = env
            .storage()
            .instance()
            .get::<DataKey, i128>(&DataKey::MinStakeAmount)
            .unwrap_or(1);

        Ok(min_stake)
    }

    /// Return the current stake record for `user`, or `None` if not staked (#234).
    ///
    /// `credits_banked` in the returned record is not a stale checkpoint: it is
    /// computed on the fly by adding accrual since `start_ledger` up to the
    /// current ledger, the same way `get_credits`/`get_stake_credits` do for
    /// this staking system. The returned `start_ledger`, `credit_rate`, and
    /// `multiplier` reflect this fresh checkpoint too, but — unlike `stake`,
    /// `unstake`, and `set_boost` — none of this is persisted; the on-chain
    /// record is left untouched by this read-only call.
    ///
    /// This total covers only the flexible/boost staking system (`UserStake`).
    /// A user who also holds a locked `Position`, or who has credits carried
    /// over from a prior `emergency_withdraw`, has additional balances not
    /// reflected here — use `get_user_position` / `get_position_credits` for
    /// the position system or `get_credits` for the fully merged total.
    pub fn get_stake(env: Env, user: Address) -> Result<Option<UserStake>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        let Some(mut stake) = get_user_stake(&env, &user) else {
            return Ok(None);
        };
        let current = env.ledger().sequence();
        let accrued = compute_stake_accrual(&env, &user, &stake, current)?;
        stake.credits_banked += accrued;
        stake.start_ledger = current;
        stake.credit_rate = read_credit_rate(&env);
        stake.multiplier = read_global_multiplier(&env);
        Ok(Some(stake))
    }

    /// Ledger at which `user`'s continuous-stake credits were last
    /// checkpointed, or `None` if the user has no active stake (#255).
    ///
    /// `checkpoint` resets `UserStake.start_ledger` to the current ledger on
    /// every `stake` / `unstake` / `set_boost`, so this is the origin the
    /// user's next accrual is measured from.
    pub fn last_checkpoint_ledger(env: Env, user: Address) -> Option<u32> {
        bump_instance(&env);
        get_user_stake(&env, &user).map(|stake| stake.start_ledger)
    }

    pub fn total_staked(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_total_staked(&env))
    }

    /// Return the cumulative number of credits distributed to all users since
    /// the pool was initialized.
    ///
    /// The counter grows as credits are committed (banked) for users — at each
    /// `checkpoint`/`checkpoint_position` that occurs on stake, lock, boost,
    /// unlock, and unstake operations — rather than on every read-only
    /// accrual view. It therefore always reflects the sum a protocol-wide
    /// `get_credits` aggregation converges to as users interact, and is the
    /// companion of `total_staked` for reward-rate and inflation analytics.
    pub fn total_distributed_credits(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(env
            .storage()
            .instance()
            .get(&DataKey::TotalDistributedCredits)
            .unwrap_or(0))
    }

    /// Alias for `total_distributed_credits` for consistency with other getter functions.
    pub fn get_total_distributed_credits(env: Env) -> Result<i128, PoolError> {
        Self::total_distributed_credits(env)
    }

    /// Return the total credits earned across users and staking systems.
    ///
    /// Accrual is included when a user's stake or position is checkpointed;
    /// uncheckpointed accrual remains available through the per-user queries.
    pub fn get_total_earned(env: Env) -> Result<i128, PoolError> {
        Self::total_distributed_credits(env)
    }

    /// Aggregate pool overview in a single invocation (Issue #395).
    ///
    /// A pool dashboard previously needed up to six separate reads
    /// (`total_staked`, `credit_rate`, the global multiplier, the min lock
    /// period, the min stake amount and the paused flag), each paying its own
    /// invocation cost and TTL bump. This returns the same values together,
    /// read straight from instance storage.
    ///
    /// Note on the issue's field list: it mentions "total credits" and
    /// "number of stakers". Credits are covered by the two maintained
    /// counters below. Staker count is not, because the pool keeps no
    /// staker-count entry — it is derived by paging `get_positions`, so
    /// inventing a field here would report a number nothing maintains.
    ///
    /// Returns `NotInitialized` if the pool has not been initialized.
    pub fn get_pool_info(env: Env) -> Result<PoolInfo, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(PoolInfo {
            total_staked: env
                .storage()
                .instance()
                .get(&DataKey::TotalStaked)
                .unwrap_or(0),
            total_banked_credits: read_total_banked_credits(&env),
            total_distributed_credits: env
                .storage()
                .instance()
                .get(&DataKey::TotalDistributedCredits)
                .unwrap_or(0),
            credit_rate: read_credit_rate(&env),
            global_multiplier: read_global_multiplier(&env),
            min_lock_period: read_min_lock_period(&env),
            min_stake_amount: env
                .storage()
                .instance()
                .get(&DataKey::MinStakeAmount)
                .unwrap_or(1),
            is_paused: pool_is_paused(&env),
        })
    }

    /// Return a consolidated overview of `user`'s account state across all pool features (#561).
    ///
    /// Aggregates flexible stake balance, time-locked position amount, cumulative accrued credits,
    /// boost allocation percentage, whitelist authorization, and unlock ledger in a single call.
    pub fn get_user_summary(env: Env, user: Address) -> Result<UserSummary, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let staked_amount = get_user_stake(&env, &user).map(|s| s.amount).unwrap_or(0);

        let (locked_amount, unlock_ledger) = get_position(&env, &user)
            .map(|p| (p.amount, p.unlock_ledger))
            .unwrap_or((0, 0));

        let total_credits = Self::get_credits(env.clone(), user.clone())?;
        let boost_allocation = get_user_boost(&env, &user).unwrap_or(0);
        let is_whitelisted = is_user_whitelisted(&env, &user);

        // Amount `withdraw_credits` would currently pay out: the banked
        // balance plus accrual since the last checkpoint on an active
        // flexible stake. No active stake means nothing is withdrawable yet,
        // even if the user holds historical banked credits (#778).
        let pending_withdrawable_credits = get_user_stake(&env, &user)
            .map(|stake| {
                compute_stake_accrual(&env, &user, &stake, env.ledger().sequence())
                    .map(|accrual| stake.credits_banked + accrual)
                    .unwrap_or(stake.credits_banked)
            })
            .unwrap_or(0);

        Ok(UserSummary {
            staked_amount,
            locked_amount,
            total_credits,
            boost_allocation,
            is_whitelisted,
            unlock_ledger,
            pending_withdrawable_credits,
        })
    }

    /// Return the total credits currently banked across all users.
    pub fn total_banked_credits(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_total_banked_credits(&env))
    }

    /// Return the cumulative credits earned by `user` across their lifetime,
    /// including amounts already withdrawn.
    pub fn total_credits_earned(env: Env, user: Address) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_total_credits_earned(&env, &user))
    }

    /// Return the running total of all tokens deposited into the pool.
    ///
    /// Incremented by `stake` and `lock_assets` with the amount transferred in.
    /// Tracks cumulative inflow for protocol flow analytics; compare with
    /// `total_withdrawals` to derive net flow and with `total_staked` to
    /// reconcile current TVL against historical turnover.
    pub fn total_deposits(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_total_deposits(&env))
    }

    /// Return the running total of all tokens withdrawn from the pool.
    ///
    /// Incremented by `unstake`, `unlock_assets`, and `emergency_withdraw`
    /// with the amount transferred out. Tracks cumulative outflow for
    /// protocol flow analytics; compare with `total_deposits` to derive
    /// net flow.
    pub fn total_withdrawals(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_total_withdrawals(&env))
    }

    /// Return the count of currently staked unique users in the pool.
    pub fn staked_user_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(env
            .storage()
            .instance()
            .get(&DataKey::StakedUserCount)
            .unwrap_or(0))
    }

    pub fn get_staked_user_count(env: Env) -> Result<u32, PoolError> {
        Self::staked_user_count(env)
    }

    /// Return the total number of lock operations performed on the pool.
    pub fn lock_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_lock_count(&env))
    }

    pub fn get_lock_count(env: Env) -> Result<u32, PoolError> {
        Self::lock_count(env)
    }

    /// Return the total number of unstake operations performed on the pool.
    pub fn unstake_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_unstake_count(&env))
    }

    pub fn get_unstake_count(env: Env) -> Result<u32, PoolError> {
        Self::unstake_count(env)
    }

    /// Return the total number of boost configurations configured across users (#230).
    pub fn boost_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_boost_count(&env))
    }

    pub fn get_boost_count(env: Env) -> Result<u32, PoolError> {
        Self::boost_count(env)
    }

    /// Return the total tokens locked across all position locking positions (#232).
    pub fn total_locked(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(env
            .storage()
            .instance()
            .get(&DataKey::TotalLocked)
            .unwrap_or(0))
    }

    pub fn get_total_locked(env: Env) -> Result<i128, PoolError> {
        Self::total_locked(env)
    }

    /// Return the count of currently active stakes in the pool.
    pub fn active_stake_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_active_stake_count(&env))
    }

    pub fn get_active_stake_count(env: Env) -> Result<u32, PoolError> {
        Self::active_stake_count(env)
    }

    /// Return the total number of credit rate changes performed on the pool.
    pub fn credit_rate_change_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(read_credit_rate_change_count(&env))
    }

    pub fn get_credit_rate_change_count(env: Env) -> Result<u32, PoolError> {
        Self::credit_rate_change_count(env)
    }

    /// Return the number of addresses currently on the whitelist (#248).
    ///
    /// Admins use this for capacity planning without paging the full list via
    /// `get_whitelisted_users`. The value is derived from the canonical
    /// `WhitelistedUsers` list that every add / remove / batch path already
    /// maintains (and dedupes), rather than a parallel counter that could
    /// silently drift out of step with that list.
    pub fn whitelist_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(get_whitelisted_users_list(&env).len())
    }

    pub fn get_whitelist_count(env: Env) -> Result<u32, PoolError> {
        Self::whitelist_count(env)
    }

    /// Return a zero-based page of distinct users with an active stake or locked position.
    pub fn get_stakers(env: Env, start: u32, limit: u32) -> Result<Vec<Address>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let mut all = get_staked_users_list(&env);
        for user in get_locked_users_list(&env).iter() {
            if !all.contains(&user) {
                all.push_back(user);
            }
        }

        let mut page = Vec::new(&env);
        let mut index = start;
        let mut count = 0u32;
        while index < all.len() && count < limit {
            page.push_back(all.get(index).unwrap());
            index = match index.checked_add(1) {
                Some(next) => next,
                None => break,
            };
            count = match count.checked_add(1) {
                Some(next) => next,
                None => break,
            };
        }

        Ok(page)
    }

    /// Return a paginated list of all users with active stakes.
    ///
    /// `offset`: zero-based index of the first user to return.
    /// `limit`: maximum number of users to return per call.
    ///
    /// Returns addresses and total count. Call repeatedly with increasing `offset`
    /// until `offset >= total` to retrieve the full list.
    pub fn get_staked_users(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<ListWhitelistedResponse, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let all = get_staked_users_list(&env);
        let total = all.len();
        let mut page: Vec<Address> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            page.push_back(all.get(i).unwrap());
            i += 1;
            count += 1;
        }

        Ok(ListWhitelistedResponse { users: page, total })
    }

    /// Return a paginated list of all users with active locked positions.
    ///
    /// `offset`: zero-based index of the first user to return.
    /// `limit`: maximum number of users to return per call.
    ///
    /// Returns addresses and total count. Call repeatedly with increasing `offset`
    /// until `offset >= total` to retrieve the full list.
    pub fn get_locked_users(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<ListWhitelistedResponse, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let all = get_locked_users_list(&env);
        let total = all.len();
        let mut page: Vec<Address> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            page.push_back(all.get(i).unwrap());
            i += 1;
            count += 1;
        }

        Ok(ListWhitelistedResponse { users: page, total })
    }

    /// Return a paginated list of all time-locked positions.
    ///
    /// `start`: zero-based index of the first position to return.
    /// `limit`: maximum number of positions to return per call.
    ///
    /// Returns a vector of `(Address, Position)` tuples in **first-lock
    /// insertion order** (the order users were added to `DataKey::LockedUsers`).
    /// Topping up an existing position preserves its original index, and
    /// full unlock/exit removes the user while keeping the relative order of
    /// all remaining locked entries stable (#816).
    ///
    /// Call repeatedly with increasing `start` until the returned vector is
    /// empty or has fewer than `limit` elements to retrieve all positions.
    ///
    /// This is useful for TVL calculations, analytics, and protocol health
    /// monitoring where off-chain systems need to iterate all stakers.
    pub fn get_all_positions(
        env: Env,
        start: u32,
        limit: u32,
    ) -> Result<Vec<(Address, Position)>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let locked_users = get_locked_users_list(&env);
        let total = locked_users.len();
        let mut positions: Vec<(Address, Position)> = Vec::new(&env);
        let mut i = start;
        let mut count = 0u32;
        while i < total && count < limit {
            let user = locked_users.get(i).unwrap();
            if let Some(position) = get_position(&env, &user) {
                positions.push_back((user, position));
            }
            i += 1;
            count += 1;
        }

        Ok(positions)
    }

    // ── History / audit trail query functions ────────────────────────────────

    /// Return a paginated list of whitelist history events.
    ///
    /// `offset`: zero-based index, in insertion order, of the first event to
    /// return; events older than the cursor are skipped.
    /// `limit`: maximum number of events to return in this call; fewer are
    /// returned once the end of the history is reached.
    ///
    /// Returns a `WhitelistHistoryPage` containing the requested page and the
    /// total number of recorded events. Call repeatedly with increasing
    /// `offset` until `offset >= total` to retrieve the full history.
    pub fn get_whitelist_history(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<WhitelistHistoryPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total: u32 = env
            .storage()
            .instance()
            .get(&DataKey::WhitelistEventCount)
            .unwrap_or(0);
        let mut events: Vec<WhitelistEvent> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<_, WhitelistEvent>(&DataKey::WhitelistHistory(i))
            {
                events.push_back(event);
            }
            i += 1;
            count += 1;
        }

        Ok(WhitelistHistoryPage { events, total })
    }

    /// Return a paginated list of boost allocation history events.
    ///
    /// `offset`: zero-based index of the first event to return.
    /// `limit`: maximum number of events to return per call.
    pub fn get_boost_history(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<BoostHistoryPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total: u32 = env
            .storage()
            .instance()
            .get(&DataKey::BoostEventCount)
            .unwrap_or(0);
        let mut events: Vec<BoostEvent> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<_, BoostEvent>(&DataKey::BoostHistory(i))
            {
                events.push_back(event);
            }
            i += 1;
            count += 1;
        }

        Ok(BoostHistoryPage { events, total })
    }

    /// Return a paginated list of stake/unstake/lock/unlock history events.
    ///
    /// `offset`: zero-based index of the first event to return.
    /// `limit`: maximum number of events to return per call.
    pub fn get_stake_history(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<StakeHistoryPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total: u32 = env
            .storage()
            .instance()
            .get(&DataKey::StakeEventCount)
            .unwrap_or(0);
        let mut events: Vec<StakeEvent> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<_, StakeEvent>(&DataKey::StakeHistory(i))
            {
                events.push_back(event);
            }
            i += 1;
            count += 1;
        }

        Ok(StakeHistoryPage { events, total })
    }

    /// Return a paginated list of admin action history events.
    ///
    /// `offset`: zero-based index of the first event to return.
    /// `limit`: maximum number of events to return per call.
    pub fn get_admin_action_history(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<AdminActionHistoryPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total: u32 = env
            .storage()
            .instance()
            .get(&DataKey::AdminActionCount)
            .unwrap_or(0);
        let mut events: Vec<AdminActionEvent> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<_, AdminActionEvent>(&DataKey::AdminActionHistory(i))
            {
                events.push_back(event);
            }
            i += 1;
            count += 1;
        }

        Ok(AdminActionHistoryPage { events, total })
    }

    /// #310 — Return a paginated audit trail of credit rate changes.
    ///
    /// Each entry records the previous rate, the new rate, and the ledger at
    /// which the change was applied. Events are stored in chronological order;
    /// pass `offset = 0` and advance by `limit` to walk the full history.
    ///
    /// `offset`: zero-based index of the first event to return.
    /// `limit`: maximum number of events to return per call.
    pub fn get_credit_rate_history(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<CreditRateHistoryPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total: u32 = env
            .storage()
            .instance()
            .get(&DataKey::CreditRateEventCount)
            .unwrap_or(0);
        let mut events: Vec<CreditRateEvent> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<_, CreditRateEvent>(&DataKey::CreditRateHistory(i))
            {
                events.push_back(event);
            }
            i += 1;
            count += 1;
        }

        Ok(CreditRateHistoryPage { events, total })
    }

    /// #311 — Return a paginated audit trail of global multiplier changes.
    ///
    /// Each entry records the previous multiplier, the new multiplier, and the
    /// ledger at which the change was applied. Events are stored in
    /// chronological order; pass `offset = 0` and advance by `limit` to walk
    /// the full history.
    ///
    /// `offset`: zero-based index of the first event to return.
    /// `limit`: maximum number of events to return per call.
    /// Return the enforced multiplier range as (min, max) (#646).
    ///
    /// `set_global_multiplier` already validates against `MAX_GLOBAL_MULTIPLIER`
    /// (= 1 000) with a minimum of 1.  Exposing the limits here lets dashboards
    /// and SDK clients display the bounds to users without hard-coding them.
    pub fn get_multiplier_limits(env: Env) -> Result<(u32, u32), PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok((1u32, MAX_GLOBAL_MULTIPLIER))
    }

    pub fn get_global_multiplier_history(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<GlobalMultiplierHistoryPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total: u32 = env
            .storage()
            .instance()
            .get(&DataKey::GlobalMultiplierEventCount)
            .unwrap_or(0);
        let mut events: Vec<GlobalMultiplierEvent> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<_, GlobalMultiplierEvent>(&DataKey::GlobalMultiplierHistory(i))
            {
                events.push_back(event);
            }
            i += 1;
            count += 1;
        }

        Ok(GlobalMultiplierHistoryPage { events, total })
    }

    // ── Feature 1: User Activity Tracking (Issue #554) ──────────────────────

    /// Get the activity summary for a user including last interaction and activity count.
    ///
    /// Returns a `UserActivity` struct with the last ledger the user interacted with
    /// the pool, total activity count, and the ledger range of their involvement.
    pub fn get_user_activity(env: Env, user: Address) -> Result<Option<UserActivity>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        if let Some(last_activity) = get_user_last_activity(&env, &user) {
            let activity_count = read_user_activity_count(&env, &user);
            let current_ledger = env.ledger().sequence();
            let activity_span = current_ledger.saturating_sub(last_activity);

            Ok(Some(UserActivity {
                last_activity_ledger: last_activity,
                activity_count,
                activity_span,
            }))
        } else {
            Ok(None)
        }
    }

    // ── Feature 2: Performance Tier System (Issue #555) ────────────────────

    /// Get the user's current performance tier and tier points.
    ///
    /// Returns a `TierInfo` struct containing the user's tier level (0-3),
    /// accumulated tier points, and the reward multiplier for that tier.
    /// Tier levels: 0=bronze, 1=silver, 2=gold, 3=platinum.
    pub fn get_user_tier_info(env: Env, user: Address) -> Result<TierInfo, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let tier_points = get_user_tier_points(&env, &user);
        let position_ledgers = get_position(&env, &user)
            .map(|p| env.ledger().sequence().saturating_sub(p.lock_ledger))
            .unwrap_or(0);

        let tier_level = calculate_user_tier(tier_points, position_ledgers);
        let reward_multiplier = match tier_level {
            3 => 2000, // platinum: 2.0x
            2 => 1500, // gold: 1.5x
            1 => 1250, // silver: 1.25x
            _ => 1000, // bronze: 1.0x
        };

        Ok(TierInfo {
            tier_level,
            tier_points,
            reward_multiplier,
        })
    }

    /// Return the stake-size reward multiplier in percent for `stake_amount` (#616).
    ///
    /// `100` (1.0x) at or below 100_000, `150` (1.5x) above 100_000 up to
    /// 1_000_000, and `200` (2.0x) above 1_000_000. This multiplier is applied
    /// to all credit accrual. It is distinct from the basis-point
    /// `TierInfo.reward_multiplier` reported by `get_user_tier_info`, which is
    /// driven by earned tier points rather than stake size.
    pub fn get_tier_multiplier(env: Env, stake_amount: i128) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        if stake_amount < 0 {
            return Err(PoolError::InvalidAmount);
        }
        Ok(get_tier_multiplier(stake_amount))
    }

    /// Award tier points to a user (admin-only).
    ///
    /// Admin can award tier points to users for special achievements or milestones.
    /// Points accumulate and determine the user's performance tier level.
    pub fn award_tier_points(env: Env, user: Address, points: i128) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);

        if points <= 0 {
            return Err(PoolError::InvalidAmount);
        }

        add_user_tier_points(&env, &user, points);

        let total_points = get_user_tier_points(&env, &user);
        let position_ledgers = get_position(&env, &user)
            .map(|p| env.ledger().sequence().saturating_sub(p.lock_ledger))
            .unwrap_or(0);
        let new_tier = calculate_user_tier(total_points, position_ledgers);
        set_user_tier(&env, &user, new_tier);

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("tier_pts")),
            (user, points, new_tier),
        );

        Ok(())
    }

    // ── Feature 3: Bulk Reward Distribution (Issue #556) ───────────────────

    /// Distribute rewards to multiple users at once (admin-only).
    ///
    /// Allows admin to reward multiple users in a single call (up to 50 users per call).
    /// Each user receives the specified amount of credits. Capped at 50 users per call
    /// for gas efficiency.
    pub fn distribute_bulk_rewards(
        env: Env,
        users: Vec<Address>,
        reward_per_user: i128,
    ) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();

        if users.len() > MAX_WHITELIST_BATCH_SIZE {
            return Err(PoolError::BatchTooLarge);
        }
        if reward_per_user <= 0 {
            return Err(PoolError::InvalidAmount);
        }

        bump_instance(&env);

        let total_distributed = reward_per_user
            .checked_mul(users.len() as i128)
            .ok_or(PoolError::ExceedsMaxStake)?;

        for user in users.iter() {
            add_total_credits(&env, reward_per_user);
            add_total_banked_credits(&env, reward_per_user);
            let key = DataKey::BankedCredits(user.clone());
            let mut totals: BankedCreditTotals =
                env.storage()
                    .persistent()
                    .get(&key)
                    .unwrap_or(BankedCreditTotals {
                        position_credits: 0,
                        stake_credits: 0,
                    });
            totals.stake_credits += reward_per_user;
            set_banked_credits(&env, &user, totals);
        }

        add_total_distributed_rewards(&env, total_distributed);
        record_distribution_event(&env, users.len(), total_distributed, &admin);

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("bulk_rwd")),
            (users.len(), total_distributed),
        );

        Ok(())
    }

    /// Get the total rewards distributed through bulk operations.
    pub fn get_total_distributed_rewards(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        Ok(env
            .storage()
            .instance()
            .get(&DataKey::TotalDistributedRewards)
            .unwrap_or(0))
    }

    /// Return a snapshot of the user's current reward multiplier state (#709).
    ///
    /// Captures the user's global multiplier, stake multiplier, allocation percentage,
    /// tier multiplier, stake amount, effective stake, credit rate, and banked credits
    /// all in one call for analytics and state preservation.
    ///
    /// Returns the same `MultiplierData` struct as `export_multiplier`, which includes
    /// the complete snapshot of multiplier-related state at the query ledger.
    ///
    /// Returns `NotInitialized` if the pool has not been initialized.
    pub fn get_multiplier_snapshot(env: Env, user: Address) -> Result<MultiplierData, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        // Reuse the existing export_multiplier logic which already captures
        // the full multiplier snapshot
        Self::export_multiplier(env, user)
    }

    /// Compare reward multipliers for two users (#712).
    ///
    /// Returns a comparison structure containing both users' multiplier snapshots,
    /// allowing easy comparison of their current multiplier states, allocation percentages,
    /// and effective stakes in a single query.
    ///
    /// Useful for dashboards, analytics, and migration tooling that need to compare
    /// multiplier allocations across multiple users.
    ///
    /// Returns `NotInitialized` if the pool has not been initialized.
    pub fn compare_multipliers(
        env: Env,
        user_a: Address,
        user_b: Address,
    ) -> Result<(MultiplierData, MultiplierData), PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let snapshot_a = Self::export_multiplier(env.clone(), user_a)?;
        let snapshot_b = Self::export_multiplier(env, user_b)?;

        Ok((snapshot_a, snapshot_b))
    }

    // ── Feature 4: Extended Pool Analytics (Issue #557) ────────────────────

    /// Get extended pool analytics including average lock duration and peak TVL.
    ///
    /// Returns a `PoolAnalytics` struct with metrics useful for protocol health monitoring:
    /// average lock duration, peak total staked, unique user count, and TVL ratio.
    pub fn get_pool_analytics(env: Env) -> Result<PoolAnalytics, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let locked_users = get_locked_users_list(&env);
        let total_lock_duration: u32 = locked_users
            .iter()
            .filter_map(|user| {
                get_position(&env, &user)
                    .map(|p| env.ledger().sequence().saturating_sub(p.lock_ledger))
            })
            .fold(0u32, |acc, duration| acc.saturating_add(duration));

        let average_lock_duration = if !locked_users.is_empty() {
            total_lock_duration / locked_users.len()
        } else {
            0
        };

        let peak_total_staked: i128 = env
            .storage()
            .instance()
            .get(&DataKey::PeakTotalStaked)
            .unwrap_or(0);

        let unique_users = read_unique_user_count(&env);
        let total_deposits = read_total_deposits(&env);
        let total_staked = read_total_staked(&env);

        let tvl_ratio = if total_staked > 0 {
            ((total_deposits as u64) * 1000) / (total_staked as u64)
        } else {
            0
        };

        Ok(PoolAnalytics {
            average_lock_duration,
            peak_total_staked,
            unique_user_count: unique_users,
            tvl_ratio,
        })
    }

    // ── Feature improvements: #566, #567, #568, #569 ───────────────────────

    /// Return a paginated audit trail of bulk reward distributions (Issue #566).
    ///
    /// Each entry records the number of users rewarded, the total amount
    /// distributed, the admin who ran the distribution, and the ledger at which
    /// it happened. Events are stored in chronological order; pass `offset = 0`
    /// and advance by `limit` to walk the full history.
    ///
    /// `offset`: zero-based index of the first event to return.
    /// `limit`: maximum number of events to return per call.
    pub fn get_distribution_history(
        env: Env,
        offset: u32,
        limit: u32,
    ) -> Result<DistributionHistoryPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total: u32 = env
            .storage()
            .instance()
            .get(&DataKey::DistributionEventCount)
            .unwrap_or(0);
        let mut events: Vec<DistributionEvent> = Vec::new(&env);
        let mut i = offset;
        let mut count = 0u32;
        while i < total && count < limit {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<_, DistributionEvent>(&DataKey::DistributionHistory(i))
            {
                events.push_back(event);
            }
            i += 1;
            count += 1;
        }

        Ok(DistributionHistoryPage { events, total })
    }

    /// Return the admin proposed by `propose_admin` that has not yet accepted, or `None` (Issue #567).
    pub fn get_pending_admin(env: Env) -> Result<Option<Address>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(env
            .storage()
            .instance()
            .get::<_, Address>(&DataKey::PendingAdmin))
    }

    /// Return whether whitelist mode is currently enabled (Issue #568).
    pub fn is_whitelist_enabled(env: Env) -> Result<bool, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(whitelist_enabled(&env))
    }

    /// Return the peak total staked amount ever recorded, in stroops (Issue #569).
    pub fn get_peak_total_staked(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(env
            .storage()
            .instance()
            .get(&DataKey::PeakTotalStaked)
            .unwrap_or(0))
    }

    // ── Feature improvements: #570, #571, #572, #573 ───────────────────────

    /// Return the sum of all users' boost allocations, in percent points (Issue #570).
    pub fn get_total_boost_allocation(env: Env) -> Result<u64, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(read_total_boost_allocations(&env))
    }

    /// Return the number of users with a non-zero boost allocation (Issue #571).
    pub fn get_boost_user_count(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(read_boost_user_count(&env))
    }

    /// Return the mean boost allocation per boosted user, rounded down (Issue #572).
    pub fn get_average_boost_allocation(env: Env) -> Result<u64, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let boost_users = read_boost_user_count(&env);
        if boost_users == 0 {
            return Ok(0);
        }
        Ok(read_total_boost_allocations(&env) / boost_users as u64)
    }

    /// Return the ledger of the last `set_global_multiplier` call, or 0 if unset (Issue #573).
    pub fn get_multiplier_change_ledger(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        Ok(read_global_multiplier_change_ledger(&env))
    }

    /// Validate that `multiplier` is an acceptable global multiplier value (#661).
    ///
    /// Returns `Ok(true)` when the value is in [1, MAX_GLOBAL_MULTIPLIER].
    /// Returns `Err(PoolError::InvalidGlobalMultiplier)` otherwise.
    /// Useful for client-side pre-validation before calling `set_global_multiplier`.
    pub fn validate_multiplier(env: Env, multiplier: u32) -> Result<bool, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        if !(1..=MAX_GLOBAL_MULTIPLIER).contains(&multiplier) {
            return Err(PoolError::InvalidGlobalMultiplier);
        }
        Ok(true)
    }

    /// Simulate the credits a user would earn over `ledgers` with `new_multiplier` (#655).
    ///
    /// Returns the projected credit amount using the current user position and
    /// credit rate but with `new_multiplier` substituted for the live global
    /// multiplier, so an admin can preview the impact of a multiplier change
    /// before applying it.
    pub fn simulate_multiplier(
        env: Env,
        user: Address,
        new_multiplier: u32,
        ledgers: u32,
    ) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        if !(1..=MAX_GLOBAL_MULTIPLIER).contains(&new_multiplier) {
            return Err(PoolError::InvalidGlobalMultiplier);
        }

        let allocation_pct = get_user_boost(&env, &user).unwrap_or(0);

        let (stake_amount, credit_rate) = match get_user_stake(&env, &user) {
            Some(stake) => (stake.amount, stake.credit_rate),
            None => match get_position(&env, &user) {
                Some(pos) => (pos.amount, pos.credit_rate),
                None => return Ok(0),
            },
        };

        compute_credits(
            stake_amount,
            allocation_pct,
            new_multiplier,
            credit_rate,
            ledgers,
        )
    }

    /// Suggest how `user` could raise their reward multiplier.
    ///
    /// Read-only and permissionless, like `get_multiplier_breakdown`. Reports
    /// three levers and the per-ledger accrual each would unlock:
    ///
    /// - **Boost allocation**: at a live global multiplier above 1x, a 100%
    ///   allocation maximises the effective stake. Only flexible stakes are
    ///   boost-eligible.
    /// - **Stale snapshot**: a stake whose multiplier or credit rate snapshot
    ///   lags the live values is flagged via `needs_migration`.
    /// - **Stake-size tier**: the extra stake that reaches the next band.
    ///
    /// A user with no stake or position gets an all-zero result (with the next
    /// tier computed from a zero stake) rather than an error, so dashboards can
    /// query any address uniformly.
    pub fn get_multiplier_optimization(
        env: Env,
        user: Address,
    ) -> Result<MultiplierOptimization, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let global_multiplier = read_global_multiplier(&env);
        let live_credit_rate = read_credit_rate(&env);
        let allocation_pct = get_user_boost(&env, &user).unwrap_or(0);

        let (
            has_active_stake,
            boost_eligible,
            stake_amount,
            stake_multiplier,
            needs_migration,
            current_credits_per_ledger,
        ) = match get_user_stake(&env, &user) {
            Some(stake) => {
                let credits = compute_credits(
                    stake.amount,
                    allocation_pct,
                    stake.multiplier,
                    stake.credit_rate,
                    1,
                ).unwrap_or(0);
                (
                    true,
                    true,
                    stake.amount,
                    stake.multiplier,
                    stake.multiplier != global_multiplier || stake.credit_rate != live_credit_rate,
                    credits,
                )
            },
            None => match get_position(&env, &user) {
                Some(pos) => (
                    true,
                    false,
                    pos.amount,
                    global_multiplier,
                    false,
                    // Bounded by MAX_STAKE_AMOUNT * MAX_CREDIT_RATE, far
                    // below i128::MAX; saturate rather than panic regardless.
                    pos.amount.saturating_mul(pos.credit_rate),
                ),
                None => (false, false, 0i128, global_multiplier, false, 0i128),
            },
        };

        let optimal_allocation_pct = if !boost_eligible {
            0
        } else if global_multiplier > 1 {
            100
        } else {
            allocation_pct
        };

        let optimal_credits_per_ledger = if boost_eligible {
            compute_credits(
                stake_amount,
                optimal_allocation_pct,
                global_multiplier,
                live_credit_rate,
                1,
            ).unwrap_or(0)
        } else {
            current_credits_per_ledger
        };

        let tier_multiplier_pct = get_tier_multiplier(stake_amount);
        let (next_tier_multiplier_pct, additional_stake_for_next_tier) =
            next_tier_step(stake_amount).unwrap_or((tier_multiplier_pct, 0));

        Ok(MultiplierOptimization {
            user,
            has_active_stake,
            boost_eligible,
            stake_amount,
            allocation_pct,
            optimal_allocation_pct,
            global_multiplier,
            stake_multiplier,
            needs_migration,
            tier_multiplier_pct,
            next_tier_multiplier_pct,
            additional_stake_for_next_tier,
            current_credits_per_ledger,
            optimal_credits_per_ledger,
        })
    }

    // ── Feature improvements: #578, #579 ───────────────────────────────────

    /// Return the net token flow into the pool: total deposits minus total withdrawals (Issue #578).
    ///
    /// A positive value means more tokens have entered the pool than left it.
    /// A negative value (returned as a signed i128) indicates net outflow.
    /// Useful for dashboards tracking whether the pool is growing or shrinking
    /// over its lifetime without requiring two separate calls.
    pub fn get_net_pool_flow(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let deposits = read_total_deposits(&env);
        let withdrawals = read_total_withdrawals(&env);
        Ok(deposits.saturating_sub(withdrawals))
    }

    /// Return the total number of state-changing user operations performed on this pool (Issue #579).
    ///
    /// Combines lock operations (`lock_count`), unstake operations (`unstake_count`),
    /// and boost configuration changes (`boost_count`) into a single activity counter.
    /// This gives a quick measure of overall pool engagement without enumerating
    /// each operation type separately.
    pub fn get_total_operations(env: Env) -> Result<u32, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let locks = read_lock_count(&env);
        let unstakes = read_unstake_count(&env);
        let boosts = read_boost_count(&env);
        Ok(locks.saturating_add(unstakes).saturating_add(boosts))
    }

    /// Automatically distribute accumulated rewards to all stakers. Permissionless.
    ///
    /// Distributes pending rewards to all active stakers in the pool based on their
    /// accumulated credits. This provides automated reward distribution for pool
    /// efficiency without manual intervention. Returns the total amount distributed.
    pub fn auto_distribute(env: Env) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let mut total_distributed: i128 = 0;
        let staked_users = get_staked_users_list(&env);

        for user in staked_users.iter() {
            if let Some(mut stake) = get_user_stake(&env, &user) {
                let banked_before = stake.credits_banked;
                checkpoint(&env, &user, &mut stake);
                let newly_banked = stake.credits_banked.saturating_sub(banked_before);
                if newly_banked > 0 {
                    set_user_stake(&env, &user, &stake);
                    total_distributed = total_distributed.saturating_add(newly_banked);
                }
            }
        }

        #[allow(deprecated)]
        env.events().publish(
            (symbol_short!("pool"), symbol_short!("auto_dist")),
            total_distributed,
        );

        Ok(total_distributed)
    }

    /// Get top stakers leaderboard. Returns up to `limit` highest stakers.
    ///
    /// Returns a leaderboard of the top stakers ranked by total stake balance.
    /// Limited to prevent unbounded iteration. Each entry includes the staker's
    /// address, their stake balance, and their rank on the leaderboard.
    pub fn get_leaderboard(env: Env, limit: u32) -> Result<Vec<LeaderboardEntry>, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let capped_limit = if limit == 0 { 10 } else { limit.min(100) };
        let staked_users = get_staked_users_list(&env);
        let mut leaderboard: Vec<(Address, i128)> = Vec::new(&env);

        for user in staked_users.iter() {
            if let Some(stake) = get_user_stake(&env, &user) {
                if stake.amount > 0 {
                    let mut insert_at = leaderboard.len();
                    for (index, (_, amount)) in leaderboard.iter().enumerate() {
                        if stake.amount > amount {
                            insert_at = index as u32;
                            break;
                        }
                    }
                    leaderboard.insert(insert_at, (user, stake.amount));
                }
            }
        }

        let mut result: Vec<LeaderboardEntry> = Vec::new(&env);
        for (index, (staker, balance)) in leaderboard.iter().enumerate() {
            if index as u32 >= capped_limit {
                break;
            }
            result.push_back(LeaderboardEntry {
                staker,
                stake_balance: balance,
                rank: (index as u32) + 1,
            });
        }

        Ok(result)
    }
}

mod test;

impl FarmingPool {
    /// Compound a user's accrued position credits back into their stake (#610).
    ///
    /// Reads the caller's current accrued credits via `calculate_credits`,
    /// banks them onto the position's `total_credits` (checkpointing the
    /// position to the current ledger), and emits a `compound` event so
    /// off-chain indexers can observe the operation.
    ///
    /// This function does **not** convert credits to tokens — credits are a
    /// protocol-internal reward unit. It simply re-checkpoints the position so
    /// future `calculate_credits` calls start from a clean baseline with the
    /// accrued credits already counted, preventing integer-overflow drift on
    /// long-running positions.
    ///
    /// Returns the total credits after compounding.
    pub fn compound(env: Env, user: Address) -> Result<i128, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);
        user.require_auth();

        let Some(mut position) = get_position(&env, &user) else {
            return Err(PoolError::NoActivePosition);
        };

        let current_ledger = env.ledger().sequence();
        let elapsed = current_ledger.saturating_sub(position.checkpoint_ledger);
        let accrued = compute_credits(position.amount, 0, 1, position.credit_rate, elapsed)?;

        // Bank accrued credits and reset checkpoint.
        position.total_credits = position.total_credits.saturating_add(accrued);
        position.checkpoint_ledger = current_ledger;
        set_position(&env, &user, &position);

        env.events().publish(
            (symbol_short!("pool"), symbol_short!("compound")),
            (user, position.total_credits),
        );

        Ok(position.total_credits)
    }

    /// Return the cached reward multiplier for `user`, recomputing and caching
    /// it if no valid cache entry exists (issue #652).
    ///
    /// The multiplier is stored in persistent storage keyed by
    /// `DataKey::CachedMultiplier(user)`. Callers that change inputs that affect
    /// the multiplier (e.g. `set_boost`) must invalidate the cache entry by
    /// calling `invalidate_multiplier_cache`.
    pub fn get_cached_multiplier(env: Env, user: Address) -> Result<u32, PoolError> {
        let key = DataKey::CachedMultiplier(user.clone());
        if let Some(cached) = env.storage().persistent().get::<_, u32>(&key) {
            return Ok(cached);
        }
        let multiplier = read_global_multiplier(&env);
        env.storage().persistent().set(&key, &multiplier);
        Ok(multiplier)
    }

    /// Invalidate the cached multiplier for `user` so the next call to
    /// `get_cached_multiplier` recomputes it from the current global multiplier.
    pub fn invalidate_multiplier_cache(env: Env, user: Address) -> Result<(), PoolError> {
        env.storage()
            .persistent()
            .remove(&DataKey::CachedMultiplier(user));
        Ok(())
    }

    /// Returns audit history of reward multiplier changes for a user (issue #679).
    ///
    /// Provides a paginated list of all multiplier change events for the user,
    /// showing when their effective multiplier was updated during checkpoints.
    ///
    /// ## Arguments
    /// * `user` - The user address to query
    /// * `start` - Zero-based index to start reading from
    /// * `limit` - Maximum number of events to return
    ///
    /// ## Returns
    /// * `MultiplierAuditPage` containing the events and total count
    pub fn get_multiplier_audit(
        env: Env,
        user: Address,
        start: u32,
        limit: u32,
    ) -> Result<MultiplierAuditPage, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let total = read_multiplier_audit_count(&env, &user);
        let mut events = Vec::new(&env);

        let end = start.saturating_add(limit).min(total);
        for i in start..end {
            if let Some(event) = env
                .storage()
                .persistent()
                .get::<DataKey, MultiplierAuditEntry>(&DataKey::MultiplierAuditHistory(
                    user.clone(),
                    i,
                ))
            {
                events.push_back(event);
            }
        }

        Ok(MultiplierAuditPage { events, total })
    }

    /// Returns the reward multiplier change history for a user (issue #706).
    ///
    /// Provides a paginated list of all multiplier change events for `user` in
    /// chronological order, recording the previous multiplier, new multiplier,
    /// and ledger sequence at each checkpoint.
    ///
    /// ## Arguments
    /// * `user` - The user address to query
    /// * `start` - Zero-based index to start reading from
    /// * `limit` - Maximum number of events to return
    ///
    /// ## Returns
    /// * `MultiplierAuditPage` containing the events and total count
    ///
    /// ## Errors
    /// * `NotInitialized` - If the pool has not been initialized
    pub fn get_multiplier_history(
        env: Env,
        user: Address,
        start: u32,
        limit: u32,
    ) -> Result<MultiplierAuditPage, PoolError> {
        Self::get_multiplier_audit(env, user, start, limit)
    }

    /// Import multiplier data for a user (issue #700).
    ///
    /// Allows the admin to import multiplier data from an external source.
    /// This can be used for migration or restoration purposes.
    /// Requires admin authorization.
    ///
    /// ## Arguments
    /// * `data` - The MultiplierData to import
    ///
    /// ## Returns
    /// * `Result<(), PoolError>` - Success or error
    ///
    /// ## Errors
    /// * `NotInitialized` - If the pool has not been initialized
    /// * `InvalidGlobalMultiplier` - If the global multiplier in data is invalid
    /// * `InvalidAllocation` - If the allocation percentage is invalid
    /// * `InvalidAmount` - If the stake amount is invalid
    pub fn import_multiplier(env: Env, data: MultiplierData) -> Result<(), PoolError> {
        require_initialized(&env)?;
        let admin = get_admin(&env)?;
        admin.require_auth();
        bump_instance(&env);

        // Validate the data
        if data.global_multiplier < 1 || data.global_multiplier > MAX_GLOBAL_MULTIPLIER {
            return Err(PoolError::InvalidGlobalMultiplier);
        }

        if data.allocation_pct > 100 {
            return Err(PoolError::InvalidAllocation);
        }

        if data.stake_amount < 0 {
            return Err(PoolError::InvalidAmount);
        }

        // Set the global multiplier if different
        let current_multiplier = read_global_multiplier(&env);
        if data.global_multiplier != current_multiplier {
            env.storage()
                .instance()
                .set(&DataKey::GlobalMultiplier, &data.global_multiplier);
            env.storage()
                .instance()
                .set(&DataKey::GlobalMultiplierChangeLedger, &env.ledger().sequence());
        }

        // Import user-specific data if the user has an active stake
        if data.has_active_stake && data.stake_amount > 0 {
            // Set boost allocation if present
            if data.allocation_pct > 0 {
                env.storage()
                    .persistent()
                    .set(&DataKey::UserBoost(data.user.clone()), &data.allocation_pct);
            }

            // Create or update the user stake
            let stake = UserStake {
                amount: data.stake_amount,
                start_ledger: data.exported_at_ledger,
                credits_banked: data.banked_credits,
                credit_rate: data.credit_rate,
                multiplier: data.stake_multiplier,
            };
            set_user_stake(&env, &data.user, &stake);
        }

        Ok(())
    }

    /// Return detailed breakdown of multiplier calculation for transparency (#676, #718).
    ///
    /// Provides a complete view of how a user's reward multiplier is calculated,
    /// including all intermediate values and the formula used. This allows users
    /// to understand exactly how their rewards are computed and verify the
    /// calculations independently.
    ///
    /// Returns `NotInitialized` if the pool has not been initialized.
    pub fn get_multiplier_transparency(
        env: Env,
        user: Address,
    ) -> Result<Transparency, PoolError> {
        require_initialized(&env)?;
        bump_instance(&env);

        let global_multiplier = read_global_multiplier(&env);
        let credit_rate = read_credit_rate(&env);

        // Try to get user stake first, then position
        let (stake_amount, allocation_pct, stake_multiplier, banked_credits) =
            if let Some(stake) = get_user_stake(&env, &user) {
                let alloc = get_user_boost(&env, &user).unwrap_or(0);
                (stake.amount, alloc, stake.multiplier, stake.credits_banked)
            } else if let Some(position) = get_position(&env, &user) {
                // Locked positions don't use boost allocation
                (position.amount, 0, global_multiplier, position.total_credits)
            } else {
                // User has no active stake
                (0, 0, global_multiplier, 0)
            };

        // Calculate effective stake using the same formula as compute_total_stake
        let effective_stake = if allocation_pct == 0 {
            stake_amount
        } else {
            let principal = stake_amount * (100 - allocation_pct as i128) / 100;
            let boosted = stake_amount * (allocation_pct as i128) * (stake_multiplier as i128) / 100;
            principal + boosted
        };

        // Calculate credits per ledger
        let credits_per_ledger = effective_stake
            .saturating_mul(credit_rate)
            .saturating_div(1);

        // Build calculation breakdown string
        let breakdown = if allocation_pct == 0 {
            soroban_sdk::String::from_str(
                &env,
                "stake * credit_rate = credits_per_ledger",
            )
        } else {
            soroban_sdk::String::from_str(
                &env,
                "principal + boosted * multiplier * credit_rate = credits_per_ledger",
            )
        };

        Ok(Transparency {
            user,
            stake_amount,
            allocation_pct,
            global_multiplier,
            stake_multiplier,
            credit_rate,
            effective_stake,
            credits_per_ledger,
            banked_credits,
            calculation_breakdown: breakdown,
        })
    }

    /// Alias with an explicit reward-oriented name for SDKs and explorers.
    pub fn get_reward_multiplier_transparency(
        env: Env,
        user: Address,
    ) -> Result<Transparency, PoolError> {
        Self::get_multiplier_transparency(env, user)
    }
}
