//! Documented constant for maximum batch whitelist update size (#802).

/// Maximum number of addresses accepted in a single batch whitelist mutation (#802).
pub const MAX_WHITELIST_BATCH_SIZE: u32 = 50;

pub fn validate_whitelist_batch_len(len: u32) -> bool {
    len > 0 && len <= MAX_WHITELIST_BATCH_SIZE
}
