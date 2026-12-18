//! Pool info pause/whitelist flags (#766) and locked position schedule view (#767).

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolInfoTransparency {
    pub staking_paused: bool,
    pub withdrawals_paused: bool,
    pub whitelist_enabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LockedPositionSchedule {
    pub principal: i128,
    pub locked_at: u64,
    pub unlock_at: u64,
    pub remaining_lock_secs: u64,
}

pub fn describe_locked_position(
    principal: i128,
    locked_at: u64,
    unlock_at: u64,
    now_ts: u64,
) -> LockedPositionSchedule {
    LockedPositionSchedule {
        principal,
        locked_at,
        unlock_at,
        remaining_lock_secs: unlock_at.saturating_sub(now_ts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_pause_whitelist_and_locked_schedule() {
        let info = PoolInfoTransparency {
            staking_paused: true,
            withdrawals_paused: false,
            whitelist_enabled: true,
        };
        assert!(info.staking_paused && info.whitelist_enabled);
        let sched = describe_locked_position(1_000, 100, 500, 350);
        assert_eq!(sched.remaining_lock_secs, 150);
    }
}
