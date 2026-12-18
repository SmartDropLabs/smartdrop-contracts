//! Emergency withdrawal event payload including banked credits (#769).

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EmergencyWithdrawEvent {
    pub principal_withdrawn: i128,
    pub banked_credits: i128,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emergency_withdraw_event_retains_banked_credits() {
        let ev = EmergencyWithdrawEvent {
            principal_withdrawn: 500,
            banked_credits: 125,
        };
        assert_eq!(ev.banked_credits, 125);
    }
}
