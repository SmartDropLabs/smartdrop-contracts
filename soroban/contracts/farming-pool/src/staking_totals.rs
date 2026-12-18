//! Dual-system `total_staked` accounting (#797) and `withdraw_credits` event payload (#800).

/// Sums flexible and locked staking systems with checked arithmetic (#797).
pub fn combined_total_staked(flexible_staked: i128, locked_staked: i128) -> Option<i128> {
    flexible_staked.checked_add(locked_staked)
}

/// Event payload emitted whenever a user withdraws accrued credits (#800).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreditsWithdrawnEvent {
    pub user: String,
    pub amount: i128,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combines_both_staking_systems_and_builds_withdraw_event() {
        assert_eq!(combined_total_staked(400, 600), Some(1_000));
        let ev = CreditsWithdrawnEvent { user: "GUSER".into(), amount: 250 };
        assert_eq!(ev.amount, 250);
    }
}
