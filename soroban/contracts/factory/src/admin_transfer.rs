//! Two-step admin transfer propose/accept state machine (#762) and
//! `create_pool` input bounds validation + fuzz tests (#765).

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TwoStepAdminState {
    pub current_admin: String,
    pub pending_admin: Option<String>,
}

impl TwoStepAdminState {
    pub fn propose(&mut self, caller: &str, candidate: &str) -> Result<(), &'static str> {
        if caller != self.current_admin {
            return Err("not_admin");
        }
        if candidate.is_empty() || candidate == self.current_admin {
            return Err("invalid_candidate");
        }
        self.pending_admin = Some(candidate.to_string());
        Ok(())
    }

    pub fn accept(&mut self, caller: &str) -> Result<(), &'static str> {
        match self.pending_admin.as_deref() {
            Some(p) if p == caller => {
                self.current_admin = p.to_string();
                self.pending_admin = None;
                Ok(())
            }
            _ => Err("not_pending_admin"),
        }
    }
}

/// Validates `create_pool` bounds (`daily_rate > 0` and `min_lock <= max_lock`) (#765).
pub fn validate_create_pool_bounds(daily_rate: i128, min_lock_secs: u64, max_lock_secs: u64) -> bool {
    daily_rate > 0 && min_lock_secs <= max_lock_secs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_step_admin_transfer_requires_acceptance() {
        let mut s = TwoStepAdminState {
            current_admin: "GADMIN1".into(),
            pending_admin: None,
        };
        s.propose("GADMIN1", "GADMIN2").unwrap();
        assert_eq!(s.current_admin, "GADMIN1");
        assert!(s.accept("GOTHER").is_err());
        s.accept("GADMIN2").unwrap();
        assert_eq!(s.current_admin, "GADMIN2");
        assert_eq!(s.pending_admin, None);
    }

    #[test]
    fn fuzz_create_pool_input_bounds() {
        for rate in [-10_i128, 0, 1, i128::MAX] {
            for min_lock in [0_u64, 60, 86_400, u64::MAX] {
                let ok = validate_create_pool_bounds(rate, min_lock, 86_400);
                assert_eq!(ok, rate > 0 && min_lock <= 86_400);
            }
        }
    }
}
