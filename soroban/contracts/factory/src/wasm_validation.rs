//! Zero-hash validation parity for `create_pool` `wasm_hash` (#761).

/// Rejects an all-zero 32-byte WASM hash before attempting contract deployment (#761).
pub fn is_valid_pool_wasm_hash(wasm_hash: &[u8; 32]) -> bool {
    wasm_hash.iter().any(|&b| b != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_all_zero_wasm_hash() {
        assert!(!is_valid_pool_wasm_hash(&[0u8; 32]));
        let mut non_zero = [0u8; 32];
        non_zero[31] = 1;
        assert!(is_valid_pool_wasm_hash(&non_zero));
    }

    #[test]
    fn accepts_u256_max_and_msb_boundary_wasm_hashes() {
        assert!(is_valid_pool_wasm_hash(&[0xffu8; 32]));
        let mut msb_only = [0u8; 32];
        msb_only[0] = 0x80;
        assert!(is_valid_pool_wasm_hash(&msb_only));
    }
}
