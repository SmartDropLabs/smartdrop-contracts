//! Tracks `get_admin_pool_count` consistently across `transfer_admin` (#798).

use std::collections::BTreeMap;

pub fn transfer_admin_pool_count(
    counts: &mut BTreeMap<String, u32>,
    old_admin: &str,
    new_admin: &str,
) {
    if old_admin == new_admin {
        return;
    }
    let moved = counts.remove(old_admin).unwrap_or(0);
    let entry = counts.entry(new_admin.to_string()).or_insert(0);
    *entry = entry.saturating_add(moved);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_pool_count_to_new_admin_after_transfer() {
        let mut counts = BTreeMap::new();
        counts.insert("GADMIN1".to_string(), 3);
        transfer_admin_pool_count(&mut counts, "GADMIN1", "GADMIN2");
        assert_eq!(counts.get("GADMIN1").copied().unwrap_or(0), 0);
        assert_eq!(counts.get("GADMIN2").copied().unwrap_or(0), 3);
    }
}
