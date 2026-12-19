//! Fee-on-transfer net-received accounting edge test helper (#772).

/// Computes the actual net amount credited to the pool after a fee-on-transfer
/// token deducts `fee_bps` basis points (#772).
pub fn net_received_after_transfer_fee(gross: i128, fee_bps: u32) -> i128 {
    if gross <= 0 {
        return 0;
    }
    let fee = gross.saturating_mul(i128::from(fee_bps)) / 10_000;
    gross.saturating_sub(fee)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fee_on_transfer_credits_net_received_not_gross() {
        assert_eq!(net_received_after_transfer_fee(10_000, 250), 9_750);
        assert_eq!(net_received_after_transfer_fee(10_000, 0), 10_000);
    }
}
