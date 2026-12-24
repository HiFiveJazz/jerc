use super::*;

#[test]
fn raw_prune_budget_batches_small_writes_but_rescans_near_cap() {
    let mut budget = RawBudget {
        bytes: 1024,
        writes: 0,
        added_bytes: 0,
        scanned: Instant::now(),
    };
    assert!(!budget.needs_scan(1024));
    budget.writes = RAW_PRUNE_AFTER_WRITES - 1;
    assert!(budget.needs_scan(1024));
    budget.writes = 0;
    budget.bytes = MAX_RAW_CACHE_BYTES;
    assert!(budget.needs_scan(1));
    budget.bytes = 1024;
    assert!(budget.needs_scan(RAW_PRUNE_AFTER_BYTES));
}
