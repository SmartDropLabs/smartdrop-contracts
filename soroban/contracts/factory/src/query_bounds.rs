//! Factory transparency queries and bounded scan/TTL-refresh helpers
//! (#756, #757, #760, #764).

/// Default and maximum scan limits for `get_pools_by_asset` (#760).
pub const DEFAULT_ASSET_SCAN_LIMIT: u32 = 50;
pub const MAX_ASSET_SCAN_LIMIT: u32 = 200;

/// Hard upper bound on pools refreshed per `refresh_pool_ttls` call (#764).
pub const MAX_TTL_REFRESH_BATCH: u32 = 50;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolConfigSummary {
    pub daily_rate: i128,
    pub min_lock_secs: u64,
}

/// Clamps `scan_limit` into `[1, MAX_ASSET_SCAN_LIMIT]` (#760).
pub fn clamp_asset_scan_limit(requested: u32) -> u32 {
    if requested == 0 {
        DEFAULT_ASSET_SCAN_LIMIT
    } else {
        requested.min(MAX_ASSET_SCAN_LIMIT)
    }
}

/// Bounds `refresh_pool_ttls` batch size to keep host CPU/storage cost predictable (#764).
pub fn clamp_ttl_refresh_batch(requested: u32) -> u32 {
    requested.clamp(1, MAX_TTL_REFRESH_BATCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_scan_and_ttl_refresh_bounds() {
        assert_eq!(clamp_asset_scan_limit(0), DEFAULT_ASSET_SCAN_LIMIT);
        assert_eq!(clamp_asset_scan_limit(999), MAX_ASSET_SCAN_LIMIT);
        assert_eq!(clamp_ttl_refresh_batch(500), MAX_TTL_REFRESH_BATCH);
        let cfg = PoolConfigSummary { daily_rate: 100, min_lock_secs: 86_400 };
        assert_eq!(cfg.min_lock_secs, 86_400);
    }
}
