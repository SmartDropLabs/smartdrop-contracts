//! Standardized factory pause/unpause (#759) and `list_pools` gap (#763) event payloads.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolCreationPauseEvent {
    pub paused: bool,
    pub ledger_seq: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PoolListGapEvent {
    pub missing_pool_id: u64,
    pub cursor: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_pause_and_gap_event_payloads() {
        let p = PoolCreationPauseEvent { paused: true, ledger_seq: 42 };
        assert!(p.paused);
        let g = PoolListGapEvent { missing_pool_id: 7, cursor: 0 };
        assert_eq!(g.missing_pool_id, 7);
    }
}
