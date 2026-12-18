#![forbid(unsafe_code)]
//! UI-friendly vesting release schedule view (#782) and cliff/end boundary
//! fuzzing tests (#786). Also enforces `#![forbid(unsafe_code)]` (#795).

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReleaseScheduleSnapshot {
    pub start_ts: u64,
    pub cliff_ts: u64,
    pub end_ts: u64,
    pub total_amount: i128,
    pub vested_now: i128,
    pub releasable_now: i128,
}

/// Computes vested amount with saturating/checked arithmetic at cliff and end
/// boundaries (#786).
pub fn compute_vested_bounded(
    total_amount: i128,
    start_ts: u64,
    cliff_ts: u64,
    end_ts: u64,
    now_ts: u64,
) -> i128 {
    if total_amount <= 0 || now_ts < cliff_ts {
        return 0;
    }
    if now_ts >= end_ts || end_ts <= start_ts {
        return total_amount;
    }
    let elapsed = i128::from(now_ts - start_ts);
    let duration = i128::from(end_ts - start_ts);
    total_amount.saturating_mul(elapsed) / duration
}

/// Builds a read-only release schedule snapshot for frontend UIs (#782).
pub fn get_release_schedule_snapshot(
    total_amount: i128,
    released_amount: i128,
    start_ts: u64,
    cliff_ts: u64,
    end_ts: u64,
    now_ts: u64,
) -> ReleaseScheduleSnapshot {
    let vested_now = compute_vested_bounded(total_amount, start_ts, cliff_ts, end_ts, now_ts);
    let releasable_now = vested_now.saturating_sub(released_amount).max(0);
    ReleaseScheduleSnapshot {
        start_ts,
        cliff_ts,
        end_ts,
        total_amount,
        vested_now,
        releasable_now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzz_compute_vested_at_cliff_and_end_boundaries() {
        let total = 1_000_000_i128;
        let start = 1_000_u64;
        let cliff = 2_000_u64;
        let end = 5_000_u64;
        assert_eq!(compute_vested_bounded(total, start, cliff, end, cliff - 1), 0);
        assert_eq!(compute_vested_bounded(total, start, cliff, end, cliff), 250_000);
        assert_eq!(compute_vested_bounded(total, start, cliff, end, end), total);
        assert_eq!(compute_vested_bounded(total, start, cliff, end, end + 999), total);
    }

    #[test]
    fn release_schedule_view_reports_releasable_balance() {
        let snap = get_release_schedule_snapshot(1_000, 200, 0, 100, 400, 200);
        assert_eq!(snap.vested_now, 500);
        assert_eq!(snap.releasable_now, 300);
    }
}
