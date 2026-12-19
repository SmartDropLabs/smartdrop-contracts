//! Batch pool creation limits (#801) and `create_pool` asset event payload (#807).

/// Maximum number of pools that may be deployed in one `create_pools_batch` call (#801).
pub const MAX_CREATE_POOLS_BATCH_SIZE: u32 = 20;

pub fn validate_create_pools_batch_len(len: u32) -> Result<(), &'static str> {
    if len == 0 || len > MAX_CREATE_POOLS_BATCH_SIZE {
        return Err("batch_size_out_of_bounds");
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PoolCreatedEventPayload {
    pub pool_id: u64,
    pub pool_address: String,
    pub asset_address: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_batch_size_and_includes_asset_address() {
        assert!(validate_create_pools_batch_len(1).is_ok());
        assert!(validate_create_pools_batch_len(MAX_CREATE_POOLS_BATCH_SIZE + 1).is_err());
        let ev = PoolCreatedEventPayload {
            pool_id: 1,
            pool_address: "CPOOL".into(),
            asset_address: "CASSET".into(),
        };
        assert_eq!(ev.asset_address, "CASSET");
    }
}
